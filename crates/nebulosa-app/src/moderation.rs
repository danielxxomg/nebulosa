//! Guild moderation use-case service, auto-escalation, and timed sanction expiry (Phase 5).

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nebulosa_domain::{
    ActorAuthority, ChannelId, DomainError, GuildConfig, GuildId, Infraction, InfractionId,
    InfractionKind, ModerationTarget, PermissionKey, UserId, WarnEscalation, active_warn_count,
    authorize_permission, deactivate_active_bans, deactivate_active_mutes,
    deactivate_latest_active_warn, validate_moderation_target,
};

use crate::{
    AppError, AuditLogEntry, AuditLogRepo, ClockPort, DiscordGatewayPort, GuildConfigService,
    ModerationRepo, TicketChannelPort,
};

/// Maximum Discord member timeout duration (`28` days in seconds).
pub const MAX_TIMEOUT_SECS: u64 = 28 * 24 * 3600;

/// Maximum message deletion history allowed by Discord bans (`7` days in seconds).
pub const MAX_BAN_DELETE_SECONDS: u32 = 7 * 24 * 3600;

static NEXT_MOD_ID_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_record_id(now_ms: i64) -> u64 {
    let ts = u64::try_from(now_ms.max(0)).unwrap_or(0);
    let capped_ts = ts.min((1_u64 << 43) - 1);
    let seq = NEXT_MOD_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let low = (seq % 0xF_FFFF) + 1;
    (capped_ts << 20) | low
}

/// Returns `true` when `reason` matches one of [`validate_moderation_target`]'s
/// domain rejection messages so adapters can format localized target-blocked replies.
#[must_use]
pub fn is_target_validation_message(reason: &str) -> bool {
    matches!(
        reason,
        "cannot apply moderation action to yourself"
            | "cannot apply moderation action to the bot itself"
            | "cannot apply moderation action to another bot"
            | "cannot apply moderation action to the guild owner"
            | "target role is equal to or higher than the bot's highest role"
            | "target role is equal to or higher than the moderator's highest role"
    )
}

/// Returns `true` when `reason` indicates no active warning existed during `unwarn`.
#[must_use]
pub fn is_no_active_warn_message(reason: &str) -> bool {
    reason == "no active warnings found for target member"
}

/// Guild, actor, and bot hierarchy context required for moderation actions.
#[derive(Debug, Clone, Copy)]
pub struct ModerationContext<'a> {
    /// Owning Discord guild identifier.
    pub guild_id: GuildId,
    /// Invoking moderator's resolved authority.
    pub actor: &'a ActorAuthority,
    /// Current bot user ID (blocked from self-moderation).
    pub bot_user_id: UserId,
    /// Bot member's highest role position in `guild_id`.
    pub bot_highest_role_position: i64,
}

/// Automatic threshold escalation applied after a warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarnEscalationResult {
    /// Domain threshold action that triggered.
    pub escalation: WarnEscalation,
    /// Persisted escalation infraction (`Mute`, `Kick`, or `Ban`).
    pub infraction: Infraction,
}

/// Outcome returned by [`ModerationService::warn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarnOutcome {
    /// Newly created warning infraction.
    pub infraction: Infraction,
    /// Total active warnings for the target member after this warning.
    pub active_warns: u32,
    /// Automatic escalation applied when `WarnThresholds` triggered, if any.
    pub escalated: Option<WarnEscalationResult>,
}

/// Outcome returned by [`ModerationService::unwarn`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnwarnOutcome {
    /// Infraction ID of the deactivated warning.
    pub deactivated_id: InfractionId,
    /// Remaining active warning count for the target member.
    pub remaining_active_warns: u32,
}

/// Outcome returned by [`ModerationService::unmute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmuteOutcome {
    /// Active mute infraction IDs deactivated in storage.
    pub deactivated_ids: Vec<InfractionId>,
}

/// Outcome returned by [`ModerationService::unban`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnbanOutcome {
    /// Active ban/tempban infraction IDs deactivated in storage.
    pub deactivated_ids: Vec<InfractionId>,
}

/// Summary counters returned by [`ModerationService::reap_expired_sanctions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReapReport {
    /// Total expired rows inspected.
    pub scanned: usize,
    /// Expired tempbans unbanned on Discord and deactivated in storage.
    pub unbanned_tempbans: usize,
    /// Expired mutes deactivated in storage.
    pub expired_mutes: usize,
    /// Rows that failed processing and remain active for retry.
    pub failed: usize,
}

struct AuditEventParams<'a> {
    guild_id: GuildId,
    kind: &'a str,
    actor_id: Option<UserId>,
    target_user_id: Option<UserId>,
    channel_id: Option<ChannelId>,
    summary: String,
    details_json: Option<String>,
    now_ms: i64,
}

/// Application service implementing atomic moderation, threshold escalation,
/// channel locking, history lookup, and timed sanction expiry.
#[derive(Clone)]
pub struct ModerationService {
    guild_configs: Arc<GuildConfigService>,
    repo: Arc<dyn ModerationRepo>,
    gateway: Arc<dyn DiscordGatewayPort>,
    channel_admin: Option<Arc<dyn TicketChannelPort>>,
    audit_repo: Option<Arc<dyn AuditLogRepo>>,
    clock: Arc<dyn ClockPort>,
}

impl fmt::Debug for ModerationService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModerationService")
            .field("has_channel_admin", &self.channel_admin.is_some())
            .field("has_audit_repo", &self.audit_repo.is_some())
            .finish_non_exhaustive()
    }
}

impl ModerationService {
    /// Creates a new [`ModerationService`].
    #[must_use]
    pub fn new(
        guild_configs: Arc<GuildConfigService>,
        repo: Arc<dyn ModerationRepo>,
        gateway: Arc<dyn DiscordGatewayPort>,
        clock: Arc<dyn ClockPort>,
    ) -> Self {
        Self {
            guild_configs,
            repo,
            gateway,
            channel_admin: None,
            audit_repo: None,
            clock,
        }
    }

    /// Attaches the [`TicketChannelPort`] used by `lock_channel` and `unlock_channel`.
    #[must_use]
    pub fn with_channel_admin(mut self, channel_admin: Arc<dyn TicketChannelPort>) -> Self {
        self.channel_admin = Some(channel_admin);
        self
    }

    /// Attaches an optional [`AuditLogRepo`] for recording moderation audit events.
    #[must_use]
    pub fn with_audit_repo(mut self, audit_repo: Arc<dyn AuditLogRepo>) -> Self {
        self.audit_repo = Some(audit_repo);
        self
    }

    /// Records a warning, evaluates `WarnThresholds`, and executes any automatic escalation.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, validation error, storage
    /// failure, or Discord escalation failure.
    pub async fn warn(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        reason: &str,
    ) -> Result<WarnOutcome, AppError> {
        let cfg = self
            .authorize_and_validate(ctx, PermissionKey::ModerationWarn, target)
            .await?;

        let now_ms = self.clock.now_epoch_ms();
        let inf_id = InfractionId::new(next_record_id(now_ms))?;
        let infraction = Infraction::issue(
            inf_id,
            ctx.guild_id,
            target.user_id,
            ctx.actor.user_id,
            InfractionKind::Warn,
            reason,
            None,
            now_ms,
        )?;

        self.repo.record_infraction(&infraction).await?;
        let all_warns = self
            .repo
            .list_infractions(
                ctx.guild_id,
                Some(target.user_id),
                Some(InfractionKind::Warn),
                None,
            )
            .await?;
        let active_warns = active_warn_count(&all_warns, target.user_id);

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.warn",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!(
                "Warned user {} (active warns: {active_warns}): {}",
                target.user_id, infraction.reason
            ),
            details_json: Some(
                serde_json::json!({
                    "infraction_id": infraction.id.get(),
                    "active_warns": active_warns,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        let escalated = match cfg.warn_thresholds.evaluate(active_warns) {
            Some(escalation) => {
                let esc_inf = self
                    .execute_warn_escalation(ctx, target.user_id, active_warns, escalation)
                    .await?;
                Some(WarnEscalationResult {
                    escalation,
                    infraction: esc_inf,
                })
            }
            None => None,
        };

        Ok(WarnOutcome {
            infraction,
            active_warns,
            escalated,
        })
    }

    /// Deactivates the most recent active warning for `target`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, missing active warning,
    /// or storage failure.
    pub async fn unwarn(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        reason: Option<&str>,
    ) -> Result<UnwarnOutcome, AppError> {
        self.authorize_and_validate(ctx, PermissionKey::ModerationWarn, target)
            .await?;

        let now_ms = self.clock.now_epoch_ms();
        let mut warns = self
            .repo
            .list_infractions(
                ctx.guild_id,
                Some(target.user_id),
                Some(InfractionKind::Warn),
                None,
            )
            .await?;

        let deactivated_id =
            deactivate_latest_active_warn(&mut warns, target.user_id, ctx.actor.user_id, now_ms)?;
        if let Some(updated) = warns.iter().find(|inf| inf.id == deactivated_id) {
            self.repo.update_infraction(updated).await?;
        }
        let remaining_active_warns = active_warn_count(&warns, target.user_id);

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.unwarn",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!(
                "Cleared warning {deactivated_id} for user {} (remaining active: {remaining_active_warns})",
                target.user_id
            ),
            details_json: Some(
                serde_json::json!({
                    "infraction_id": deactivated_id.get(),
                    "remaining_active_warns": remaining_active_warns,
                    "reason": normalize_optional_reason(reason, "Manual warning removal"),
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(UnwarnOutcome {
            deactivated_id,
            remaining_active_warns,
        })
    }

    /// Applies a Discord timeout (`1..=28d`) and records an active `Mute` infraction.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, invalid duration,
    /// storage error, or Discord REST error.
    pub async fn mute(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        duration_secs: u64,
        reason: &str,
    ) -> Result<Infraction, AppError> {
        self.authorize_and_validate(ctx, PermissionKey::ModerationMute, target)
            .await?;
        validate_timeout_duration(duration_secs)?;

        let now_ms = self.clock.now_epoch_ms();
        let inf_id = InfractionId::new(next_record_id(now_ms))?;
        let infraction = Infraction::issue(
            inf_id,
            ctx.guild_id,
            target.user_id,
            ctx.actor.user_id,
            InfractionKind::Mute,
            reason,
            Some(duration_secs),
            now_ms,
        )?;

        let discord_reason = non_empty_audit_reason(reason, "Member muted");
        let saved = self
            .persist_then_discord(
                infraction,
                ctx.actor.user_id,
                self.gateway.apply_timeout(
                    ctx.guild_id,
                    target.user_id,
                    duration_secs,
                    discord_reason,
                ),
            )
            .await?;

        self.deactivate_prior_active_kind(
            ctx.guild_id,
            target.user_id,
            saved.id,
            InfractionKind::Mute,
            ctx.actor.user_id,
            now_ms,
        )
        .await?;

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.mute",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!("Muted user {} for {duration_secs}s", target.user_id),
            details_json: Some(
                serde_json::json!({
                    "infraction_id": saved.id.get(),
                    "duration_secs": duration_secs,
                    "expires_at_epoch_ms": saved.expires_at_epoch_ms,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(saved)
    }

    /// Removes a Discord timeout and deactivates active `Mute` infractions.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, Discord REST failure,
    /// or storage failure.
    pub async fn unmute(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        reason: Option<&str>,
    ) -> Result<UnmuteOutcome, AppError> {
        self.authorize_and_validate(ctx, PermissionKey::ModerationMute, target)
            .await?;

        let audit_reason = normalize_optional_reason(reason, "Timeout removed");
        self.gateway
            .remove_timeout(ctx.guild_id, target.user_id, audit_reason)
            .await?;

        let now_ms = self.clock.now_epoch_ms();
        let mut rows = self
            .repo
            .list_infractions(
                ctx.guild_id,
                Some(target.user_id),
                Some(InfractionKind::Mute),
                None,
            )
            .await?;
        let deactivated_ids =
            deactivate_active_mutes(&mut rows, target.user_id, ctx.actor.user_id, now_ms);
        for id in &deactivated_ids {
            if let Some(updated) = rows.iter().find(|inf| inf.id == *id) {
                self.repo.update_infraction(updated).await?;
            }
        }

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.unmute",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!("Unmuted user {}", target.user_id),
            details_json: Some(
                serde_json::json!({
                    "deactivated_count": deactivated_ids.len(),
                    "reason": audit_reason,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(UnmuteOutcome { deactivated_ids })
    }

    /// Kicks a member from the guild and records an instantaneous `Kick` infraction.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, empty reason, Discord REST
    /// failure, or storage failure.
    pub async fn kick(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        reason: &str,
    ) -> Result<Infraction, AppError> {
        self.authorize_and_validate(ctx, PermissionKey::ModerationKick, target)
            .await?;

        let now_ms = self.clock.now_epoch_ms();
        let inf_id = InfractionId::new(next_record_id(now_ms))?;
        let infraction = Infraction::issue(
            inf_id,
            ctx.guild_id,
            target.user_id,
            ctx.actor.user_id,
            InfractionKind::Kick,
            reason,
            None,
            now_ms,
        )?;

        self.gateway
            .kick_member(ctx.guild_id, target.user_id, &infraction.reason)
            .await?;
        self.repo.record_infraction(&infraction).await?;

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.kick",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!("Kicked user {}: {}", target.user_id, infraction.reason),
            details_json: Some(
                serde_json::json!({ "infraction_id": infraction.id.get() }).to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(infraction)
    }

    /// Permanently bans a user and records an active `Ban` infraction.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, validation error,
    /// storage failure, or Discord REST failure.
    pub async fn ban(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        delete_message_seconds: u32,
        reason: &str,
    ) -> Result<Infraction, AppError> {
        self.authorize_and_validate(ctx, PermissionKey::ModerationBan, target)
            .await?;
        validate_ban_delete_seconds(delete_message_seconds)?;

        let now_ms = self.clock.now_epoch_ms();
        let inf_id = InfractionId::new(next_record_id(now_ms))?;
        let infraction = Infraction::issue(
            inf_id,
            ctx.guild_id,
            target.user_id,
            ctx.actor.user_id,
            InfractionKind::Ban,
            reason,
            None,
            now_ms,
        )?;

        let discord_reason = non_empty_audit_reason(reason, "Guild ban");
        let saved = self
            .persist_then_discord(
                infraction,
                ctx.actor.user_id,
                self.gateway.ban_member(
                    ctx.guild_id,
                    target.user_id,
                    delete_message_seconds,
                    discord_reason,
                ),
            )
            .await?;

        self.deactivate_prior_active_bans(
            ctx.guild_id,
            target.user_id,
            saved.id,
            ctx.actor.user_id,
            now_ms,
        )
        .await?;

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.ban",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!("Banned user {}: {}", target.user_id, saved.reason),
            details_json: Some(
                serde_json::json!({
                    "infraction_id": saved.id.get(),
                    "delete_message_seconds": delete_message_seconds,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(saved)
    }

    /// Temporarily bans a user, persisting the `Tempban` row before calling Discord
    /// and rolling back the DB row if Discord REST fails.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, validation error,
    /// storage failure, or Discord REST failure.
    pub async fn tempban(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        duration_secs: u64,
        delete_message_seconds: u32,
        reason: &str,
    ) -> Result<Infraction, AppError> {
        self.authorize_and_validate(ctx, PermissionKey::ModerationBan, target)
            .await?;
        validate_ban_delete_seconds(delete_message_seconds)?;

        let now_ms = self.clock.now_epoch_ms();
        let inf_id = InfractionId::new(next_record_id(now_ms))?;
        let infraction = Infraction::issue(
            inf_id,
            ctx.guild_id,
            target.user_id,
            ctx.actor.user_id,
            InfractionKind::Tempban,
            reason,
            Some(duration_secs),
            now_ms,
        )?;

        let discord_reason = non_empty_audit_reason(reason, "Temporary guild ban");
        let saved = self
            .persist_then_discord(
                infraction,
                ctx.actor.user_id,
                self.gateway.ban_member(
                    ctx.guild_id,
                    target.user_id,
                    delete_message_seconds,
                    discord_reason,
                ),
            )
            .await?;

        self.deactivate_prior_active_bans(
            ctx.guild_id,
            target.user_id,
            saved.id,
            ctx.actor.user_id,
            now_ms,
        )
        .await?;

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.tempban",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!("Tempbanned user {} for {duration_secs}s", target.user_id),
            details_json: Some(
                serde_json::json!({
                    "infraction_id": saved.id.get(),
                    "duration_secs": duration_secs,
                    "expires_at_epoch_ms": saved.expires_at_epoch_ms,
                    "delete_message_seconds": delete_message_seconds,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(saved)
    }

    /// Unbans a user via Discord FIRST, then deactivates active `Ban`/`Tempban` rows.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, blocked target, Discord REST failure,
    /// or storage failure.
    pub async fn unban(
        &self,
        ctx: ModerationContext<'_>,
        target: &ModerationTarget,
        reason: Option<&str>,
    ) -> Result<UnbanOutcome, AppError> {
        self.authorize_and_validate(ctx, PermissionKey::ModerationBan, target)
            .await?;

        let audit_reason = normalize_optional_reason(reason, "Guild ban lifted");
        self.gateway
            .unban_member(ctx.guild_id, target.user_id, audit_reason)
            .await?;

        let now_ms = self.clock.now_epoch_ms();
        let mut rows = self
            .repo
            .list_infractions(ctx.guild_id, Some(target.user_id), None, None)
            .await?;
        let deactivated_ids =
            deactivate_active_bans(&mut rows, target.user_id, ctx.actor.user_id, now_ms);
        for id in &deactivated_ids {
            if let Some(updated) = rows.iter().find(|inf| inf.id == *id) {
                self.repo.update_infraction(updated).await?;
            }
        }

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.unban",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target.user_id),
            channel_id: None,
            summary: format!("Unbanned user {}", target.user_id),
            details_json: Some(
                serde_json::json!({
                    "deactivated_count": deactivated_ids.len(),
                    "reason": audit_reason,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(UnbanOutcome { deactivated_ids })
    }

    /// Locks `@everyone` `SEND_MESSAGES` in `channel_id` and records an audit event.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, missing channel port, or Discord REST error.
    pub async fn lock_channel(
        &self,
        guild_id: GuildId,
        actor: &ActorAuthority,
        channel_id: ChannelId,
        reason: &str,
    ) -> Result<(), AppError> {
        self.set_channel_lock_state(guild_id, actor, channel_id, true, reason)
            .await
    }

    /// Unlocks `@everyone` `SEND_MESSAGES` in `channel_id` and records an audit event.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial, missing channel port, or Discord REST error.
    pub async fn unlock_channel(
        &self,
        guild_id: GuildId,
        actor: &ActorAuthority,
        channel_id: ChannelId,
        reason: &str,
    ) -> Result<(), AppError> {
        self.set_channel_lock_state(guild_id, actor, channel_id, false, reason)
            .await
    }

    /// Lists moderation infractions for `guild_id` after verifying moderator RBAC.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on RBAC denial or storage error.
    pub async fn list_logs(
        &self,
        guild_id: GuildId,
        actor: &ActorAuthority,
        target_user_id: Option<UserId>,
        kind: Option<InfractionKind>,
        after_epoch_ms: Option<i64>,
    ) -> Result<Vec<Infraction>, AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_any_moderation_key(actor, &cfg)?;
        self.repo
            .list_infractions(guild_id, target_user_id, kind, after_epoch_ms)
            .await
    }

    /// Reaps expired `Tempban` and `Mute` sanctions due at `now_ms`.
    ///
    /// For expired `Tempban` rows, Discord `unban_member` is invoked FIRST and the DB
    /// row is deactivated ONLY on success. For expired `Mute` rows, the DB row is
    /// deactivated cleanly. Records an [`AuditLogEntry`] for each completed expiry.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] only if listing expired infractions fails.
    pub async fn reap_expired_sanctions(
        &self,
        now_ms: i64,
        limit: u32,
    ) -> Result<ReapReport, AppError> {
        if limit == 0 {
            return Ok(ReapReport::default());
        }

        let expired = self.repo.list_expired_active(now_ms, limit).await?;
        let mut report = ReapReport::default();

        for mut inf in expired {
            if !inf.is_expired_at(now_ms) {
                continue;
            }
            report.scanned = report.scanned.saturating_add(1);

            match inf.kind {
                InfractionKind::Tempban => {
                    if let Err(err) = self
                        .gateway
                        .unban_member(inf.guild_id, inf.target_user_id, "Temporary ban expired")
                        .await
                    {
                        tracing::warn!(
                            error = %err,
                            guild_id = %inf.guild_id,
                            infraction_id = %inf.id,
                            target_user_id = %inf.target_user_id,
                            "failed to unban expired tempban; keeping infraction active for retry"
                        );
                        report.failed = report.failed.saturating_add(1);
                        continue;
                    }

                    inf.deactivate(None, now_ms);
                    if let Err(err) = self.repo.update_infraction(&inf).await {
                        tracing::warn!(
                            error = %err,
                            guild_id = %inf.guild_id,
                            infraction_id = %inf.id,
                            "failed to deactivate expired tempban after Discord unban"
                        );
                        report.failed = report.failed.saturating_add(1);
                        continue;
                    }

                    report.unbanned_tempbans = report.unbanned_tempbans.saturating_add(1);
                    self.record_audit(AuditEventParams {
                        guild_id: inf.guild_id,
                        kind: "mod.tempban_expired",
                        actor_id: None,
                        target_user_id: Some(inf.target_user_id),
                        channel_id: None,
                        summary: format!(
                            "Expired tempban {} lifted for user {}",
                            inf.id, inf.target_user_id
                        ),
                        details_json: Some(
                            serde_json::json!({
                                "infraction_id": inf.id.get(),
                                "expires_at_epoch_ms": inf.expires_at_epoch_ms,
                            })
                            .to_string(),
                        ),
                        now_ms,
                    })
                    .await;
                }
                InfractionKind::Mute => {
                    inf.deactivate(None, now_ms);
                    if let Err(err) = self.repo.update_infraction(&inf).await {
                        tracing::warn!(
                            error = %err,
                            guild_id = %inf.guild_id,
                            infraction_id = %inf.id,
                            "failed to deactivate expired mute infraction"
                        );
                        report.failed = report.failed.saturating_add(1);
                        continue;
                    }

                    report.expired_mutes = report.expired_mutes.saturating_add(1);
                    self.record_audit(AuditEventParams {
                        guild_id: inf.guild_id,
                        kind: "mod.mute_expired",
                        actor_id: None,
                        target_user_id: Some(inf.target_user_id),
                        channel_id: None,
                        summary: format!(
                            "Expired mute {} deactivated for user {}",
                            inf.id, inf.target_user_id
                        ),
                        details_json: Some(
                            serde_json::json!({
                                "infraction_id": inf.id.get(),
                                "expires_at_epoch_ms": inf.expires_at_epoch_ms,
                            })
                            .to_string(),
                        ),
                        now_ms,
                    })
                    .await;
                }
                InfractionKind::Warn | InfractionKind::Kick | InfractionKind::Ban => {}
            }
        }

        Ok(report)
    }

    async fn authorize_and_validate(
        &self,
        ctx: ModerationContext<'_>,
        key: PermissionKey,
        target: &ModerationTarget,
    ) -> Result<GuildConfig, AppError> {
        let cfg = self.guild_configs.get_or_default(ctx.guild_id).await?;
        authorize_permission(ctx.actor, key, cfg.moderator_role_id, &cfg.permission_roles)?;
        validate_moderation_target(
            ctx.actor,
            ctx.bot_user_id,
            ctx.bot_highest_role_position,
            target,
        )?;
        Ok(cfg)
    }

    async fn set_channel_lock_state(
        &self,
        guild_id: GuildId,
        actor: &ActorAuthority,
        channel_id: ChannelId,
        locked: bool,
        reason: &str,
    ) -> Result<(), AppError> {
        let cfg = self.guild_configs.get_or_default(guild_id).await?;
        authorize_permission(
            actor,
            PermissionKey::ModerationMute,
            cfg.moderator_role_id,
            &cfg.permission_roles,
        )?;

        let channel_admin = self
            .channel_admin
            .as_ref()
            .ok_or_else(|| AppError::Discord("channel admin port is not configured".to_owned()))?;
        let fallback_reason = if locked {
            "Channel locked by moderator"
        } else {
            "Channel unlocked by moderator"
        };
        let normalized_reason = non_empty_audit_reason(reason, fallback_reason);
        channel_admin
            .set_channel_locked(guild_id, channel_id, locked, normalized_reason)
            .await?;

        let now_ms = self.clock.now_epoch_ms();
        let kind = if locked { "mod.lock" } else { "mod.unlock" };
        let summary = if locked {
            format!("Locked channel {channel_id}: {normalized_reason}")
        } else {
            format!("Unlocked channel {channel_id}: {normalized_reason}")
        };
        self.record_audit(AuditEventParams {
            guild_id,
            kind,
            actor_id: Some(actor.user_id),
            target_user_id: None,
            channel_id: Some(channel_id),
            summary,
            details_json: Some(serde_json::json!({ "locked": locked }).to_string()),
            now_ms,
        })
        .await;

        Ok(())
    }

    async fn execute_warn_escalation(
        &self,
        ctx: ModerationContext<'_>,
        target_user_id: UserId,
        active_warns: u32,
        escalation: WarnEscalation,
    ) -> Result<Infraction, AppError> {
        let now_ms = self.clock.now_epoch_ms();
        let esc_id = InfractionId::new(next_record_id(now_ms))?;
        let esc_reason = format!("Automatic escalation at {active_warns} active warnings");
        let esc_infraction = self
            .apply_escalation_action(ctx, target_user_id, esc_id, &esc_reason, escalation, now_ms)
            .await?;

        self.record_audit(AuditEventParams {
            guild_id: ctx.guild_id,
            kind: "mod.warn_escalation",
            actor_id: Some(ctx.actor.user_id),
            target_user_id: Some(target_user_id),
            channel_id: None,
            summary: format!(
                "Auto-escalated user {target_user_id} at {active_warns} warns -> {:?}",
                esc_infraction.kind
            ),
            details_json: Some(
                serde_json::json!({
                    "infraction_id": esc_infraction.id.get(),
                    "active_warns": active_warns,
                })
                .to_string(),
            ),
            now_ms,
        })
        .await;

        Ok(esc_infraction)
    }

    async fn apply_escalation_action(
        &self,
        ctx: ModerationContext<'_>,
        target_user_id: UserId,
        esc_id: InfractionId,
        esc_reason: &str,
        escalation: WarnEscalation,
        now_ms: i64,
    ) -> Result<Infraction, AppError> {
        match escalation {
            WarnEscalation::Mute { duration_secs } => {
                let capped_secs = duration_secs.clamp(1, MAX_TIMEOUT_SECS);
                let inf = Infraction::issue(
                    esc_id,
                    ctx.guild_id,
                    target_user_id,
                    ctx.bot_user_id,
                    InfractionKind::Mute,
                    esc_reason,
                    Some(capped_secs),
                    now_ms,
                )?;
                let saved = self
                    .persist_then_discord(
                        inf,
                        ctx.bot_user_id,
                        self.gateway.apply_timeout(
                            ctx.guild_id,
                            target_user_id,
                            capped_secs,
                            esc_reason,
                        ),
                    )
                    .await?;
                self.deactivate_prior_active_kind(
                    ctx.guild_id,
                    target_user_id,
                    saved.id,
                    InfractionKind::Mute,
                    ctx.bot_user_id,
                    now_ms,
                )
                .await?;
                Ok(saved)
            }
            WarnEscalation::Kick => {
                let inf = Infraction::issue(
                    esc_id,
                    ctx.guild_id,
                    target_user_id,
                    ctx.bot_user_id,
                    InfractionKind::Kick,
                    esc_reason,
                    None,
                    now_ms,
                )?;
                self.gateway
                    .kick_member(ctx.guild_id, target_user_id, &inf.reason)
                    .await?;
                self.repo.record_infraction(&inf).await?;
                Ok(inf)
            }
            WarnEscalation::Ban => {
                let inf = Infraction::issue(
                    esc_id,
                    ctx.guild_id,
                    target_user_id,
                    ctx.bot_user_id,
                    InfractionKind::Ban,
                    esc_reason,
                    None,
                    now_ms,
                )?;
                let saved = self
                    .persist_then_discord(
                        inf,
                        ctx.bot_user_id,
                        self.gateway
                            .ban_member(ctx.guild_id, target_user_id, 0, esc_reason),
                    )
                    .await?;
                self.deactivate_prior_active_bans(
                    ctx.guild_id,
                    target_user_id,
                    saved.id,
                    ctx.bot_user_id,
                    now_ms,
                )
                .await?;
                Ok(saved)
            }
        }
    }

    async fn persist_then_discord<F>(
        &self,
        mut infraction: Infraction,
        rollback_actor: UserId,
        discord_op: F,
    ) -> Result<Infraction, AppError>
    where
        F: Future<Output = Result<(), AppError>>,
    {
        self.repo.record_infraction(&infraction).await?;
        if let Err(err) = discord_op.await {
            infraction.deactivate(Some(rollback_actor), self.clock.now_epoch_ms());
            if let Err(rb_err) = self.repo.update_infraction(&infraction).await {
                tracing::warn!(
                    error = %rb_err,
                    guild_id = %infraction.guild_id,
                    infraction_id = %infraction.id,
                    "failed rolling back infraction after Discord REST error"
                );
            }
            return Err(err);
        }
        Ok(infraction)
    }

    async fn deactivate_prior_active_kind(
        &self,
        guild_id: GuildId,
        target_user_id: UserId,
        keep_id: InfractionId,
        kind: InfractionKind,
        actor_id: UserId,
        now_ms: i64,
    ) -> Result<(), AppError> {
        self.deactivate_prior_with(guild_id, target_user_id, Some(kind), keep_id, |prior| {
            deactivate_active_mutes(prior, target_user_id, actor_id, now_ms)
        })
        .await
    }

    async fn deactivate_prior_active_bans(
        &self,
        guild_id: GuildId,
        target_user_id: UserId,
        keep_id: InfractionId,
        actor_id: UserId,
        now_ms: i64,
    ) -> Result<(), AppError> {
        self.deactivate_prior_with(guild_id, target_user_id, None, keep_id, |prior| {
            deactivate_active_bans(prior, target_user_id, actor_id, now_ms)
        })
        .await
    }

    async fn deactivate_prior_with<F>(
        &self,
        guild_id: GuildId,
        target_user_id: UserId,
        kind: Option<InfractionKind>,
        keep_id: InfractionId,
        select_deactivated: F,
    ) -> Result<(), AppError>
    where
        F: FnOnce(&mut [Infraction]) -> Vec<InfractionId>,
    {
        let mut prior: Vec<Infraction> = self
            .repo
            .list_infractions(guild_id, Some(target_user_id), kind, None)
            .await?
            .into_iter()
            .filter(|inf| inf.id != keep_id)
            .collect();
        let deactivated = select_deactivated(&mut prior);
        for id in deactivated {
            if let Some(updated) = prior.iter().find(|inf| inf.id == id) {
                self.repo.update_infraction(updated).await?;
            }
        }
        Ok(())
    }

    async fn record_audit(&self, params: AuditEventParams<'_>) {
        let Some(audit_repo) = &self.audit_repo else {
            return;
        };
        let entry = AuditLogEntry {
            id: next_record_id(params.now_ms),
            guild_id: params.guild_id,
            kind: params.kind.to_owned(),
            actor_id: params.actor_id,
            target_user_id: params.target_user_id,
            channel_id: params.channel_id,
            summary: params.summary,
            details_json: params.details_json,
            created_at_epoch_ms: params.now_ms,
        };
        if let Err(err) = audit_repo.record_audit_log(&entry).await {
            tracing::warn!(
                error = %err,
                guild_id = %entry.guild_id,
                kind = %entry.kind,
                "failed to persist moderation audit log entry"
            );
        }
    }
}

fn authorize_any_moderation_key(
    actor: &ActorAuthority,
    cfg: &GuildConfig,
) -> Result<(), DomainError> {
    let keys = [
        PermissionKey::ModerationWarn,
        PermissionKey::ModerationMute,
        PermissionKey::ModerationKick,
        PermissionKey::ModerationBan,
    ];
    for key in keys {
        if authorize_permission(actor, key, cfg.moderator_role_id, &cfg.permission_roles).is_ok() {
            return Ok(());
        }
    }
    Err(DomainError::PermissionDenied(
        PermissionKey::ModerationWarn.as_str(),
    ))
}

fn validate_timeout_duration(duration_secs: u64) -> Result<(), AppError> {
    if duration_secs == 0 || duration_secs > MAX_TIMEOUT_SECS {
        return Err(AppError::Domain(DomainError::Validation(format!(
            "timeout duration must be between 1 and {MAX_TIMEOUT_SECS} seconds"
        ))));
    }
    Ok(())
}

fn validate_ban_delete_seconds(delete_message_seconds: u32) -> Result<(), AppError> {
    if delete_message_seconds > MAX_BAN_DELETE_SECONDS {
        return Err(AppError::Domain(DomainError::Validation(format!(
            "delete_message_seconds must be <= {MAX_BAN_DELETE_SECONDS}"
        ))));
    }
    Ok(())
}

fn non_empty_audit_reason<'a>(reason: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = reason.trim();
    if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    }
}

fn normalize_optional_reason<'a>(reason: Option<&'a str>, fallback: &'a str) -> &'a str {
    reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::sync::atomic::AtomicI64;
    use std::sync::{Arc, Mutex};

    use nebulosa_domain::{
        ChannelId, GuildConfig, GuildId, Infraction, InfractionId, InfractionKind, MessageId,
        PermissionKey, RoleId, UserId, WarnThresholds,
    };

    use super::*;
    use crate::{
        ArchivedMessage, BoxFuture, CreateTicketChannelParams, GuildConfigRepo, NebulosaCaches,
    };

    #[derive(Default)]
    struct MemGuildRepo {
        rows: Mutex<HashMap<GuildId, GuildConfig>>,
    }

    impl GuildConfigRepo for MemGuildRepo {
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
    struct SpyModerationRepo {
        rows: Mutex<Vec<Infraction>>,
        fail_next_record: Mutex<bool>,
        timeline: Arc<Mutex<Vec<String>>>,
    }

    impl SpyModerationRepo {
        fn with_timeline(timeline: Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                rows: Mutex::new(Vec::new()),
                fail_next_record: Mutex::new(false),
                timeline,
            }
        }

        fn all(&self) -> Result<Vec<Infraction>, AppError> {
            let guard = self
                .rows
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            Ok(guard.clone())
        }

        fn set_fail_next_record(&self, fail: bool) -> Result<(), AppError> {
            let mut guard = self
                .fail_next_record
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            *guard = fail;
            Ok(())
        }

        fn push_timeline(&self, event: String) -> Result<(), AppError> {
            let mut guard = self
                .timeline
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            guard.push(event);
            Ok(())
        }
    }

    impl ModerationRepo for SpyModerationRepo {
        fn record_infraction<'a>(
            &'a self,
            infraction: &'a Infraction,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.push_timeline(format!("db:record:{:?}:{}", infraction.kind, infraction.id))?;
                {
                    let mut fail = self
                        .fail_next_record
                        .lock()
                        .map_err(|e| AppError::Storage(e.to_string()))?;
                    if *fail {
                        *fail = false;
                        return Err(AppError::Storage("simulated db write error".to_owned()));
                    }
                }
                let mut guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                guard.push(infraction.clone());
                Ok(())
            })
        }

        fn get_infraction(
            &self,
            guild_id: GuildId,
            infraction_id: InfractionId,
        ) -> BoxFuture<'_, Result<Option<Infraction>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                Ok(guard
                    .iter()
                    .find(|i| i.guild_id == guild_id && i.id == infraction_id)
                    .cloned())
            })
        }

        fn list_infractions(
            &self,
            guild_id: GuildId,
            target_user_id: Option<UserId>,
            kind: Option<InfractionKind>,
            after_epoch_ms: Option<i64>,
        ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let mut out: Vec<Infraction> = guard
                    .iter()
                    .filter(|i| {
                        i.guild_id == guild_id
                            && target_user_id.is_none_or(|u| i.target_user_id == u)
                            && kind.is_none_or(|k| i.kind == k)
                            && after_epoch_ms.is_none_or(|after| i.created_at_epoch_ms > after)
                    })
                    .cloned()
                    .collect();
                out.sort_by(|a, b| {
                    b.created_at_epoch_ms
                        .cmp(&a.created_at_epoch_ms)
                        .then_with(|| b.id.cmp(&a.id))
                });
                Ok(out)
            })
        }

        fn update_infraction<'a>(
            &'a self,
            infraction: &'a Infraction,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.push_timeline(format!(
                    "db:update:{:?}:{}:active={}",
                    infraction.kind, infraction.id, infraction.active
                ))?;
                let mut guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let slot = guard
                    .iter_mut()
                    .find(|i| i.guild_id == infraction.guild_id && i.id == infraction.id)
                    .ok_or_else(|| AppError::Storage("infraction not found".to_owned()))?;
                *slot = infraction.clone();
                Ok(())
            })
        }

        fn list_expired_active(
            &self,
            now_ms: i64,
            limit: u32,
        ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>> {
            Box::pin(async move {
                let guard = self
                    .rows
                    .lock()
                    .map_err(|e| AppError::Storage(e.to_string()))?;
                let mut out: Vec<Infraction> = guard
                    .iter()
                    .filter(|i| i.is_expired_at(now_ms))
                    .cloned()
                    .collect();
                out.sort_by_key(|i| (i.expires_at_epoch_ms, i.guild_id, i.id));
                out.truncate(limit as usize);
                Ok(out)
            })
        }
    }

    #[derive(Default)]
    struct SpyAuditRepo {
        entries: Mutex<Vec<AuditLogEntry>>,
    }

    impl SpyAuditRepo {
        fn entries(&self) -> Result<Vec<AuditLogEntry>, AppError> {
            let guard = self
                .entries
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?;
            Ok(guard.clone())
        }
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
                out.sort_by(|a, b| {
                    b.created_at_epoch_ms
                        .cmp(&a.created_at_epoch_ms)
                        .then_with(|| b.id.cmp(&a.id))
                });
                out.truncate(limit as usize);
                Ok(out)
            })
        }
    }

    #[derive(Default)]
    struct SpyGateway {
        calls: Mutex<Vec<String>>,
        timeline: Arc<Mutex<Vec<String>>>,
        fail_ban_users: Mutex<HashSet<UserId>>,
        fail_unban_users: Mutex<HashSet<UserId>>,
        locked_channels: Mutex<Vec<(ChannelId, bool, String)>>,
    }

    impl SpyGateway {
        fn with_timeline(timeline: Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                timeline,
                fail_ban_users: Mutex::new(HashSet::new()),
                fail_unban_users: Mutex::new(HashSet::new()),
                locked_channels: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Result<Vec<String>, AppError> {
            let guard = self
                .calls
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            Ok(guard.clone())
        }

        fn set_fail_ban(&self, user_id: UserId, fail: bool) -> Result<(), AppError> {
            let mut guard = self
                .fail_ban_users
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            if fail {
                guard.insert(user_id);
            } else {
                guard.remove(&user_id);
            }
            Ok(())
        }

        fn set_fail_unban(&self, user_id: UserId, fail: bool) -> Result<(), AppError> {
            let mut guard = self
                .fail_unban_users
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            if fail {
                guard.insert(user_id);
            } else {
                guard.remove(&user_id);
            }
            Ok(())
        }

        fn record_call(&self, call: String) -> Result<(), AppError> {
            self.timeline
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?
                .push(format!("discord:{call}"));
            let mut guard = self
                .calls
                .lock()
                .map_err(|e| AppError::Discord(e.to_string()))?;
            guard.push(call);
            Ok(())
        }
    }

    impl DiscordGatewayPort for SpyGateway {
        fn send_channel_message<'a>(
            &'a self,
            _guild_id: GuildId,
            _channel_id: ChannelId,
            _text: &'a str,
        ) -> BoxFuture<'a, Result<MessageId, AppError>> {
            Box::pin(async { Ok(MessageId::new(1)?) })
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
            guild_id: GuildId,
            user_id: UserId,
            duration_secs: u64,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.record_call(format!("timeout:{guild_id}:{user_id}:{duration_secs}"))?;
                Ok(())
            })
        }

        fn remove_timeout<'a>(
            &'a self,
            guild_id: GuildId,
            user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.record_call(format!("unmute:{guild_id}:{user_id}"))?;
                Ok(())
            })
        }

        fn kick_member<'a>(
            &'a self,
            guild_id: GuildId,
            user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.record_call(format!("kick:{guild_id}:{user_id}"))?;
                Ok(())
            })
        }

        fn ban_member<'a>(
            &'a self,
            guild_id: GuildId,
            user_id: UserId,
            delete_message_seconds: u32,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.record_call(format!("ban:{guild_id}:{user_id}:{delete_message_seconds}"))?;
                let should_fail = self
                    .fail_ban_users
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?
                    .contains(&user_id);
                if should_fail {
                    return Err(AppError::Discord("ban REST failure".to_owned()));
                }
                Ok(())
            })
        }

        fn unban_member<'a>(
            &'a self,
            guild_id: GuildId,
            user_id: UserId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                self.record_call(format!("unban:{guild_id}:{user_id}"))?;
                let should_fail = self
                    .fail_unban_users
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?
                    .contains(&user_id);
                if should_fail {
                    return Err(AppError::Discord("unban REST failure".to_owned()));
                }
                Ok(())
            })
        }

        fn sync_member_roles<'a>(
            &'a self,
            _guild_id: GuildId,
            _user_id: UserId,
            _add_roles: &'a [RoleId],
            _remove_roles: &'a [RoleId],
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl TicketChannelPort for SpyGateway {
        fn set_channel_locked<'a>(
            &'a self,
            _guild_id: GuildId,
            channel_id: ChannelId,
            locked: bool,
            reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async move {
                let mut guard = self
                    .locked_channels
                    .lock()
                    .map_err(|e| AppError::Discord(e.to_string()))?;
                guard.push((channel_id, locked, reason.to_owned()));
                Ok(())
            })
        }

        fn create_ticket_channel<'a>(
            &'a self,
            _params: CreateTicketChannelParams<'a>,
        ) -> BoxFuture<'a, Result<ChannelId, AppError>> {
            Box::pin(async { Err(AppError::Discord("unused".to_owned())) })
        }

        fn delete_channel<'a>(
            &'a self,
            _channel_id: ChannelId,
            _reason: &'a str,
        ) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn channel_exists(&self, _channel_id: ChannelId) -> BoxFuture<'_, Result<bool, AppError>> {
            Box::pin(async { Ok(true) })
        }

        fn fetch_recent_messages(
            &self,
            _channel_id: ChannelId,
            _limit: u16,
        ) -> BoxFuture<'_, Result<Vec<ArchivedMessage>, AppError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    struct TestClock {
        now: AtomicI64,
    }

    impl TestClock {
        fn new(now_ms: i64) -> Self {
            Self {
                now: AtomicI64::new(now_ms),
            }
        }

        fn set(&self, now_ms: i64) {
            self.now.store(now_ms, Ordering::SeqCst);
        }
    }

    impl ClockPort for TestClock {
        fn now_epoch_ms(&self) -> i64 {
            self.now.load(Ordering::SeqCst)
        }
    }

    struct Harness {
        service: ModerationService,
        guild_repo: Arc<MemGuildRepo>,
        mod_repo: Arc<SpyModerationRepo>,
        gateway: Arc<SpyGateway>,
        audit_repo: Arc<SpyAuditRepo>,
        clock: Arc<TestClock>,
        timeline: Arc<Mutex<Vec<String>>>,
    }

    impl Harness {
        fn clear_timeline(&self) -> Result<(), AppError> {
            self.timeline
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?
                .clear();
            Ok(())
        }

        fn timeline(&self) -> Result<Vec<String>, AppError> {
            Ok(self
                .timeline
                .lock()
                .map_err(|e| AppError::Storage(e.to_string()))?
                .clone())
        }
    }

    fn build_harness(now_ms: i64) -> Harness {
        let timeline = Arc::new(Mutex::new(Vec::new()));
        let guild_repo = Arc::new(MemGuildRepo::default());
        let mod_repo = Arc::new(SpyModerationRepo::with_timeline(Arc::clone(&timeline)));
        let gateway = Arc::new(SpyGateway::with_timeline(Arc::clone(&timeline)));
        let audit_repo = Arc::new(SpyAuditRepo::default());
        let clock = Arc::new(TestClock::new(now_ms));
        let caches = NebulosaCaches::new(16, 16);
        let guild_configs = Arc::new(GuildConfigService::new(guild_repo.clone(), caches));
        let service = ModerationService::new(
            guild_configs,
            mod_repo.clone(),
            gateway.clone(),
            clock.clone(),
        )
        .with_channel_admin(gateway.clone())
        .with_audit_repo(audit_repo.clone());
        Harness {
            service,
            guild_repo,
            mod_repo,
            gateway,
            audit_repo,
            clock,
            timeline,
        }
    }

    fn make_actor(
        uid: u64,
        is_owner: bool,
        is_admin: bool,
        pos: i64,
        roles: Vec<RoleId>,
    ) -> Result<ActorAuthority, DomainError> {
        Ok(ActorAuthority {
            user_id: UserId::new(uid)?,
            is_guild_owner: is_owner,
            is_administrator: is_admin,
            has_manage_guild: is_admin,
            highest_role_position: pos,
            role_ids: roles,
        })
    }

    fn make_target(
        uid: u64,
        is_bot: bool,
        is_owner: bool,
        pos: i64,
    ) -> Result<ModerationTarget, DomainError> {
        Ok(ModerationTarget {
            user_id: UserId::new(uid)?,
            is_bot,
            is_guild_owner: is_owner,
            highest_role_position: pos,
        })
    }

    #[tokio::test]
    async fn moderation_rbac_and_target_guards_cannot_be_bypassed()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = build_harness(10_000);
        let gid = GuildId::new(100)?;
        let mod_role = RoleId::new(10)?;
        let warn_role = RoleId::new(11)?;
        let bot_id = UserId::new(999)?;

        let mut cfg = GuildConfig::new(gid);
        cfg.moderator_role_id = Some(mod_role);
        cfg.permission_roles = BTreeMap::from([(PermissionKey::ModerationWarn, vec![warn_role])]);
        h.guild_repo.upsert_guild_config(&cfg).await?;

        let plain = make_actor(1, false, false, 5, vec![])?;
        let mod_actor = make_actor(2, false, false, 30, vec![mod_role])?;
        let owner_actor = make_actor(3, true, true, 5, vec![])?;
        let target_ok = make_target(50, false, false, 10)?;

        assert!(matches!(
            h.service
                .kick(
                    ModerationContext {
                        guild_id: gid,
                        actor: &plain,
                        bot_user_id: bot_id,
                        bot_highest_role_position: 80,
                    },
                    &target_ok,
                    "spam",
                )
                .await,
            Err(AppError::Domain(DomainError::PermissionDenied(
                "moderation.kick"
            )))
        ));
        assert!(matches!(
            h.service
                .lock_channel(gid, &plain, ChannelId::new(20)?, "raid")
                .await,
            Err(AppError::Domain(DomainError::PermissionDenied(
                "moderation.mute"
            )))
        ));
        assert!(matches!(
            h.service.list_logs(gid, &plain, None, None, None).await,
            Err(AppError::Domain(DomainError::PermissionDenied(_)))
        ));

        assert!(matches!(
            h.service
                .warn(
                    ModerationContext {
                        guild_id: gid,
                        actor: &mod_actor,
                        bot_user_id: bot_id,
                        bot_highest_role_position: 80,
                    },
                    &target_ok,
                    "spam",
                )
                .await,
            Err(AppError::Domain(DomainError::PermissionDenied(
                "moderation.warn"
            )))
        ));

        let ctx_owner = ModerationContext {
            guild_id: gid,
            actor: &owner_actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };
        let self_target = make_target(3, false, true, 5)?;
        let bot_self = make_target(999, true, false, 80)?;
        let other_bot = make_target(888, true, false, 1)?;
        let equal_bot = make_target(51, false, false, 80)?;
        let higher_than_mod = make_target(52, false, false, 30)?;

        for blocked in [self_target, bot_self, other_bot, equal_bot] {
            let err = h
                .service
                .ban(ctx_owner, &blocked, 0, "blocked")
                .await
                .err()
                .ok_or("expected validation rejection")?;
            assert!(
                matches!(err, AppError::Domain(DomainError::Validation(ref msg)) if is_target_validation_message(msg))
            );
        }

        let ctx_mod = ModerationContext {
            guild_id: gid,
            actor: &mod_actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };
        assert!(matches!(
            h.service.kick(ctx_mod, &higher_than_mod, "blocked").await,
            Err(AppError::Domain(DomainError::Validation(_)))
        ));
        h.service
            .kick(ctx_owner, &higher_than_mod, "override")
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn warn_auto_escalates_through_mute_kick_and_ban_with_thresholds()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = build_harness(1_000);
        let gid = GuildId::new(100)?;
        let mod_role = RoleId::new(10)?;
        let bot_id = UserId::new(999)?;

        let mut cfg = GuildConfig::new(gid);
        cfg.moderator_role_id = Some(mod_role);
        cfg.warn_thresholds = WarnThresholds {
            mute_at: Some(2),
            mute_duration_secs: 600,
            kick_at: Some(3),
            ban_at: Some(4),
        };
        h.guild_repo.upsert_guild_config(&cfg).await?;

        let actor = make_actor(2, false, false, 50, vec![mod_role])?;
        let target = make_target(50, false, false, 10)?;
        let ctx = ModerationContext {
            guild_id: gid,
            actor: &actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };

        let w1 = h.service.warn(ctx, &target, "first warn").await?;
        assert_eq!(w1.active_warns, 1);
        assert!(w1.escalated.is_none());

        let w2 = h.service.warn(ctx, &target, "second warn").await?;
        assert_eq!(w2.active_warns, 2);
        let esc2 = w2.escalated.ok_or("expected mute escalation")?;
        assert_eq!(esc2.escalation, WarnEscalation::Mute { duration_secs: 600 });
        assert_eq!(esc2.infraction.kind, InfractionKind::Mute);
        assert!(esc2.infraction.active);

        let unwarn = h.service.unwarn(ctx, &target, Some("forgiven")).await?;
        assert_eq!(unwarn.deactivated_id, w2.infraction.id);
        assert_eq!(unwarn.remaining_active_warns, 1);

        let w2_again = h.service.warn(ctx, &target, "repeat warn 2").await?;
        assert_eq!(w2_again.active_warns, 2);
        assert!(matches!(
            w2_again.escalated.as_ref().map(|e| e.escalation),
            Some(WarnEscalation::Mute { duration_secs: 600 })
        ));
        let active_mutes: Vec<_> = h
            .mod_repo
            .all()?
            .into_iter()
            .filter(|i| i.kind == InfractionKind::Mute && i.active)
            .collect();
        assert_eq!(active_mutes.len(), 1);

        let w3 = h.service.warn(ctx, &target, "third warn").await?;
        assert_eq!(w3.active_warns, 3);
        let esc3 = w3.escalated.ok_or("expected kick escalation")?;
        assert_eq!(esc3.escalation, WarnEscalation::Kick);
        assert!(!esc3.infraction.active);

        let w4 = h.service.warn(ctx, &target, "fourth warn").await?;
        assert_eq!(w4.active_warns, 4);
        let esc4 = w4.escalated.ok_or("expected ban escalation")?;
        assert_eq!(esc4.escalation, WarnEscalation::Ban);
        assert!(esc4.infraction.active);
        assert!(!h.audit_repo.entries()?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn tempban_persists_before_discord_and_rolls_back_on_rest_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = build_harness(5_000);
        let gid = GuildId::new(100)?;
        let actor = make_actor(1, true, true, 50, vec![])?;
        let bot_id = UserId::new(999)?;
        let target = make_target(77, false, false, -1)?;
        let ctx = ModerationContext {
            guild_id: gid,
            actor: &actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };

        h.mod_repo.set_fail_next_record(true)?;
        assert!(
            h.service
                .tempban(ctx, &target, 3600, 0, "raid")
                .await
                .is_err()
        );
        assert!(h.gateway.calls()?.is_empty());

        h.clear_timeline()?;
        h.gateway.set_fail_ban(target.user_id, true)?;
        assert!(
            h.service
                .tempban(ctx, &target, 3600, 0, "raid")
                .await
                .is_err()
        );
        let tl = h.timeline()?;
        assert!(tl[0].starts_with("db:record:Tempban:"));
        assert!(tl[1].starts_with("discord:ban:"));
        assert!(tl[2].starts_with("db:update:Tempban:") && tl[2].ends_with("active=false"));
        let rows = h.mod_repo.all()?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, InfractionKind::Tempban);
        assert!(!rows[0].active);
        assert!(
            h.mod_repo
                .list_expired_active(i64::MAX, 10)
                .await?
                .is_empty()
        );

        h.clear_timeline()?;
        h.gateway.set_fail_ban(target.user_id, false)?;
        let inf = h
            .service
            .tempban(ctx, &target, 3600, 86_400, "raid")
            .await?;
        let tl_ok = h.timeline()?;
        assert!(tl_ok[0].starts_with("db:record:Tempban:"));
        assert!(tl_ok[1].starts_with("discord:ban:"));
        assert!(inf.active);
        assert_eq!(inf.expires_at_epoch_ms, Some(5_000 + 3_600_000));
        Ok(())
    }

    #[tokio::test]
    async fn unban_calls_discord_first_and_only_deactivates_db_on_success()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = build_harness(10_000);
        let gid = GuildId::new(100)?;
        let actor = make_actor(1, true, true, 50, vec![])?;
        let bot_id = UserId::new(999)?;
        let target = make_target(77, false, false, -1)?;
        let ctx = ModerationContext {
            guild_id: gid,
            actor: &actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };

        let ban_inf = h.service.tempban(ctx, &target, 7_200, 0, "raid").await?;
        assert!(ban_inf.active);

        h.gateway.set_fail_unban(target.user_id, true)?;
        assert!(
            h.service
                .unban(ctx, &target, Some("appeal accepted"))
                .await
                .is_err()
        );
        let still_active = h
            .mod_repo
            .get_infraction(gid, ban_inf.id)
            .await?
            .ok_or("missing ban row")?;
        assert!(still_active.active);

        h.clear_timeline()?;
        h.gateway.set_fail_unban(target.user_id, false)?;
        let outcome = h
            .service
            .unban(ctx, &target, Some("appeal accepted"))
            .await?;
        assert_eq!(outcome.deactivated_ids, vec![ban_inf.id]);
        let tl = h.timeline()?;
        assert!(tl[0].starts_with("discord:unban:"));
        assert!(tl[1].starts_with("db:update:Tempban:") && tl[1].ends_with("active=false"));
        let updated = h
            .mod_repo
            .get_infraction(gid, ban_inf.id)
            .await?
            .ok_or("missing updated ban row")?;
        assert!(!updated.active);
        assert_eq!(updated.revoked_by, Some(actor.user_id));
        Ok(())
    }

    #[tokio::test]
    async fn reaper_unbans_expired_tempbans_first_and_deactivates_expired_mutes()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = build_harness(1_000);
        let g1 = GuildId::new(100)?;
        let g2 = GuildId::new(200)?;
        let actor = make_actor(1, true, true, 50, vec![])?;
        let bot_id = UserId::new(999)?;

        let u_expired_tb = make_target(10, false, false, -1)?;
        let u_failing_tb = make_target(11, false, false, -1)?;
        let u_future_tb = make_target(12, false, false, -1)?;
        let u_expired_mute = make_target(13, false, false, 5)?;

        let ctx1 = ModerationContext {
            guild_id: g1,
            actor: &actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };
        let ctx2 = ModerationContext {
            guild_id: g2,
            actor: &actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };

        let tb_ok = h
            .service
            .tempban(ctx1, &u_expired_tb, 10, 0, "short")
            .await?;
        let tb_fail = h
            .service
            .tempban(ctx1, &u_failing_tb, 10, 0, "fail")
            .await?;
        let tb_future = h
            .service
            .tempban(ctx1, &u_future_tb, 3_600, 0, "long")
            .await?;
        let mute_ok = h.service.mute(ctx2, &u_expired_mute, 10, "caps").await?;

        h.clear_timeline()?;
        h.gateway.set_fail_unban(u_failing_tb.user_id, true)?;
        h.clock.set(20_000);

        let report = h.service.reap_expired_sanctions(20_000, 50).await?;
        assert_eq!(report.scanned, 3);
        assert_eq!(report.unbanned_tempbans, 1);
        assert_eq!(report.expired_mutes, 1);
        assert_eq!(report.failed, 1);

        let tl = h.timeline()?;
        let unban_pos = tl
            .iter()
            .position(|e| e == &format!("discord:unban:{g1}:{}", u_expired_tb.user_id))
            .ok_or("missing discord unban in timeline")?;
        let db_pos = tl
            .iter()
            .position(|e| e == &format!("db:update:Tempban:{}:active=false", tb_ok.id))
            .ok_or("missing db update in timeline")?;
        assert!(unban_pos < db_pos);

        let tb_ok_after = h
            .mod_repo
            .get_infraction(g1, tb_ok.id)
            .await?
            .ok_or("missing tb_ok")?;
        assert!(!tb_ok_after.active);
        assert_eq!(tb_ok_after.revoked_by, None);

        let tb_fail_after = h
            .mod_repo
            .get_infraction(g1, tb_fail.id)
            .await?
            .ok_or("missing tb_fail")?;
        assert!(tb_fail_after.active);

        let tb_future_after = h
            .mod_repo
            .get_infraction(g1, tb_future.id)
            .await?
            .ok_or("missing tb_future")?;
        assert!(tb_future_after.active);

        let mute_after = h
            .mod_repo
            .get_infraction(g2, mute_ok.id)
            .await?
            .ok_or("missing mute_ok")?;
        assert!(!mute_after.active);
        assert_eq!(mute_after.revoked_by, None);

        let audits_g1 = h.audit_repo.list_audit_logs(g1, 20).await?;
        assert!(audits_g1.iter().any(|a| a.kind == "mod.tempban_expired"));
        let audits_g2 = h.audit_repo.list_audit_logs(g2, 20).await?;
        assert!(audits_g2.iter().any(|a| a.kind == "mod.mute_expired"));
        Ok(())
    }

    #[tokio::test]
    async fn mute_unmute_lock_unlock_and_logs_enforce_bounds_and_filters()
    -> Result<(), Box<dyn std::error::Error>> {
        let h = build_harness(5_000);
        let gid = GuildId::new(100)?;
        let actor = make_actor(1, true, true, 50, vec![])?;
        let bot_id = UserId::new(999)?;
        let target = make_target(40, false, false, 5)?;
        let ctx = ModerationContext {
            guild_id: gid,
            actor: &actor,
            bot_user_id: bot_id,
            bot_highest_role_position: 80,
        };

        assert!(h.service.mute(ctx, &target, 0, "bad").await.is_err());
        assert!(
            h.service
                .mute(ctx, &target, MAX_TIMEOUT_SECS + 1, "too long")
                .await
                .is_err()
        );
        assert!(
            h.service
                .ban(ctx, &target, MAX_BAN_DELETE_SECONDS + 1, "too many days")
                .await
                .is_err()
        );

        let mute = h.service.mute(ctx, &target, 300, "flood").await?;
        assert!(mute.active);
        let unmute = h.service.unmute(ctx, &target, Some("done")).await?;
        assert_eq!(unmute.deactivated_ids, vec![mute.id]);

        let chan = ChannelId::new(500)?;
        h.service
            .lock_channel(gid, &actor, chan, "raid lock")
            .await?;
        h.service
            .unlock_channel(gid, &actor, chan, "all clear")
            .await?;

        let logs = h
            .service
            .list_logs(
                gid,
                &actor,
                Some(target.user_id),
                Some(InfractionKind::Mute),
                None,
            )
            .await?;
        assert_eq!(logs.len(), 1);
        assert!(!logs[0].active);
        Ok(())
    }
}
