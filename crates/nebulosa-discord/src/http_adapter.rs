//! Real Twilight HTTP REST adapter implementing [`nebulosa_app::DiscordGatewayPort`]
//! and rendered card attachment delivery using Components V2 (`MediaGallery`).

use std::collections::BTreeSet;
use std::sync::Arc;

use nebulosa_app::{
    AppError, BoxFuture, CardFormat, ClockPort, DiscordGatewayPort, RenderedCard, SystemClock,
};
use nebulosa_domain::{ChannelId, DomainError, GuildId, MessageId, RoleId, UserId};
use twilight_http::Client as HttpClient;
use twilight_http::request::AuditLogReason;
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::http::attachment::Attachment;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, GuildMarker, RoleMarker, UserMarker};
use twilight_model::util::Timestamp;
use twilight_util::builder::message::{ContainerBuilder, TextDisplayBuilder};

use crate::components::{
    NEBULOSA_ACCENT_COLOR, build_v2_card_attachment_components, truncate_chars,
    validate_v2_components,
};

const MAX_DISCORD_TIMEOUT_SECS: u64 = 28 * 24 * 3600;

/// Twilight REST client adapter implementing [`DiscordGatewayPort`].
#[derive(Clone)]
pub struct TwilightRestAdapter {
    http: Arc<HttpClient>,
    clock: Arc<dyn ClockPort>,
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
        }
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
        let message = self
            .http
            .create_message(tw_channel(channel_id))
            .flags(MessageFlags::IS_COMPONENTS_V2)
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

        let message = self
            .http
            .create_message(tw_channel(channel_id))
            .flags(MessageFlags::IS_COMPONENTS_V2)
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
            self.http
                .create_message(dm.id)
                .flags(MessageFlags::IS_COMPONENTS_V2)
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

        let multipart_str = String::from_utf8_lossy(&requests[1].body);
        assert!(multipart_str.contains("card.webp"));
        assert!(multipart_str.contains("attachment://card.webp"));
        assert!(multipart_str.contains("32768"));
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
}
