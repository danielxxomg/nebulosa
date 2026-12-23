//! Real Twilight HTTP REST adapter implementing [`nebulosa_app::DiscordGatewayPort`]
//! and rendered card attachment delivery using Components V2 (`MediaGallery`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use nebulosa_app::{
    AppError, ArchivedAttachment, ArchivedMessage, BoxFuture, CardDeliveryPort, CardFormat,
    ClockPort, CreateTicketChannelParams, DiscordGatewayPort, RenderedCard, SystemClock,
    TicketChannelPort,
};
use nebulosa_domain::{ChannelId, DomainError, GuildId, MessageId, RoleId, UserId};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_http::Client as HttpClient;
use twilight_http::error::ErrorType;
use twilight_http::request::AuditLogReason;
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::channel::permission_overwrite::{
    PermissionOverwrite as ChannelOverwrite, PermissionOverwriteType as ChannelOverwriteType,
};
use twilight_model::channel::{ChannelType, Message as TwMessage};
use twilight_model::guild::Permissions;
use twilight_model::http::attachment::Attachment;
use twilight_model::http::permission_overwrite::{
    PermissionOverwrite as HttpOverwrite, PermissionOverwriteType as HttpOverwriteType,
};
use twilight_model::id::Id;
use twilight_model::id::marker::{
    ChannelMarker, GuildMarker, MessageMarker, RoleMarker, UserMarker,
};
use twilight_model::util::Timestamp;
use twilight_util::builder::message::{ContainerBuilder, TextDisplayBuilder};

use crate::components::{
    NEBULOSA_ACCENT_COLOR, build_v2_card_attachment_components,
    build_v2_file_attachment_components, no_allowed_mentions, truncate_chars,
    validate_v2_components,
};

const MAX_DISCORD_TIMEOUT_SECS: u64 = 28 * 24 * 3600;

/// Verified guild member hierarchy snapshot fetched via Discord REST on cache misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberHierarchySnapshot {
    /// Whether the target account is a Discord bot.
    pub is_bot: bool,
    /// Whether the target is the guild owner.
    pub is_guild_owner: bool,
    /// Target member's highest Discord role position.
    pub highest_role_position: i64,
}

/// Twilight REST client adapter implementing [`DiscordGatewayPort`].
#[derive(Clone)]
pub struct TwilightRestAdapter {
    http: Arc<HttpClient>,
    clock: Arc<dyn ClockPort>,
    bot_user_id: Arc<AtomicU64>,
}

impl std::fmt::Debug for TwilightRestAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TwilightRestAdapter")
            .finish_non_exhaustive()
    }
}

impl TwilightRestAdapter {
    /// Wraps an existing Twilight [`HttpClient`] with the system wall-clock.
    #[must_use]
    pub fn new(http: Arc<HttpClient>) -> Self {
        Self {
            http,
            clock: Arc::new(SystemClock),
            bot_user_id: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Configures the bot's own Discord user ID so private ticket channels receive an
    /// explicit bot permission overwrite even without `ADMINISTRATOR`.
    #[must_use]
    pub fn with_bot_user_id(self, bot_user_id: UserId) -> Self {
        self.set_bot_user_id(bot_user_id);
        self
    }

    /// Updates the bot's Discord user ID (for example after receiving `Event::Ready`).
    pub fn set_bot_user_id(&self, bot_user_id: UserId) {
        self.bot_user_id.store(bot_user_id.get(), Ordering::Release);
    }

    fn bot_user_id(&self) -> Option<UserId> {
        UserId::new(self.bot_user_id.load(Ordering::Acquire)).ok()
    }

    /// Fetches a guild member's bot flag, guild-owner status, and highest role position
    /// via Discord REST when cache/resolved payloads are incomplete.
    ///
    /// Returns `Ok(None)` strictly when Discord responds with HTTP `404` (user is not a member).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Discord`] if REST lookups fail or role positions cannot be resolved.
    pub async fn fetch_member_hierarchy(
        &self,
        guild_id: Id<GuildMarker>,
        user_id: Id<UserMarker>,
        cached_owner_id: Option<Id<UserMarker>>,
        cache: &DefaultInMemoryCache,
    ) -> Result<Option<MemberHierarchySnapshot>, AppError> {
        tokio::time::timeout(
            Duration::from_secs(2),
            self.fetch_member_hierarchy_inner(guild_id, user_id, cached_owner_id, cache),
        )
        .await
        .map_err(|_| {
            AppError::Discord("timed out verifying member hierarchy via Discord REST".to_owned())
        })?
    }

    async fn fetch_member_hierarchy_inner(
        &self,
        guild_id: Id<GuildMarker>,
        user_id: Id<UserMarker>,
        cached_owner_id: Option<Id<UserMarker>>,
        cache: &DefaultInMemoryCache,
    ) -> Result<Option<MemberHierarchySnapshot>, AppError> {
        let member = match self.http.guild_member(guild_id, user_id).await {
            Ok(resp) => resp
                .model()
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?,
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorType::Response { status, .. } if status.get() == 404
                ) =>
            {
                return Ok(None);
            }
            Err(err) => return Err(AppError::Discord(err.to_string())),
        };

        let owner_id = if let Some(owner) = cached_owner_id {
            owner
        } else {
            self.http
                .guild(guild_id)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?
                .model()
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?
                .owner_id
        };

        let highest_role_position = if member.roles.is_empty() {
            0
        } else {
            let mut max_pos: Option<i64> = None;
            let mut missing_role = false;
            for rid in &member.roles {
                if let Some(role) = cache.role(*rid) {
                    max_pos = Some(max_pos.map_or(role.position, |prev| prev.max(role.position)));
                } else {
                    missing_role = true;
                    break;
                }
            }
            if missing_role {
                let roles = self
                    .http
                    .roles(guild_id)
                    .await
                    .map_err(|err| AppError::Discord(err.to_string()))?
                    .models()
                    .await
                    .map_err(|err| AppError::Discord(err.to_string()))?;
                max_pos = member
                    .roles
                    .iter()
                    .filter_map(|rid| roles.iter().find(|r| r.id == *rid).map(|r| r.position))
                    .max();
            }
            max_pos.ok_or_else(|| {
                AppError::Discord("unable to resolve role positions for guild member".to_owned())
            })?
        };

        Ok(Some(MemberHierarchySnapshot {
            is_bot: member.user.bot,
            is_guild_owner: owner_id == user_id,
            highest_role_position,
        }))
    }

    /// Overrides the [`ClockPort`] (useful for deterministic timeout tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn ClockPort>) -> Self {
        self.clock = clock;
        self
    }

    /// Returns a reference to the underlying Twilight [`HttpClient`].
    #[must_use]
    pub fn http(&self) -> &HttpClient {
        &self.http
    }

    /// Sends validated Components V2 payloads to `channel_id`, calling `.flags(...)`
    /// strictly before `.components(...)`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on component validation or Discord REST failure.
    pub async fn send_v2_components(
        &self,
        channel_id: ChannelId,
        components: &[Component],
    ) -> Result<MessageId, AppError> {
        validate_v2_components(components).map_err(|err| AppError::Discord(err.to_string()))?;
        let empty_mentions = no_allowed_mentions();
        let message = self
            .http
            .create_message(tw_channel(channel_id))
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .allowed_mentions(Some(&empty_mentions))
            .components(components)
            .await
            .map_err(|err| AppError::Discord(err.to_string()))?
            .model()
            .await
            .map_err(|err| AppError::Discord(err.to_string()))?;
        MessageId::new(message.id.get()).map_err(AppError::from)
    }

    /// Sends a rendered visual card (`AnimatedWebp` -> `card.webp`, `Png` -> `card.png`)
    /// inside a Components V2 `Container` + `MediaGallery` referencing `attachment://<name>`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on validation or Discord REST failure.
    pub async fn send_rendered_card(
        &self,
        channel_id: ChannelId,
        title: Option<&str>,
        body: &str,
        card: &RenderedCard,
        description: Option<&str>,
    ) -> Result<MessageId, AppError> {
        let filename = match card.format {
            CardFormat::AnimatedWebp => "card.webp",
            CardFormat::Png => "card.png",
        };
        let components = build_v2_card_attachment_components(
            title,
            body,
            filename,
            description,
            NEBULOSA_ACCENT_COLOR,
        )
        .map_err(|err| AppError::Discord(err.to_string()))?;
        let attachments = [Attachment::from_bytes(
            filename.to_owned(),
            card.bytes.clone(),
            1,
        )];

        let empty_mentions = no_allowed_mentions();
        let message = self
            .http
            .create_message(tw_channel(channel_id))
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .allowed_mentions(Some(&empty_mentions))
            .components(&components)
            .attachments(&attachments)
            .await
            .map_err(|err| AppError::Discord(err.to_string()))?
            .model()
            .await
            .map_err(|err| AppError::Discord(err.to_string()))?;
        MessageId::new(message.id.get()).map_err(AppError::from)
    }

    /// Sends a message with an attached file (`FileDisplay`) in Components V2.
    async fn send_v2_file_internal(
        &self,
        channel_id: Id<ChannelMarker>,
        summary_markdown: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<MessageId, AppError> {
        let components =
            build_v2_file_attachment_components(summary_markdown, filename, NEBULOSA_ACCENT_COLOR)
                .map_err(|err| AppError::Discord(err.to_string()))?;
        let attachments = [Attachment::from_bytes(filename.to_owned(), bytes, 1)];

        let empty_mentions = no_allowed_mentions();
        let message = self
            .http
            .create_message(channel_id)
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .allowed_mentions(Some(&empty_mentions))
            .components(&components)
            .attachments(&attachments)
            .await
            .map_err(|err| AppError::Discord(err.to_string()))?
            .model()
            .await
            .map_err(|err| AppError::Discord(err.to_string()))?;
        MessageId::new(message.id.get()).map_err(AppError::from)
    }
}

impl CardDeliveryPort for TwilightRestAdapter {
    fn send_rendered_card<'a>(
        &'a self,
        channel_id: ChannelId,
        title: Option<&'a str>,
        body: &'a str,
        card: &'a RenderedCard,
        description: Option<&'a str>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            Self::send_rendered_card(self, channel_id, title, body, card, description).await
        })
    }

    fn send_v2_file<'a>(
        &'a self,
        channel_id: ChannelId,
        summary_markdown: &'a str,
        filename: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            self.send_v2_file_internal(tw_channel(channel_id), summary_markdown, filename, bytes)
                .await
        })
    }

    fn send_dm_v2_file<'a>(
        &'a self,
        user_id: UserId,
        summary_markdown: &'a str,
        filename: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let dm = self
                .http
                .create_private_channel(tw_user(user_id))
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?
                .model()
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            let _ = self
                .send_v2_file_internal(dm.id, summary_markdown, filename, bytes)
                .await?;
            Ok(())
        })
    }
}

impl TicketChannelPort for TwilightRestAdapter {
    fn set_channel_locked<'a>(
        &'a self,
        guild_id: GuildId,
        channel_id: ChannelId,
        locked: bool,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let channel = self
                .http
                .channel(tw_channel(channel_id))
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?
                .model()
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;

            let existing_everyone = channel
                .permission_overwrites
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .find(|ov| ov.id.get() == guild_id.get() && ov.kind == ChannelOverwriteType::Role);

            let mut allow = existing_everyone.map_or(Permissions::empty(), |ov| ov.allow);
            let mut deny = existing_everyone.map_or(Permissions::empty(), |ov| ov.deny);
            if locked {
                allow.remove(Permissions::SEND_MESSAGES);
                deny.insert(Permissions::SEND_MESSAGES);
            } else {
                deny.remove(Permissions::SEND_MESSAGES);
            }

            let overwrite = HttpOverwrite {
                allow: Some(allow),
                deny: Some(deny),
                id: Id::new(guild_id.get()),
                kind: HttpOverwriteType::Role,
            };
            let req = self
                .http
                .update_channel_permission(tw_channel(channel_id), &overwrite);
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn create_ticket_channel<'a>(
        &'a self,
        params: CreateTicketChannelParams<'a>,
    ) -> BoxFuture<'a, Result<ChannelId, AppError>> {
        Box::pin(async move {
            let member_allow = Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES
                | Permissions::READ_MESSAGE_HISTORY
                | Permissions::ATTACH_FILES
                | Permissions::EMBED_LINKS;
            let staff_allow = member_allow | Permissions::MANAGE_MESSAGES;

            let mut overwrites = vec![
                ChannelOverwrite {
                    allow: Permissions::empty(),
                    deny: Permissions::VIEW_CHANNEL,
                    id: Id::new(params.guild_id.get()),
                    kind: ChannelOverwriteType::Role,
                },
                ChannelOverwrite {
                    allow: member_allow,
                    deny: Permissions::empty(),
                    id: Id::new(params.author_id.get()),
                    kind: ChannelOverwriteType::Member,
                },
            ];

            if let Some(bot_id) = self.bot_user_id()
                && bot_id != params.author_id
            {
                overwrites.push(ChannelOverwrite {
                    allow: staff_allow,
                    deny: Permissions::empty(),
                    id: Id::new(bot_id.get()),
                    kind: ChannelOverwriteType::Member,
                });
            }

            let mut seen_roles = BTreeSet::from([params.guild_id.get()]);
            for role_id in params.staff_role_ids {
                if seen_roles.insert(role_id.get()) {
                    overwrites.push(ChannelOverwrite {
                        allow: staff_allow,
                        deny: Permissions::empty(),
                        id: Id::new(role_id.get()),
                        kind: ChannelOverwriteType::Role,
                    });
                }
            }

            let mut req = self
                .http
                .create_guild_channel(tw_guild(params.guild_id), params.channel_name)
                .kind(ChannelType::GuildText)
                .permission_overwrites(&overwrites);
            if let Some(parent_id) = params.parent_category_id {
                req = req.parent_id(tw_channel(parent_id));
            }
            if let Some(topic_text) = params.topic
                && !topic_text.trim().is_empty()
            {
                req = req.topic(topic_text.trim());
            }

            let created = with_optional_reason(req, params.reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?
                .model()
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            ChannelId::new(created.id.get()).map_err(AppError::from)
        })
    }

    fn delete_channel<'a>(
        &'a self,
        channel_id: ChannelId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let req = self.http.delete_channel(tw_channel(channel_id));
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn rename_channel<'a>(
        &'a self,
        channel_id: ChannelId,
        new_name: &'a str,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let req = self
                .http
                .update_channel(tw_channel(channel_id))
                .name(new_name);
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn channel_exists(&self, channel_id: ChannelId) -> BoxFuture<'_, Result<bool, AppError>> {
        Box::pin(async move {
            match self.http.channel(tw_channel(channel_id)).await {
                Ok(_) => Ok(true),
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorType::Response { status, .. } if status.get() == 404
                    ) =>
                {
                    Ok(false)
                }
                Err(err) => Err(AppError::Discord(err.to_string())),
            }
        })
    }

    fn fetch_recent_messages(
        &self,
        channel_id: ChannelId,
        limit: u16,
    ) -> BoxFuture<'_, Result<Vec<ArchivedMessage>, AppError>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let target_len = usize::from(limit);
            let mut collected = Vec::with_capacity(target_len);
            let mut before: Option<Id<MessageMarker>> = None;

            while collected.len() < target_len {
                let remaining =
                    limit.saturating_sub(u16::try_from(collected.len()).unwrap_or(limit));
                let batch = remaining.clamp(1, 100);
                let page: Vec<TwMessage> = match before {
                    Some(cursor) => self
                        .http
                        .channel_messages(tw_channel(channel_id))
                        .before(cursor)
                        .limit(batch)
                        .await
                        .map_err(|err| AppError::Discord(err.to_string()))?
                        .model()
                        .await
                        .map_err(|err| AppError::Discord(err.to_string()))?,
                    None => self
                        .http
                        .channel_messages(tw_channel(channel_id))
                        .limit(batch)
                        .await
                        .map_err(|err| AppError::Discord(err.to_string()))?
                        .model()
                        .await
                        .map_err(|err| AppError::Discord(err.to_string()))?,
                };

                if page.is_empty() {
                    break;
                }
                let page_len = page.len();
                let next_before = page.iter().map(|m| m.id).min();

                for msg in page {
                    collected.push(map_archived_message(msg)?);
                }

                if page_len < usize::from(batch) {
                    break;
                }
                if next_before == before {
                    break;
                }
                before = next_before;
            }

            collected.truncate(target_len);
            collected.sort_by_key(|m| (m.created_at_epoch_ms, m.id.get()));
            Ok(collected)
        })
    }
}

fn map_archived_message(msg: TwMessage) -> Result<ArchivedMessage, AppError> {
    let id = MessageId::new(msg.id.get())?;
    let author_id = UserId::new(msg.author.id.get())?;
    let author_name = msg
        .author
        .global_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(msg.author.name);
    let attachments = msg
        .attachments
        .into_iter()
        .map(|att| ArchivedAttachment {
            filename: att.filename,
            url: att.url,
            size_bytes: att.size,
        })
        .collect();

    Ok(ArchivedMessage {
        id,
        author_id,
        author_name,
        author_is_bot: msg.author.bot,
        content: msg.content,
        created_at_epoch_ms: msg.timestamp.as_micros().div_euclid(1_000),
        attachments,
    })
}

fn build_text_v2_components(text: &str) -> Result<Vec<Component>, AppError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(AppError::Domain(DomainError::Validation(
            "message text cannot be empty".to_owned(),
        )));
    }
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(truncate_chars(trimmed, 2_000)).build())
        .build();
    let components = vec![Component::Container(container)];
    validate_v2_components(&components).map_err(|err| AppError::Discord(err.to_string()))?;
    Ok(components)
}

impl DiscordGatewayPort for TwilightRestAdapter {
    fn send_channel_message<'a>(
        &'a self,
        _guild_id: GuildId,
        channel_id: ChannelId,
        text: &'a str,
    ) -> BoxFuture<'a, Result<MessageId, AppError>> {
        Box::pin(async move {
            let components = build_text_v2_components(text)?;
            self.send_v2_components(channel_id, &components).await
        })
    }

    fn send_direct_message<'a>(
        &'a self,
        user_id: UserId,
        text: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let dm = self
                .http
                .create_private_channel(tw_user(user_id))
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?
                .model()
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            let components = build_text_v2_components(text)?;
            let empty_mentions = no_allowed_mentions();
            self.http
                .create_message(dm.id)
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .allowed_mentions(Some(&empty_mentions))
                .components(&components)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn apply_timeout<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        duration_secs: u64,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            if duration_secs == 0 || duration_secs > MAX_DISCORD_TIMEOUT_SECS {
                return Err(AppError::Domain(DomainError::Validation(format!(
                    "timeout duration must be between 1 and {MAX_DISCORD_TIMEOUT_SECS} seconds"
                ))));
            }
            let now_secs = self.clock.now_epoch_ms().div_euclid(1_000);
            let dur_i64 = i64::try_from(duration_secs)
                .map_err(|err| AppError::Discord(format!("timeout duration overflow: {err}")))?;
            let until = Timestamp::from_secs(now_secs.saturating_add(dur_i64))
                .map_err(|err| AppError::Discord(err.to_string()))?;

            let req = self
                .http
                .update_guild_member(tw_guild(guild_id), tw_user(user_id))
                .communication_disabled_until(Some(until));
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn remove_timeout<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let req = self
                .http
                .update_guild_member(tw_guild(guild_id), tw_user(user_id))
                .communication_disabled_until(None);
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn kick_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let req = self
                .http
                .remove_guild_member(tw_guild(guild_id), tw_user(user_id));
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn ban_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        delete_message_seconds: u32,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let req = self
                .http
                .create_ban(tw_guild(guild_id), tw_user(user_id))
                .delete_message_seconds(delete_message_seconds);
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn unban_member<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let req = self.http.delete_ban(tw_guild(guild_id), tw_user(user_id));
            with_optional_reason(req, reason)
                .await
                .map_err(|err| AppError::Discord(err.to_string()))?;
            Ok(())
        })
    }

    fn sync_member_roles<'a>(
        &'a self,
        guild_id: GuildId,
        user_id: UserId,
        add_roles: &'a [RoleId],
        remove_roles: &'a [RoleId],
        reason: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let add_set: BTreeSet<RoleId> = add_roles.iter().copied().collect();
            let remove_set: BTreeSet<RoleId> = remove_roles.iter().copied().collect();

            for role_id in remove_set.difference(&add_set) {
                let req = self.http.remove_guild_member_role(
                    tw_guild(guild_id),
                    tw_user(user_id),
                    tw_role(*role_id),
                );
                with_optional_reason(req, reason)
                    .await
                    .map_err(|err| AppError::Discord(err.to_string()))?;
            }

            for role_id in add_set.difference(&remove_set) {
                let req = self.http.add_guild_member_role(
                    tw_guild(guild_id),
                    tw_user(user_id),
                    tw_role(*role_id),
                );
                with_optional_reason(req, reason)
                    .await
                    .map_err(|err| AppError::Discord(err.to_string()))?;
            }

            Ok(())
        })
    }
}

const fn tw_guild(id: GuildId) -> Id<GuildMarker> {
    Id::new(id.get())
}

const fn tw_channel(id: ChannelId) -> Id<ChannelMarker> {
    Id::new(id.get())
}

const fn tw_user(id: UserId) -> Id<UserMarker> {
    Id::new(id.get())
}

const fn tw_role(id: RoleId) -> Id<RoleMarker> {
    Id::new(id.get())
}

fn with_optional_reason<'a, R: AuditLogReason<'a>>(req: R, reason: &'a str) -> R {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        req
    } else {
        req.reason(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    struct FixedClock(i64);
    impl ClockPort for FixedClock {
        fn now_epoch_ms(&self) -> i64 {
            self.0
        }
    }

    fn wiremock_http(server: &MockServer) -> Arc<HttpClient> {
        let host = server.uri().trim_start_matches("http://").to_owned();
        Arc::new(
            HttpClient::builder()
                .token("Bot test-token".to_owned())
                .proxy(host, true)
                .ratelimiter(None)
                .build(),
        )
    }

    #[tokio::test]
    async fn send_channel_message_and_rendered_card_emit_v2_flags_and_gallery()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v10/channels/42/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "99001",
                "channel_id": "42",
                "author": {
                    "id": "1",
                    "username": "Nebulosa",
                    "discriminator": "0000",
                    "bot": true
                },
                "content": "",
                "timestamp": "2026-01-01T00:00:00.000000+00:00",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0,
                "flags": 32768
            })))
            .mount(&server)
            .await;

        let adapter = TwilightRestAdapter::new(wiremock_http(&server));
        let gid = GuildId::new(10)?;
        let cid = ChannelId::new(42)?;

        let msg_id = adapter.send_channel_message(gid, cid, "Hello V2").await?;
        assert_eq!(msg_id.get(), 99_001);

        let card = RenderedCard {
            bytes: b"RIFF....WEBPVP8X".to_vec(),
            format: CardFormat::AnimatedWebp,
        };
        let card_msg_id = adapter
            .send_rendered_card(cid, Some("## Welcome"), "Signal online", &card, Some("Alt"))
            .await?;
        assert_eq!(card_msg_id.get(), 99_001);

        let requests = server
            .received_requests()
            .await
            .ok_or("missing received requests")?;
        assert_eq!(requests.len(), 2);

        let body_json: serde_json::Value = serde_json::from_slice(&requests[0].body)?;
        assert_eq!(body_json["flags"], 32768);
        assert!(body_json["content"].is_null());
        assert!(body_json["components"].is_array());
        assert_eq!(
            body_json["allowed_mentions"]["parse"],
            serde_json::json!([])
        );

        let multipart_str = String::from_utf8_lossy(&requests[1].body);
        assert!(multipart_str.contains("card.webp"));
        assert!(multipart_str.contains("attachment://card.webp"));
        assert!(multipart_str.contains("32768"));
        assert!(multipart_str.contains("\"allowed_mentions\":{\"parse\":[]}"));
        Ok(())
    }

    #[tokio::test]
    async fn moderation_and_role_sync_endpoints_hit_expected_routes()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let gid = GuildId::new(100)?;
        let uid = UserId::new(200)?;

        Mock::given(method("POST"))
            .and(path("/api/v10/users/@me/channels"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "555",
                "type": 1
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v10/channels/555/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "88001",
                "channel_id": "555",
                "author": {"id": "1", "username": "Nebulosa", "discriminator": "0000", "bot": true},
                "content": "",
                "timestamp": "2026-01-01T00:00:00.000000+00:00",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0,
                "flags": 32768
            })))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/api/v10/guilds/100/members/200"))
            .and(header("x-audit-log-reason", "spam"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "deaf": false,
                "mute": false,
                "flags": 0,
                "roles": [],
                "joined_at": "2026-01-01T00:00:00.000000+00:00",
                "user": {"id": "200", "username": "Target", "discriminator": "0000"}
            })))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v10/guilds/100/members/200"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/api/v10/guilds/100/bans/200"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v10/guilds/100/bans/200"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v10/guilds/100/members/200/roles/301"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/api/v10/guilds/100/members/200/roles/302"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;

        let adapter = TwilightRestAdapter::new(wiremock_http(&server))
            .with_clock(Arc::new(FixedClock(1_700_000_000_000)));
        adapter.send_direct_message(uid, "Transcript ready").await?;
        adapter.apply_timeout(gid, uid, 600, "spam").await?;
        adapter.remove_timeout(gid, uid, "spam").await?;
        adapter.kick_member(gid, uid, "spam").await?;
        adapter.ban_member(gid, uid, 3600, "spam").await?;
        adapter.unban_member(gid, uid, "spam").await?;
        adapter
            .sync_member_roles(
                gid,
                uid,
                &[RoleId::new(302)?, RoleId::new(303)?],
                &[RoleId::new(301)?, RoleId::new(303)?],
                "level-up",
            )
            .await?;

        Ok(())
    }

    fn sample_tw_message_json(
        id: &str,
        author: &serde_json::Value,
        content: &str,
        ts: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "channel_id": "500",
            "author": author,
            "content": content,
            "timestamp": ts,
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": [],
            "embeds": [],
            "pinned": false,
            "type": 0
        })
    }

    #[tokio::test]
    async fn card_delivery_v2_file_and_dm_roundtrip_over_rest()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let cid = ChannelId::new(500)?;
        let uid = UserId::new(200)?;
        let bot = serde_json::json!({ "id": "1", "username": "Nebulosa", "discriminator": "0", "bot": true });

        Mock::given(method("POST"))
            .and(path("/api/v10/users/@me/channels"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "999",
                "type": 1
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v10/channels/500/messages"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_tw_message_json(
                    "777",
                    &bot,
                    "",
                    "2026-01-01T00:00:00.000000+00:00",
                )),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v10/channels/999/messages"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(sample_tw_message_json(
                    "778",
                    &bot,
                    "",
                    "2026-01-01T00:00:00.000000+00:00",
                )),
            )
            .mount(&server)
            .await;

        let adapter = TwilightRestAdapter::new(wiremock_http(&server));
        let sent_msg = CardDeliveryPort::send_v2_file(
            &adapter,
            cid,
            "Transcript #1",
            "ticket-1.html.gz",
            vec![1, 2, 3],
        )
        .await?;
        assert_eq!(sent_msg.get(), 777);
        CardDeliveryPort::send_dm_v2_file(
            &adapter,
            uid,
            "DM Transcript #1",
            "ticket-1.html.gz",
            vec![4, 5, 6],
        )
        .await?;
        Ok(())
    }

    async fn mount_ticket_channel_mocks(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/v10/channels/500"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "500", "type": 0, "guild_id": "100",
                "permission_overwrites": [{ "id": "100", "type": 0, "allow": "0", "deny": "1024" }]
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v10/channels/501"))
            .respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({
                "message": "Unknown Channel", "code": 10003
            })))
            .mount(server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/api/v10/channels/500/permissions/100"))
            .and(header("x-audit-log-reason", "lock%2Dcheck"))
            .respond_with(ResponseTemplate::new(204))
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v10/guilds/100/channels"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "502", "type": 0, "guild_id": "100", "name": "ticket-0001"
            })))
            .mount(server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v10/channels/502"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "502", "type": 0
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v10/channels/500/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {
                    "id": "902", "channel_id": "500", "content": "Second",
                    "author": { "id": "200", "username": "alice", "discriminator": "0", "bot": false },
                    "timestamp": "2026-01-01T00:00:05.000000+00:00", "tts": false,
                    "mention_everyone": false, "mentions": [], "mention_roles": [],
                    "attachments": [{ "id": "1", "filename": "log.txt", "size": 42, "url": "https://cdn.example.com/log.txt", "proxy_url": "https://media.example.com/log.txt" }],
                    "embeds": [], "pinned": false, "type": 0
                },
                sample_tw_message_json(
                    "901",
                    &serde_json::json!({ "id": "200", "username": "alice", "global_name": "Alice", "discriminator": "0", "bot": false }),
                    "First",
                    "2026-01-01T00:00:01.000000+00:00"
                )
            ])))
            .mount(server)
            .await;
    }

    async fn assert_ticket_channel_requests(
        server: &MockServer,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let received = server.received_requests().await.ok_or("missing requests")?;
        let put_req = received
            .iter()
            .find(|req| {
                req.method.as_str() == "PUT" && req.url.path().ends_with("/permissions/100")
            })
            .ok_or("missing PUT permissions request")?;
        let put_json: serde_json::Value = serde_json::from_slice(&put_req.body)?;
        assert_eq!(put_json["deny"], "1024");

        let create_req = received
            .iter()
            .find(|req| {
                req.method.as_str() == "POST" && req.url.path().ends_with("/guilds/100/channels")
            })
            .ok_or("missing POST guilds/100/channels request")?;
        let create_json: serde_json::Value = serde_json::from_slice(&create_req.body)?;
        let expected_bot_allow = (Permissions::VIEW_CHANNEL
            | Permissions::SEND_MESSAGES
            | Permissions::READ_MESSAGE_HISTORY
            | Permissions::ATTACH_FILES
            | Permissions::EMBED_LINKS
            | Permissions::MANAGE_MESSAGES)
            .bits()
            .to_string();
        let overwrites = create_json["permission_overwrites"]
            .as_array()
            .ok_or("missing permission_overwrites")?;
        assert!(
            overwrites.iter().any(|ov| ov["id"] == "999"
                && ov["type"] == 1
                && ov["allow"] == expected_bot_allow),
            "expected explicit bot member overwrite in {overwrites:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn ticket_channel_port_lock_create_and_history_roundtrip()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let gid = GuildId::new(100)?;
        let cid = ChannelId::new(500)?;
        let missing_cid = ChannelId::new(501)?;
        let uid = UserId::new(200)?;
        let staff_role = RoleId::new(301)?;

        mount_ticket_channel_mocks(&server).await;

        let adapter =
            TwilightRestAdapter::new(wiremock_http(&server)).with_bot_user_id(UserId::new(999)?);
        assert!(adapter.channel_exists(cid).await?);
        assert!(!adapter.channel_exists(missing_cid).await?);
        adapter
            .set_channel_locked(gid, cid, false, "lock-check")
            .await?;

        let created = adapter
            .create_ticket_channel(CreateTicketChannelParams {
                guild_id: gid,
                parent_category_id: None,
                channel_name: "ticket-0001",
                topic: Some("Support request"),
                author_id: uid,
                staff_role_ids: &[staff_role],
                reason: "open-ticket",
            })
            .await?;
        assert_eq!(created.get(), 502);
        adapter.delete_channel(created, "closed").await?;

        let history = adapter.fetch_recent_messages(cid, 50).await?;
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].content, "First");
        assert_eq!(history[0].author_name, "Alice");
        assert_eq!(history[1].attachments[0].filename, "log.txt");

        assert_ticket_channel_requests(&server).await?;
        Ok(())
    }

    #[tokio::test]
    async fn ticket_channel_port_rename_channel_hits_patch_with_audit_reason()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let cid = ChannelId::new(500)?;

        Mock::given(method("PATCH"))
            .and(path("/api/v10/channels/500"))
            .and(header("x-audit-log-reason", "category%2Dedit"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "500", "type": 0, "guild_id": "100", "name": "billing-0001"
            })))
            .mount(&server)
            .await;

        let adapter = TwilightRestAdapter::new(wiremock_http(&server));
        adapter
            .rename_channel(cid, "billing-0001", "category-edit")
            .await?;

        let requests = server.received_requests().await.ok_or("missing requests")?;
        let patch_req = requests
            .into_iter()
            .find(|req| req.method.as_str() == "PATCH" && req.url.path().ends_with("/channels/500"))
            .ok_or("missing PATCH channels/500 request")?;
        let patch_json: serde_json::Value = serde_json::from_slice(&patch_req.body)?;
        assert_eq!(patch_json["name"], "billing-0001");
        Ok(())
    }
}
