//! Greeting dispatch and WYSIWYG `dry_run` preview service (Phase 4).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use nebulosa_domain::{
    ActorAuthority, ChannelId, DomainError, GreetingConfig, GreetingMode, GuildConfig, GuildId,
    Locale, MessageId, PermissionKey, UserId, authorize_permission,
};
use tokio::sync::mpsc;

use crate::{
    AppError, AuditLogEntry, AuditLogRepo, CardDeliveryPort, CardKind, CardRenderPort,
    CardRenderRequest, ClockPort, DiscordGatewayPort, FluentArgs, GuildConfigService, RenderedCard,
    SystemClock, Translator,
};

/// Default bounded capacity for [`GreetingQueue`] to absorb join bursts without unbounded RAM.
pub const DEFAULT_GREETING_QUEUE_CAPACITY: usize = 64;

/// Default maximum time allowed for visual card rendering before falling back to V2 text.
pub const DEFAULT_RENDER_TIMEOUT: Duration = Duration::from_secs(8);

/// Maximum character count permitted for a custom greeting template.
pub const MAX_CUSTOM_MESSAGE_CHARS: usize = 1_000;

/// Greeting lifecycle flow (`welcome` on join, `goodbye` on leave).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GreetingKind {
    /// Member join welcome greeting.
    Welcome,
    /// Member leave goodbye greeting.
    Goodbye,
}

impl GreetingKind {
    /// Canonical lowercase identifier (`"welcome"` or `"goodbye"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Welcome => "welcome",
            Self::Goodbye => "goodbye",
        }
    }

    /// Fluent key representing this kind's localized label.
    #[must_use]
    pub const fn label_ftl_key(self) -> &'static str {
        match self {
            Self::Welcome => "setup-field-welcome",
            Self::Goodbye => "setup-field-goodbye",
        }
    }

    /// Borrows the matching [`GreetingConfig`] slice from `config`.
    #[must_use]
    pub const fn config_from(self, config: &GuildConfig) -> &GreetingConfig {
        match self {
            Self::Welcome => &config.welcome,
            Self::Goodbye => &config.goodbye,
        }
    }

    /// Mutably borrows the matching [`GreetingConfig`] slice from `config`.
    #[must_use]
    pub const fn config_mut(self, config: &mut GuildConfig) -> &mut GreetingConfig {
        match self {
            Self::Welcome => &mut config.welcome,
            Self::Goodbye => &mut config.goodbye,
        }
    }
}

/// Authorized configuration mutation parameters for [`GreetingService::configure_greeting`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigureGreetingInput {
    /// Target greeting flow (`Welcome` or `Goodbye`).
    pub kind: GreetingKind,
    /// Optional enable/disable toggle.
    pub enabled: Option<bool>,
    /// Optional target guild channel ID.
    pub channel_id: Option<ChannelId>,
    /// Optional delivery mode (`Card` vs `Text`).
    pub mode: Option<GreetingMode>,
    /// Optional custom message template (`Some("")` clears any existing template).
    pub custom_message: Option<String>,
}

/// Request payload dispatched through [`GreetingService::execute_greeting`] or [`GreetingQueue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GreetingRequest {
    /// Target guild ID.
    pub guild_id: GuildId,
    /// Joining or departing member user ID.
    pub user_id: UserId,
    /// Member display name.
    pub username: String,
    /// Guild display name.
    pub guild_name: String,
    /// Welcome or goodbye flow.
    pub kind: GreetingKind,
    /// Optional current guild member count.
    pub member_count: Option<u64>,
    /// When `true`, executes the full render/i18n pipeline without posting to live channels.
    pub dry_run: bool,
    /// Optional delivery channel override.
    pub override_channel_id: Option<ChannelId>,
}

/// Reason a greeting fell back to lightweight Components V2 text delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GreetingFallbackReason {
    /// Guild configured [`GreetingMode::Text`].
    TextMode,
    /// Bounded [`GreetingQueue`] was saturated during a join burst.
    QueueSaturated,
    /// Bounded [`GreetingQueue`] receiver closed.
    QueueClosed,
    /// Card renderer exceeded the configured timeout.
    RenderTimeout,
    /// Card renderer returned an error.
    RenderError,
    /// Card delivery adapter returned an error or was unavailable.
    DeliveryFallback,
}

/// Result produced by the unified greeting rendering and delivery pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GreetingExecution {
    /// Target guild ID.
    pub guild_id: GuildId,
    /// Welcome or goodbye flow.
    pub kind: GreetingKind,
    /// Active guild locale used for localization and CJK font stacking.
    pub locale: Locale,
    /// Configured delivery mode.
    pub mode: GreetingMode,
    /// Whether this greeting flow is currently enabled in [`GuildConfig`].
    pub module_enabled: bool,
    /// Persisted target channel in [`GuildConfig`], if any.
    pub configured_channel_id: Option<ChannelId>,
    /// Channel actually delivered to (always `None` when `dry_run` is `true`).
    pub delivered_channel_id: Option<ChannelId>,
    /// Whether this execution ran in WYSIWYG `dry_run` mode.
    pub dry_run: bool,
    /// Localized greeting headline without markdown prefix.
    pub title: String,
    /// Localized greeting body including custom message and CTA where applicable.
    pub body: String,
    /// Lightweight Components V2 markdown text used for text mode and fallbacks.
    pub fallback_text: String,
    /// Rendered visual card when card mode succeeded (including in `dry_run` mode).
    pub rendered_card: Option<RenderedCard>,
    /// Reason text fallback was chosen, if any.
    pub fallback_reason: Option<GreetingFallbackReason>,
    /// Discord message ID when delivered to a channel.
    pub message_id: Option<MessageId>,
}

/// Outcome returned by [`GreetingService::execute_greeting`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GreetingOutcome {
    /// Live greeting was skipped because the module is disabled.
    SkippedDisabled {
        /// Guild ID.
        guild_id: GuildId,
        /// Greeting kind.
        kind: GreetingKind,
        /// Active locale.
        locale: Locale,
    },
    /// Live greeting was skipped because no target channel is configured.
    SkippedNoChannel {
        /// Guild ID.
        guild_id: GuildId,
        /// Greeting kind.
        kind: GreetingKind,
        /// Active locale.
        locale: Locale,
    },
    /// Live greeting was delivered (visual card or Components V2 text fallback).
    Delivered(Box<GreetingExecution>),
    /// WYSIWYG `dry_run` preview completed without dispatching to Discord channels.
    Preview(Box<GreetingExecution>),
}

/// Outcome returned by [`GreetingQueue::enqueue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GreetingDispatchStatus {
    /// Request was accepted into the bounded worker queue.
    Queued,
    /// Guild has this greeting flow disabled.
    SkippedDisabled,
    /// Guild has no target greeting channel configured.
    SkippedNoChannel,
    /// Request immediately fell back to Components V2 text delivery.
    SentTextFallback {
        /// Reason immediate text fallback triggered.
        reason: GreetingFallbackReason,
        /// Delivered Discord message ID.
        message_id: MessageId,
    },
    /// Direct execution completed synchronously (used for `dry_run` previews).
    Completed(GreetingOutcome),
}

/// Application service orchestrating greeting configuration, unified rendering,
/// timeout-bounded card generation, and Components V2 text fallback.
#[derive(Clone)]
pub struct GreetingService {
    guild_configs: Arc<GuildConfigService>,
    translator: Arc<Translator>,
    renderer: Arc<dyn CardRenderPort>,
    gateway: Option<Arc<dyn DiscordGatewayPort>>,
    card_delivery: Option<Arc<dyn CardDeliveryPort>>,
    audit_repo: Option<Arc<dyn AuditLogRepo>>,
    clock: Arc<dyn ClockPort>,
    render_timeout: Duration,
    audit_seq: Arc<AtomicU64>,
}

impl std::fmt::Debug for GreetingService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GreetingService")
            .field("render_timeout", &self.render_timeout)
            .finish_non_exhaustive()
    }
}

impl GreetingService {
    /// Creates a new [`GreetingService`] with core configuration, i18n, and render ports.
    #[must_use]
    pub fn new(
        guild_configs: Arc<GuildConfigService>,
        translator: Arc<Translator>,
        renderer: Arc<dyn CardRenderPort>,
    ) -> Self {
        Self {
            guild_configs,
            translator,
            renderer,
            gateway: None,
            card_delivery: None,
            audit_repo: None,
            clock: Arc::new(SystemClock),
            render_timeout: DEFAULT_RENDER_TIMEOUT,
            audit_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Attaches the [`DiscordGatewayPort`] used for Components V2 text delivery and fallbacks.
    #[must_use]
    pub fn with_gateway(mut self, gateway: Arc<dyn DiscordGatewayPort>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// Attaches the [`CardDeliveryPort`] used for uploading rendered visual cards.
    #[must_use]
    pub fn with_card_delivery(mut self, card_delivery: Arc<dyn CardDeliveryPort>) -> Self {
        self.card_delivery = Some(card_delivery);
        self
    }

    /// Attaches the optional [`AuditLogRepo`] for recording greeting configuration changes.
    #[must_use]
    pub fn with_audit_repo(mut self, audit_repo: Arc<dyn AuditLogRepo>) -> Self {
        self.audit_repo = Some(audit_repo);
        self
    }

    /// Overrides the [`ClockPort`] used for audit log timestamps.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn ClockPort>) -> Self {
        self.clock = clock;
        self
    }

    /// Overrides the maximum duration awaited for card rendering before falling back.
    #[must_use]
    pub const fn with_render_timeout(mut self, timeout: Duration) -> Self {
        self.render_timeout = timeout;
        self
    }

    /// Returns the underlying [`GuildConfigService`].
    #[must_use]
    pub const fn guild_configs(&self) -> &Arc<GuildConfigService> {
        &self.guild_configs
    }

    /// Returns the underlying [`Translator`].
    #[must_use]
    pub const fn translator(&self) -> &Arc<Translator> {
        &self.translator
    }

    /// Verifies `actor` holds [`PermissionKey::GreetingManage`] for `guild_id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Domain`] (`PermissionDenied`) if unauthorized, or storage errors.
    pub async fn authorize_manage(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
    ) -> Result<GuildConfig, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_permission(
            actor,
            PermissionKey::GreetingManage,
            cfg.moderator_role_id,
            &cfg.permission_roles,
        )?;
        Ok(cfg)
    }

    /// Updates welcome or goodbye settings authorized by [`PermissionKey::GreetingManage`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on permission denial, validation error, or persistence failure.
    pub async fn configure_greeting(
        &self,
        actor: &ActorAuthority,
        guild_id: GuildId,
        input: ConfigureGreetingInput,
    ) -> Result<GuildConfig, AppError> {
        let normalized_msg = normalize_custom_message(input.custom_message.as_deref())?;
        let kind = input.kind;
        let enabled = input.enabled;
        let channel_id = input.channel_id;
        let mode = input.mode;

        let updated = self
            .guild_configs
            .update_with_permission(actor, guild_id, PermissionKey::GreetingManage, |cfg| {
                let target = kind.config_mut(cfg);
                if let Some(flag) = enabled {
                    target.enabled = flag;
                }
                if let Some(cid) = channel_id {
                    target.channel_id = Some(cid);
                }
                if let Some(next_mode) = mode {
                    target.mode = next_mode;
                }
                match &normalized_msg {
                    CustomMessageUpdate::Unchanged => {}
                    CustomMessageUpdate::Clear => target.custom_message = None,
                    CustomMessageUpdate::Set(text) => target.custom_message = Some(text.clone()),
                }
                Ok(())
            })
            .await?;

        self.record_config_audit(actor.user_id, guild_id, kind, kind.config_from(&updated))
            .await;

        Ok(updated)
    }

    /// Unified pipeline serving both live member lifecycle events (`dry_run: false`)
    /// and WYSIWYG previews (`dry_run: true`).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if reading configuration, translating copy, or Discord fallback
    /// delivery fails.
    pub async fn execute_greeting(
        &self,
        req: GreetingRequest,
    ) -> Result<GreetingOutcome, AppError> {
        let config = self.guild_configs.get_or_default(req.guild_id).await?;
        let greeting_cfg = req.kind.config_from(&config);
        let locale = config.locale;

        if req.dry_run {
            let (prepared, rendered_card, fallback_reason) =
                self.prepare_and_render(&config, &req).await?;
            return Ok(GreetingOutcome::Preview(Box::new(GreetingExecution {
                guild_id: req.guild_id,
                kind: req.kind,
                locale,
                mode: greeting_cfg.mode,
                module_enabled: greeting_cfg.enabled,
                configured_channel_id: greeting_cfg.channel_id,
                delivered_channel_id: None,
                dry_run: true,
                title: prepared.title,
                body: prepared.body,
                fallback_text: prepared.fallback_text,
                rendered_card,
                fallback_reason,
                message_id: None,
            })));
        }

        if !greeting_cfg.enabled {
            return Ok(GreetingOutcome::SkippedDisabled {
                guild_id: req.guild_id,
                kind: req.kind,
                locale,
            });
        }

        let Some(target_channel_id) = req.override_channel_id.or(greeting_cfg.channel_id) else {
            return Ok(GreetingOutcome::SkippedNoChannel {
                guild_id: req.guild_id,
                kind: req.kind,
                locale,
            });
        };

        let (prepared, mut rendered_card, mut fallback_reason) =
            self.prepare_and_render(&config, &req).await?;

        let message_id = if let Some(card) = rendered_card.as_ref() {
            match self
                .try_send_rendered_card(target_channel_id, &prepared.title, &prepared.body, card)
                .await
            {
                Ok(msg_id) => msg_id,
                Err(err) => {
                    tracing::warn!(
                        guild_id = %req.guild_id,
                        channel_id = %target_channel_id,
                        kind = req.kind.as_str(),
                        error = %err,
                        "rendered card delivery failed; falling back to Components V2 text"
                    );
                    rendered_card = None;
                    fallback_reason = Some(GreetingFallbackReason::DeliveryFallback);
                    self.send_text_message(req.guild_id, target_channel_id, &prepared.fallback_text)
                        .await?
                }
            }
        } else {
            self.send_text_message(req.guild_id, target_channel_id, &prepared.fallback_text)
                .await?
        };

        Ok(GreetingOutcome::Delivered(Box::new(GreetingExecution {
            guild_id: req.guild_id,
            kind: req.kind,
            locale,
            mode: greeting_cfg.mode,
            module_enabled: greeting_cfg.enabled,
            configured_channel_id: greeting_cfg.channel_id,
            delivered_channel_id: Some(target_channel_id),
            dry_run: false,
            title: prepared.title,
            body: prepared.body,
            fallback_text: prepared.fallback_text,
            rendered_card,
            fallback_reason,
            message_id: Some(message_id),
        })))
    }

    /// Formats and delivers a lightweight Components V2 text greeting directly via
    /// [`DiscordGatewayPort::send_channel_message`], bypassing card rendering.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if translation fails, the gateway port is missing, or REST fails.
    pub async fn send_lightweight_fallback(
        &self,
        config: &GuildConfig,
        req: &GreetingRequest,
    ) -> Result<Option<MessageId>, AppError> {
        let greeting_cfg = req.kind.config_from(config);
        if !req.dry_run && !greeting_cfg.enabled {
            return Ok(None);
        }
        let Some(target_channel_id) = req.override_channel_id.or(greeting_cfg.channel_id) else {
            return Ok(None);
        };
        let prepared = compose_greeting(&self.translator, config.locale, req, greeting_cfg)?;
        let message_id = self
            .send_text_message(req.guild_id, target_channel_id, &prepared.fallback_text)
            .await?;
        Ok(Some(message_id))
    }

    async fn prepare_and_render(
        &self,
        config: &GuildConfig,
        req: &GreetingRequest,
    ) -> Result<
        (
            PreparedGreeting,
            Option<RenderedCard>,
            Option<GreetingFallbackReason>,
        ),
        AppError,
    > {
        let greeting_cfg = req.kind.config_from(config);
        let prepared = compose_greeting(&self.translator, config.locale, req, greeting_cfg)?;

        if greeting_cfg.mode == GreetingMode::Text {
            return Ok((prepared, None, Some(GreetingFallbackReason::TextMode)));
        }

        let card_request = CardRenderRequest {
            guild_id: req.guild_id,
            locale: config.locale,
            kind: prepared.card_kind.clone(),
        };

        match tokio::time::timeout(self.render_timeout, self.renderer.render_card(card_request))
            .await
        {
            Ok(Ok(card)) => Ok((prepared, Some(card), None)),
            Ok(Err(err)) => {
                tracing::warn!(
                    guild_id = %req.guild_id,
                    kind = req.kind.as_str(),
                    error = %err,
                    "greeting card render failed; falling back to Components V2 text"
                );
                Ok((prepared, None, Some(GreetingFallbackReason::RenderError)))
            }
            Err(_) => {
                tracing::warn!(
                    guild_id = %req.guild_id,
                    kind = req.kind.as_str(),
                    timeout_ms = self.render_timeout.as_millis(),
                    "greeting card render timed out; falling back to Components V2 text"
                );
                Ok((prepared, None, Some(GreetingFallbackReason::RenderTimeout)))
            }
        }
    }

    async fn try_send_rendered_card(
        &self,
        channel_id: ChannelId,
        title: &str,
        body: &str,
        card: &RenderedCard,
    ) -> Result<MessageId, AppError> {
        let Some(delivery) = self.card_delivery.as_ref() else {
            return Err(AppError::Discord(
                "card delivery port is not configured".to_owned(),
            ));
        };
        let heading = format!("## {title}");
        delivery
            .send_rendered_card(channel_id, Some(&heading), body, card, Some(title))
            .await
    }

    async fn send_text_message(
        &self,
        guild_id: GuildId,
        channel_id: ChannelId,
        text: &str,
    ) -> Result<MessageId, AppError> {
        let Some(gateway) = self.gateway.as_ref() else {
            return Err(AppError::Discord(
                "discord gateway port is not configured".to_owned(),
            ));
        };
        gateway
            .send_channel_message(guild_id, channel_id, text)
            .await
    }

    async fn record_config_audit(
        &self,
        actor_id: UserId,
        guild_id: GuildId,
        kind: GreetingKind,
        cfg: &GreetingConfig,
    ) {
        let Some(audit_repo) = self.audit_repo.as_ref() else {
            return;
        };
        let now_ms = self.clock.now_epoch_ms();
        let entry = AuditLogEntry {
            id: next_audit_id(now_ms, &self.audit_seq),
            guild_id,
            kind: "greeting.config".to_owned(),
            actor_id: Some(actor_id),
            target_user_id: None,
            channel_id: cfg.channel_id,
            summary: format!(
                "Updated {} greeting (enabled={}, mode={:?})",
                kind.as_str(),
                cfg.enabled,
                cfg.mode
            ),
            details_json: Some(
                serde_json::json!({
                    "kind": kind.as_str(),
                    "enabled": cfg.enabled,
                    "channel_id": cfg.channel_id.map(ChannelId::get),
                    "mode": match cfg.mode {
                        GreetingMode::Card => "card",
                        GreetingMode::Text => "text",
                    },
                    "has_custom_message": cfg.custom_message.is_some(),
                })
                .to_string(),
            ),
            created_at_epoch_ms: now_ms,
        };
        if let Err(err) = audit_repo.record_audit_log(&entry).await {
            tracing::warn!(
                guild_id = %guild_id,
                error = %err,
                "failed recording greeting config audit log"
            );
        }
    }
}

struct PreparedGreeting {
    title: String,
    body: String,
    fallback_text: String,
    card_kind: CardKind,
}

fn compose_greeting(
    translator: &Translator,
    locale: Locale,
    req: &GreetingRequest,
    greeting_cfg: &GreetingConfig,
) -> Result<PreparedGreeting, AppError> {
    let safe_user = sanitize_inline_text(&req.username, "Traveler");
    let safe_guild = sanitize_inline_text(&req.guild_name, "Nebulosa");

    let mut args = FluentArgs::new();
    args.set("user", safe_user.as_str());
    args.set("guild", safe_guild.as_str());

    let (title_key, body_key, cta_key) = match req.kind {
        GreetingKind::Welcome => (
            "greeting-welcome-title",
            "greeting-welcome-body",
            Some("greeting-welcome-cta"),
        ),
        GreetingKind::Goodbye => ("greeting-goodbye-title", "greeting-goodbye-body", None),
    };

    let title = translator.translate(locale, title_key, Some(&args))?;
    let base_body = translator.translate(locale, body_key, Some(&args))?;

    let mut body_lines = Vec::with_capacity(4);
    body_lines.push(format!("<@{}> — {base_body}", req.user_id.get()));

    if let Some(custom_tpl) = greeting_cfg.custom_message.as_deref() {
        let interpolated = interpolate_custom_message(
            custom_tpl,
            req.user_id,
            &safe_user,
            &safe_guild,
            req.member_count,
        );
        if !interpolated.is_empty() {
            body_lines.push(interpolated);
        }
    } else if let Some(count) = req.member_count {
        body_lines.push(format!("`#{count}`"));
    }

    if let Some(key) = cta_key {
        body_lines.push(translator.translate(locale, key, None)?);
    }

    let body = body_lines.join("\n");
    let fallback_text = format!("## {title}\n{body}");
    let card_kind = match req.kind {
        GreetingKind::Welcome => CardKind::Welcome {
            username: safe_user,
            guild_name: safe_guild,
        },
        GreetingKind::Goodbye => CardKind::Goodbye {
            username: safe_user,
            guild_name: safe_guild,
        },
    };

    Ok(PreparedGreeting {
        title,
        body,
        fallback_text,
        card_kind,
    })
}

enum CustomMessageUpdate {
    Unchanged,
    Clear,
    Set(String),
}

fn normalize_custom_message(raw: Option<&str>) -> Result<CustomMessageUpdate, AppError> {
    let Some(input) = raw else {
        return Ok(CustomMessageUpdate::Unchanged);
    };
    let cleaned = strip_bidi_isolates(input).trim().to_owned();
    if cleaned.is_empty() {
        return Ok(CustomMessageUpdate::Clear);
    }
    if cleaned.chars().count() > MAX_CUSTOM_MESSAGE_CHARS {
        return Err(AppError::Domain(DomainError::Validation(format!(
            "custom_message must be <= {MAX_CUSTOM_MESSAGE_CHARS} characters"
        ))));
    }
    Ok(CustomMessageUpdate::Set(cleaned))
}

fn interpolate_custom_message(
    template: &str,
    user_id: UserId,
    username: &str,
    guild_name: &str,
    member_count: Option<u64>,
) -> String {
    let mention = format!("<@{}>", user_id.get());
    let count_str = member_count.map_or_else(|| "—".to_owned(), |c| c.to_string());
    let expanded = strip_bidi_isolates(template)
        .replace("{user}", &mention)
        .replace("{username}", username)
        .replace("{guild}", guild_name)
        .replace("{member_count}", &count_str)
        .replace("{count}", &count_str);
    expanded.trim().to_owned()
}

fn sanitize_inline_text(input: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars() {
        if is_bidi_or_isolate(ch) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        out.push(ch);
        prev_space = false;
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn strip_bidi_isolates(input: &str) -> String {
    input
        .chars()
        .filter(|&ch| !is_bidi_or_isolate(ch))
        .collect()
}

const fn is_bidi_or_isolate(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn next_audit_id(now_ms: i64, counter: &AtomicU64) -> u64 {
    let seq = counter.fetch_add(1, Ordering::Relaxed) + 1;
    let ts = u64::try_from(now_ms.max(0)).unwrap_or(0);
    let combined = if ts == 0 {
        seq
    } else {
        (ts << 16) | (seq & 0xFFFF)
    };
    (combined & i64::MAX.cast_unsigned()).max(1)
}

/// Bounded `tokio::sync::mpsc` queue using non-blocking `try_send` with immediate
/// Components V2 text fallback on saturation so join raids never drop or starve workers.
#[derive(Clone)]
pub struct GreetingQueue {
    tx: mpsc::Sender<GreetingRequest>,
    service: Arc<GreetingService>,
}

impl std::fmt::Debug for GreetingQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GreetingQueue")
            .field("available_capacity", &self.tx.capacity())
            .field("max_capacity", &self.tx.max_capacity())
            .finish_non_exhaustive()
    }
}

impl GreetingQueue {
    /// Creates a [`GreetingQueue`] with bounded `capacity` and spawns its background worker.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Domain`] if `capacity == 0`.
    pub fn new(service: Arc<GreetingService>, capacity: usize) -> Result<Self, AppError> {
        if capacity == 0 {
            return Err(AppError::Domain(DomainError::Validation(
                "greeting queue capacity must be >= 1".to_owned(),
            )));
        }
        let (tx, rx) = mpsc::channel(capacity);
        let worker_service = Arc::clone(&service);
        tokio::spawn(run_greeting_worker(rx, worker_service));
        Ok(Self { tx, service })
    }

    /// Creates a [`GreetingQueue`] using [`DEFAULT_GREETING_QUEUE_CAPACITY`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if queue creation fails.
    pub fn spawn_default(service: Arc<GreetingService>) -> Result<Self, AppError> {
        Self::new(service, DEFAULT_GREETING_QUEUE_CAPACITY)
    }

    /// Enqueues a greeting using non-blocking `try_send`, immediately falling back to
    /// lightweight Components V2 text delivery on saturation or [`GreetingMode::Text`].
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if config loading or fallback delivery fails.
    pub async fn enqueue(&self, req: GreetingRequest) -> Result<GreetingDispatchStatus, AppError> {
        if req.dry_run {
            let outcome = self.service.execute_greeting(req).await?;
            return Ok(GreetingDispatchStatus::Completed(outcome));
        }

        let config = self
            .service
            .guild_configs()
            .get_or_default(req.guild_id)
            .await?;
        let greeting_cfg = req.kind.config_from(&config);
        if !greeting_cfg.enabled {
            return Ok(GreetingDispatchStatus::SkippedDisabled);
        }
        if req
            .override_channel_id
            .or(greeting_cfg.channel_id)
            .is_none()
        {
            return Ok(GreetingDispatchStatus::SkippedNoChannel);
        }

        if greeting_cfg.mode == GreetingMode::Text {
            return self
                .deliver_immediate_text(&config, &req, GreetingFallbackReason::TextMode)
                .await;
        }

        match self.tx.try_send(req) {
            Ok(()) => Ok(GreetingDispatchStatus::Queued),
            Err(mpsc::error::TrySendError::Full(rejected)) => {
                tracing::warn!(
                    guild_id = %rejected.guild_id,
                    user_id = %rejected.user_id,
                    kind = rejected.kind.as_str(),
                    "greeting queue saturated; immediately sending Components V2 text fallback"
                );
                self.deliver_immediate_text(
                    &config,
                    &rejected,
                    GreetingFallbackReason::QueueSaturated,
                )
                .await
            }
            Err(mpsc::error::TrySendError::Closed(rejected)) => {
                tracing::warn!(
                    guild_id = %rejected.guild_id,
                    user_id = %rejected.user_id,
                    kind = rejected.kind.as_str(),
                    "greeting queue closed; immediately sending Components V2 text fallback"
                );
                self.deliver_immediate_text(&config, &rejected, GreetingFallbackReason::QueueClosed)
                    .await
            }
        }
    }

    async fn deliver_immediate_text(
        &self,
        config: &GuildConfig,
        req: &GreetingRequest,
        reason: GreetingFallbackReason,
    ) -> Result<GreetingDispatchStatus, AppError> {
        let Some(message_id) = self.service.send_lightweight_fallback(config, req).await? else {
            return Ok(GreetingDispatchStatus::SkippedNoChannel);
        };
        Ok(GreetingDispatchStatus::SentTextFallback { reason, message_id })
    }

    /// Returns the remaining free slots in the bounded queue.
    #[must_use]
    pub fn available_capacity(&self) -> usize {
        self.tx.capacity()
    }

    /// Returns the configured maximum queue capacity.
    #[must_use]
    pub fn max_capacity(&self) -> usize {
        self.tx.max_capacity()
    }
}

async fn run_greeting_worker(
    mut rx: mpsc::Receiver<GreetingRequest>,
    service: Arc<GreetingService>,
) {
    while let Some(req) = rx.recv().await {
        let guild_id = req.guild_id;
        let user_id = req.user_id;
        let kind = req.kind;
        if let Err(err) = service.execute_greeting(req).await {
            tracing::error!(
                guild_id = %guild_id,
                user_id = %user_id,
                kind = kind.as_str(),
                error = %err,
                "queued greeting dispatch failed"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use nebulosa_domain::{RoleId, RoleId as DomainRoleId};
    use tokio::sync::Notify;

    use super::*;
    use crate::{BoxFuture, CardFormat, GuildConfigRepo, NebulosaCaches};

    #[derive(Default)]
    struct InMemoryGuildRepo {
        rows: Mutex<HashMap<GuildId, GuildConfig>>,
    }

    impl GuildConfigRepo for InMemoryGuildRepo {
        fn get_guild_config(
            &self,
            guild_id: GuildId,
        ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard.get(&guild_id).cloned())
            })
        }

        fn upsert_guild_config<'a>(
            &'a self,
            config: &'a GuildConfig,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.insert(config.guild_id, config.clone());
                Ok(())
            })
        }
    }

    #[derive(Default)]
    struct SpyAuditRepo {
        entries: Mutex<Vec<AuditLogEntry>>,
    }

    impl AuditLogRepo for SpyAuditRepo {
        fn record_audit_log<'a>(
            &'a self,
            entry: &'a AuditLogEntry,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .entries
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.push(entry.clone());
                Ok(())
            })
        }

        fn list_audit_logs(
            &self,
            guild_id: GuildId,
            limit: u32,
        ) -> BoxFuture<'_, Result<Vec<AuditLogEntry>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .entries
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let mut out: Vec<AuditLogEntry> = guard
                    .iter()
                    .filter(|e| e.guild_id == guild_id)
                    .cloned()
                    .collect();
                out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
                Ok(out)
            })
        }
    }

    enum RenderBehavior {
        OkWebp,
        Error,
        Slow(Duration),
        Gate {
            entered: Arc<Notify>,
            release: Arc<Notify>,
        },
    }

    struct MockRenderer {
        behavior: RenderBehavior,
        calls: AtomicUsize,
        requests: Mutex<Vec<CardRenderRequest>>,
    }

    impl MockRenderer {
        fn new(behavior: RenderBehavior) -> Self {
            Self {
                behavior,
                calls: AtomicUsize::new(0),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl CardRenderPort for MockRenderer {
        fn supports_animated_webp(&self) -> bool {
            true
        }

        fn render_card(
            &self,
            request: CardRenderRequest,
        ) -> BoxFuture<'_, Result<RenderedCard, AppError>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if let Ok(mut guard) = self.requests.lock() {
                    guard.push(request);
                }
                match &self.behavior {
                    RenderBehavior::OkWebp => Ok(RenderedCard {
                        bytes: b"RIFFTESTWEBPVP8X".to_vec(),
                        format: CardFormat::AnimatedWebp,
                    }),
                    RenderBehavior::Error => Err(AppError::Render("takumi failed".to_owned())),
                    RenderBehavior::Slow(dur) => {
                        tokio::time::sleep(*dur).await;
                        Ok(RenderedCard {
                            bytes: b"RIFFSLOW".to_vec(),
                            format: CardFormat::AnimatedWebp,
                        })
                    }
                    RenderBehavior::Gate { entered, release } => {
                        entered.notify_one();
                        release.notified().await;
                        Ok(RenderedCard {
                            bytes: b"RIFFGATED".to_vec(),
                            format: CardFormat::AnimatedWebp,
                        })
                    }
                }
            })
        }
    }

    #[allow(dead_code)]
    struct RecordedCardSend {
        channel_id: ChannelId,
        title: Option<String>,
        body: String,
        format: CardFormat,
    }

    #[derive(Default)]
    struct SpyDelivery {
        cards: Mutex<Vec<RecordedCardSend>>,
        texts: Mutex<Vec<(GuildId, ChannelId, String)>>,
        fail_cards: bool,
        notify_on_send: Option<Arc<Notify>>,
    }

    impl CardDeliveryPort for SpyDelivery {
        fn send_rendered_card<'a>(
            &'a self,
            channel_id: ChannelId,
            title: Option<&'a str>,
            body: &'a str,
            card: &'a RenderedCard,
            _description: Option<&'a str>,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async move {
                if self.fail_cards {
                    return Err(AppError::Discord("upload rejected".to_owned()));
                }
                let mut guard = self
                    .cards
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push(RecordedCardSend {
                    channel_id,
                    title: title.map(str::to_owned),
                    body: body.to_owned(),
                    format: card.format,
                });
                let id = MessageId::new(1_000 + u64::try_from(guard.len()).unwrap_or(1))?;
                if let Some(notify) = &self.notify_on_send {
                    notify.notify_one();
                }
                Ok(id)
            })
        }

        fn send_v2_file<'a>(
            &'a self,
            _channel_id: ChannelId,
            _summary_markdown: &'a str,
            _filename: &'a str,
            _bytes: Vec<u8>,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async { MessageId::new(1).map_err(AppError::from) })
        }

        fn send_dm_v2_file<'a>(
            &'a self,
            _user_id: UserId,
            _summary_markdown: &'a str,
            _filename: &'a str,
            _bytes: Vec<u8>,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl DiscordGatewayPort for SpyDelivery {
        fn send_channel_message<'a>(
            &'a self,
            guild_id: GuildId,
            channel_id: ChannelId,
            text: &'a str,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .texts
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((guild_id, channel_id, text.to_owned()));
                let id = MessageId::new(2_000 + u64::try_from(guard.len()).unwrap_or(1))?;
                if let Some(notify) = &self.notify_on_send {
                    notify.notify_one();
                }
                Ok(id)
            })
        }

        fn send_direct_message<'a>(
            &'a self,
            _user_id: UserId,
            _text: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn apply_timeout<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _duration_secs: u64,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn remove_timeout<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn kick_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn ban_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _delete_message_seconds: u32,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn unban_member<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn sync_member_roles<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _add_roles: &'a [DomainRoleId],
            _remove_roles: &'a [DomainRoleId],
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct FixedClock(i64);
    impl ClockPort for FixedClock {
        fn now_epoch_ms(&self) -> i64 {
            self.0
        }
    }

    fn make_actor(
        user_id: u64,
        is_admin: bool,
        roles: Vec<RoleId>,
    ) -> Result<ActorAuthority, DomainError> {
        Ok(ActorAuthority {
            user_id: UserId::new(user_id)?,
            is_guild_owner: false,
            is_administrator: is_admin,
            has_manage_guild: false,
            highest_role_position: 10,
            role_ids: roles,
        })
    }

    #[tokio::test]
    async fn configure_greeting_enforces_permission_and_validates_template()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(InMemoryGuildRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let guild_configs = Arc::new(GuildConfigService::new(repo, caches));
        let translator = Arc::new(Translator::new()?);
        let renderer = Arc::new(MockRenderer::new(RenderBehavior::OkWebp));
        let audit_repo = Arc::new(SpyAuditRepo::default());
        let svc = GreetingService::new(guild_configs.clone(), translator, renderer)
            .with_audit_repo(audit_repo.clone())
            .with_clock(Arc::new(FixedClock(1_700_000_000_000)));

        let gid = GuildId::new(100)?;
        let ch = ChannelId::new(200)?;
        let plain = make_actor(10, false, vec![])?;
        let admin = make_actor(11, true, vec![])?;

        assert!(matches!(
            svc.configure_greeting(
                &plain,
                gid,
                ConfigureGreetingInput {
                    kind: GreetingKind::Welcome,
                    enabled: Some(true),
                    channel_id: Some(ch),
                    mode: Some(GreetingMode::Card),
                    custom_message: Some("Hello {user}".to_owned()),
                }
            )
            .await,
            Err(AppError::Domain(DomainError::PermissionDenied(
                "greeting.manage"
            )))
        ));

        let updated = svc
            .configure_greeting(
                &admin,
                gid,
                ConfigureGreetingInput {
                    kind: GreetingKind::Welcome,
                    enabled: Some(true),
                    channel_id: Some(ch),
                    mode: Some(GreetingMode::Card),
                    custom_message: Some("Welcome {user} to {guild} (#{member_count})!".to_owned()),
                },
            )
            .await?;
        assert!(updated.welcome.enabled);
        assert_eq!(updated.welcome.channel_id, Some(ch));
        assert_eq!(
            updated.welcome.custom_message.as_deref(),
            Some("Welcome {user} to {guild} (#{member_count})!")
        );

        let too_long = "a".repeat(MAX_CUSTOM_MESSAGE_CHARS + 1);
        assert!(matches!(
            svc.configure_greeting(
                &admin,
                gid,
                ConfigureGreetingInput {
                    kind: GreetingKind::Welcome,
                    enabled: None,
                    channel_id: None,
                    mode: None,
                    custom_message: Some(too_long),
                }
            )
            .await,
            Err(AppError::Domain(DomainError::Validation(_)))
        ));
        assert_eq!(audit_repo.list_audit_logs(gid, 10).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn configure_greeting_allows_delegated_role_and_clears_blank_template()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(InMemoryGuildRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let guild_configs = Arc::new(GuildConfigService::new(repo, caches));
        let translator = Arc::new(Translator::new()?);
        let renderer = Arc::new(MockRenderer::new(RenderBehavior::OkWebp));
        let svc = GreetingService::new(guild_configs.clone(), translator, renderer);

        let gid = GuildId::new(101)?;
        let greeting_role = RoleId::new(300)?;
        let delegated = make_actor(12, false, vec![greeting_role])?;
        let owner = ActorAuthority {
            user_id: UserId::new(1)?,
            is_guild_owner: true,
            is_administrator: true,
            has_manage_guild: true,
            highest_role_position: 100,
            role_ids: vec![],
        };
        guild_configs
            .update_authorized(&owner, gid, |cfg| {
                cfg.permission_roles
                    .insert(PermissionKey::GreetingManage, vec![greeting_role]);
                cfg.welcome.custom_message = Some("Initial".to_owned());
                Ok(())
            })
            .await?;

        let cleared = svc
            .configure_greeting(
                &delegated,
                gid,
                ConfigureGreetingInput {
                    kind: GreetingKind::Welcome,
                    enabled: Some(true),
                    channel_id: Some(ChannelId::new(201)?),
                    mode: Some(GreetingMode::Text),
                    custom_message: Some("   ".to_owned()),
                },
            )
            .await?;
        assert_eq!(cleared.welcome.mode, GreetingMode::Text);
        assert!(cleared.welcome.custom_message.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn unified_execute_greeting_matches_live_and_dry_run_across_locales()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(InMemoryGuildRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let guild_configs = Arc::new(GuildConfigService::new(repo, caches));
        let translator = Arc::new(Translator::new()?);
        let gid = GuildId::new(500)?;
        let ch = ChannelId::new(600)?;
        let uid = UserId::new(700)?;
        let admin = make_actor(1, true, vec![])?;

        let renderer = Arc::new(MockRenderer::new(RenderBehavior::OkWebp));
        let delivery = Arc::new(SpyDelivery::default());
        let svc = GreetingService::new(guild_configs.clone(), translator, renderer.clone())
            .with_gateway(delivery.clone())
            .with_card_delivery(delivery.clone());

        let base_req = GreetingRequest {
            guild_id: gid,
            user_id: uid,
            username: "Astra".to_owned(),
            guild_name: "Nebula".to_owned(),
            kind: GreetingKind::Welcome,
            member_count: Some(42),
            dry_run: false,
            override_channel_id: None,
        };
        assert!(matches!(
            svc.execute_greeting(base_req.clone()).await?,
            GreetingOutcome::SkippedDisabled { .. }
        ));
        assert_eq!(renderer.calls.load(Ordering::SeqCst), 0);

        let mut preview_req = base_req.clone();
        preview_req.dry_run = true;
        let preview = svc.execute_greeting(preview_req.clone()).await?;
        match preview {
            GreetingOutcome::Preview(exec) => {
                assert!(!exec.module_enabled);
                assert!(exec.rendered_card.is_some());
                assert!(exec.delivered_channel_id.is_none());
                assert!(!exec.title.contains('\u{2068}'));
            }
            other => return Err(format!("expected preview, got {other:?}").into()),
        }
        assert!(delivery.cards.lock().map_err(|e| e.to_string())?.is_empty());

        guild_configs
            .update_authorized(&admin, gid, |cfg| {
                cfg.locale = Locale::Ja;
                cfg.welcome = GreetingConfig {
                    enabled: true,
                    channel_id: Some(ch),
                    mode: GreetingMode::Card,
                    custom_message: Some("ようこそ {user} · {guild} (#{member_count})".to_owned()),
                };
                cfg.goodbye = GreetingConfig {
                    enabled: true,
                    channel_id: Some(ch),
                    mode: GreetingMode::Card,
                    custom_message: None,
                };
                Ok(())
            })
            .await?;

        let live = svc.execute_greeting(base_req).await?;
        let preview_enabled = svc.execute_greeting(preview_req).await?;
        match (live, preview_enabled) {
            (GreetingOutcome::Delivered(l), GreetingOutcome::Preview(p)) => {
                assert_eq!(l.title, p.title);
                assert_eq!(l.body, p.body);
                assert_eq!(l.fallback_text, p.fallback_text);
                assert_eq!(l.rendered_card, p.rendered_card);
                assert_eq!(l.delivered_channel_id, Some(ch));
                assert!(l.body.contains("<@700>"));
                assert!(l.body.contains("42"));
            }
            other => return Err(format!("unexpected outcomes: {other:?}").into()),
        }

        let goodbye_out = svc
            .execute_greeting(GreetingRequest {
                guild_id: gid,
                user_id: uid,
                username: "Astra".to_owned(),
                guild_name: "Nebula".to_owned(),
                kind: GreetingKind::Goodbye,
                member_count: Some(41),
                dry_run: false,
                override_channel_id: None,
            })
            .await?;
        assert!(matches!(goodbye_out, GreetingOutcome::Delivered(_)));
        assert_eq!(delivery.cards.lock().map_err(|e| e.to_string())?.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn greeting_falls_back_to_v2_text_on_render_error_timeout_delivery_fail_and_text_mode()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(InMemoryGuildRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let guild_configs = Arc::new(GuildConfigService::new(repo, caches));
        let translator = Arc::new(Translator::new()?);
        let gid = GuildId::new(501)?;
        let ch = ChannelId::new(601)?;
        let uid = UserId::new(701)?;
        let admin = make_actor(1, true, vec![])?;

        guild_configs
            .update_authorized(&admin, gid, |cfg| {
                cfg.welcome = GreetingConfig {
                    enabled: true,
                    channel_id: Some(ch),
                    mode: GreetingMode::Card,
                    custom_message: None,
                };
                Ok(())
            })
            .await?;

        let delivery = Arc::new(SpyDelivery::default());
        let base_req = GreetingRequest {
            guild_id: gid,
            user_id: uid,
            username: "Nova".to_owned(),
            guild_name: "Orbit".to_owned(),
            kind: GreetingKind::Welcome,
            member_count: None,
            dry_run: false,
            override_channel_id: None,
        };

        let err_svc = GreetingService::new(
            guild_configs.clone(),
            translator.clone(),
            Arc::new(MockRenderer::new(RenderBehavior::Error)),
        )
        .with_gateway(delivery.clone())
        .with_card_delivery(delivery.clone());
        let err_out = err_svc.execute_greeting(base_req.clone()).await?;
        assert!(matches!(
            err_out,
            GreetingOutcome::Delivered(ref exec) if exec.fallback_reason == Some(GreetingFallbackReason::RenderError)
        ));

        let slow_svc = GreetingService::new(
            guild_configs.clone(),
            translator.clone(),
            Arc::new(MockRenderer::new(RenderBehavior::Slow(
                Duration::from_secs(5),
            ))),
        )
        .with_gateway(delivery.clone())
        .with_card_delivery(delivery.clone())
        .with_render_timeout(Duration::from_millis(15));
        let slow_out = slow_svc.execute_greeting(base_req.clone()).await?;
        assert!(matches!(
            slow_out,
            GreetingOutcome::Delivered(ref exec) if exec.fallback_reason == Some(GreetingFallbackReason::RenderTimeout)
        ));

        let fail_upload_delivery = Arc::new(SpyDelivery {
            fail_cards: true,
            ..Default::default()
        });
        let upload_fail_svc = GreetingService::new(
            guild_configs.clone(),
            translator.clone(),
            Arc::new(MockRenderer::new(RenderBehavior::OkWebp)),
        )
        .with_gateway(fail_upload_delivery.clone())
        .with_card_delivery(fail_upload_delivery.clone());
        let upload_fail_out = upload_fail_svc.execute_greeting(base_req.clone()).await?;
        assert!(matches!(
            upload_fail_out,
            GreetingOutcome::Delivered(ref exec) if exec.fallback_reason == Some(GreetingFallbackReason::DeliveryFallback)
        ));

        err_svc
            .configure_greeting(
                &admin,
                gid,
                ConfigureGreetingInput {
                    kind: GreetingKind::Welcome,
                    enabled: None,
                    channel_id: None,
                    mode: Some(GreetingMode::Text),
                    custom_message: None,
                },
            )
            .await?;
        let text_renderer = Arc::new(MockRenderer::new(RenderBehavior::OkWebp));
        let text_svc = GreetingService::new(guild_configs, translator, text_renderer.clone())
            .with_gateway(delivery.clone())
            .with_card_delivery(delivery.clone());
        let text_out = text_svc.execute_greeting(base_req).await?;
        assert_eq!(text_renderer.calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            text_out,
            GreetingOutcome::Delivered(ref exec) if exec.fallback_reason == Some(GreetingFallbackReason::TextMode)
        ));
        assert_eq!(delivery.texts.lock().map_err(|e| e.to_string())?.len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn greeting_queue_falls_back_immediately_on_raid_saturation()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo = Arc::new(InMemoryGuildRepo::default());
        let caches = NebulosaCaches::new(16, 16);
        let guild_configs = Arc::new(GuildConfigService::new(repo, caches));
        let translator = Arc::new(Translator::new()?);
        let gid = GuildId::new(800)?;
        let ch = ChannelId::new(900)?;
        let admin = make_actor(1, true, vec![])?;

        guild_configs
            .update_authorized(&admin, gid, |cfg| {
                cfg.welcome = GreetingConfig {
                    enabled: true,
                    channel_id: Some(ch),
                    mode: GreetingMode::Card,
                    custom_message: None,
                };
                Ok(())
            })
            .await?;

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let card_done = Arc::new(Notify::new());
        let renderer = Arc::new(MockRenderer::new(RenderBehavior::Gate {
            entered: entered.clone(),
            release: release.clone(),
        }));
        let delivery = Arc::new(SpyDelivery {
            notify_on_send: Some(card_done.clone()),
            ..Default::default()
        });

        let service = Arc::new(
            GreetingService::new(guild_configs, translator, renderer)
                .with_gateway(delivery.clone())
                .with_card_delivery(delivery.clone()),
        );
        let queue = GreetingQueue::new(service, 1)?;

        let make_req = |uid: u64| -> Result<GreetingRequest, DomainError> {
            Ok(GreetingRequest {
                guild_id: gid,
                user_id: UserId::new(uid)?,
                username: format!("User{uid}"),
                guild_name: "RaidServer".to_owned(),
                kind: GreetingKind::Welcome,
                member_count: Some(100),
                dry_run: false,
                override_channel_id: None,
            })
        };

        // 1st request enters worker and blocks in Gate renderer.
        assert!(matches!(
            queue.enqueue(make_req(1)?).await?,
            GreetingDispatchStatus::Queued
        ));
        entered.notified().await;

        // 2nd request fills the 1-slot channel buffer.
        assert!(matches!(
            queue.enqueue(make_req(2)?).await?,
            GreetingDispatchStatus::Queued
        ));

        // 3rd request hits saturation (`try_send` full) and immediately delivers text fallback!
        let status3 = queue.enqueue(make_req(3)?).await?;
        assert!(matches!(
            status3,
            GreetingDispatchStatus::SentTextFallback {
                reason: GreetingFallbackReason::QueueSaturated,
                ..
            }
        ));
        assert_eq!(delivery.texts.lock().map_err(|e| e.to_string())?.len(), 1);

        // Release blocked renderers and confirm queued items drain cleanly.
        release.notify_waiters();
        card_done.notified().await;
        Ok(())
    }
}
