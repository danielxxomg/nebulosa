//! Moderation slash commands `/mod` & scheduled sanction expiry (Phase 5).

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use nebulosa_app::moderation::{
    MAX_TIMEOUT_SECS, ModerationContext, ModerationService, is_no_active_warn_message,
    is_target_validation_message,
};
use nebulosa_app::{AppError, ClockPort, FluentArgs, SystemClock};
use nebulosa_domain::{
    ActorAuthority, ChannelId, DomainError, GuildId, Infraction, InfractionKind, Locale,
    ModerationTarget, UserId, WarnEscalation,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CommandOption, CreateCommand, CreateOption, DescLocalizations,
};
use twilight_model::application::command::Command;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::application::interaction::{Interaction, InteractionDataResolved};
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::SeparatorSpacingSize;
use twilight_model::guild::Permissions;
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, GuildMarker, RoleMarker, UserMarker};
use twilight_util::builder::message::{ContainerBuilder, SeparatorBuilder, TextDisplayBuilder};

use crate::commands::resolve_interaction_locale;
use crate::commands::setup::{interaction_channel_id, resolve_guild_name, tr};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, NEBULOSA_ERROR_ACCENT_COLOR, NEBULOSA_SUCCESS_ACCENT_COLOR,
    NEBULOSA_WARN_ACCENT_COLOR, build_v2_status_components, truncate_chars, v2_channel_response,
    validate_v2_components,
};
use crate::rbac::extract_actor_authority;
use crate::{BotDependencies, DiscordError};

const DEFAULT_REAP_INTERVAL_SECS: u64 = 30;
const DEFAULT_REAP_BATCH_LIMIT: u32 = 50;
const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3_600;
const SECONDS_PER_DAY: u64 = 86_400;
const SECONDS_PER_WEEK: u64 = 7 * SECONDS_PER_DAY;
const DEFAULT_UNWARN_REASON: &str = "Manual warning removal";
const DEFAULT_MUTE_REASON: &str = "No reason provided";
const DEFAULT_UNMUTE_REASON: &str = "Timeout lifted by moderator";
const DEFAULT_TEMPBAN_REASON: &str = "No reason provided";
const DEFAULT_UNBAN_REASON: &str = "Ban revoked by moderator";
const DEFAULT_LOCK_REASON: &str = "Locked by moderator";
const DEFAULT_UNLOCK_REASON: &str = "Unlocked by moderator";

const fn mod_default_permissions() -> Permissions {
    Permissions::MODERATE_MEMBERS
        .union(Permissions::KICK_MEMBERS)
        .union(Permissions::BAN_MEMBERS)
}

fn mod_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "Moderate members, manage temporary sanctions, lock channels, and inspect logs",
        [
            (
                "es-ES",
                "Modera miembros, gestiona sanciones temporales, bloquea canales y consulta registros",
            ),
            (
                "es-419",
                "Modera miembros, gestiona sanciones temporales, bloquea canales y consulta registros",
            ),
            (
                "ja",
                "メンバーの処罰、期限付きBAN、チャンネルロック、履歴確認を行います",
            ),
            ("zh-CN", "执行成员管理、临时封禁、频道锁定与处罚记录查询"),
        ],
    )
}

/// Optional infraction kind filter for `/mod logs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum InfractionKindChoice {
    /// Formal warning.
    #[option(name = "Warn", value = "warn")]
    Warn,
    /// Timeout / mute.
    #[option(name = "Mute", value = "mute")]
    Mute,
    /// Guild kick.
    #[option(name = "Kick", value = "kick")]
    Kick,
    /// Permanent guild ban.
    #[option(name = "Ban", value = "ban")]
    Ban,
    /// Temporary guild ban.
    #[option(name = "Tempban", value = "tempban")]
    Tempban,
}

impl From<InfractionKindChoice> for InfractionKind {
    fn from(choice: InfractionKindChoice) -> Self {
        match choice {
            InfractionKindChoice::Warn => Self::Warn,
            InfractionKindChoice::Mute => Self::Mute,
            InfractionKindChoice::Kick => Self::Kick,
            InfractionKindChoice::Ban => Self::Ban,
            InfractionKindChoice::Tempban => Self::Tempban,
        }
    }
}

/// `/mod` slash command group with all 11 moderation subcommands.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "mod",
    desc_localizations = "mod_desc_localizations",
    default_permissions = "mod_default_permissions",
    contexts = "guild"
)]
pub enum ModCommand {
    /// Issue a warning and evaluate automatic escalation thresholds
    #[command(name = "warn")]
    Warn(ModWarnCommand),
    /// Remove the latest active warning from a member
    #[command(name = "unwarn")]
    Unwarn(ModUnwarnCommand),
    /// Timeout (mute) a member for a flexible duration (capped at 28d)
    #[command(name = "mute")]
    Mute(ModMuteCommand),
    /// Remove an active timeout from a member
    #[command(name = "unmute")]
    Unmute(ModUnmuteCommand),
    /// Kick a member from the server
    #[command(name = "kick")]
    Kick(ModKickCommand),
    /// Permanently ban a user from the server
    #[command(name = "ban")]
    Ban(ModBanCommand),
    /// Temporarily ban a user for a flexible duration
    #[command(name = "tempban")]
    Tempban(ModTempbanCommand),
    /// Unban a user from the server
    #[command(name = "unban")]
    Unban(ModUnbanCommand),
    /// Lock @everyone from sending messages in a channel
    #[command(name = "lock")]
    Lock(ModLockCommand),
    /// Unlock @everyone message permissions in a channel
    #[command(name = "unlock")]
    Unlock(ModUnlockCommand),
    /// Inspect moderation infraction history
    #[command(name = "logs")]
    Logs(ModLogsCommand),
}

/// `/mod warn` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "warn",
    desc = "Issue a warning and evaluate automatic escalation thresholds"
)]
pub struct ModWarnCommand {
    /// Member to warn
    pub user: Id<UserMarker>,
    /// Reason for issuing the warning
    #[command(min_length = 1, max_length = 500)]
    pub reason: String,
}

/// `/mod unwarn` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "unwarn",
    desc = "Remove the latest active warning from a member"
)]
pub struct ModUnwarnCommand {
    /// Member whose latest active warning should be cleared
    pub user: Id<UserMarker>,
    /// Optional reason for clearing the warning
    #[command(max_length = 500)]
    pub reason: Option<String>,
}

/// `/mod mute` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "mute",
    desc = "Timeout (mute) a member for a flexible duration (capped at 28d)"
)]
pub struct ModMuteCommand {
    /// Member to timeout
    pub user: Id<UserMarker>,
    /// Duration (e.g. 30s, 10m, 2h, 7d; capped at 28d)
    pub duration: String,
    /// Optional reason for the mute
    #[command(max_length = 500)]
    pub reason: Option<String>,
}

/// `/mod unmute` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "unmute", desc = "Remove an active timeout from a member")]
pub struct ModUnmuteCommand {
    /// Member to unmute
    pub user: Id<UserMarker>,
    /// Optional reason for removing the timeout
    #[command(max_length = 500)]
    pub reason: Option<String>,
}

/// `/mod kick` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "kick", desc = "Kick a member from the server")]
pub struct ModKickCommand {
    /// Member to kick
    pub user: Id<UserMarker>,
    /// Reason for kicking the member
    #[command(min_length = 1, max_length = 500)]
    pub reason: String,
}

/// `/mod ban` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "ban", desc = "Permanently ban a user from the server")]
pub struct ModBanCommand {
    /// User to permanently ban
    pub user: Id<UserMarker>,
    /// Reason for banning the user
    #[command(min_length = 1, max_length = 500)]
    pub reason: String,
    /// Days of message history to delete (0-7)
    #[command(min_value = 0, max_value = 7)]
    pub delete_days: Option<i64>,
}

/// `/mod tempban` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "tempban",
    desc = "Temporarily ban a user for a flexible duration"
)]
pub struct ModTempbanCommand {
    /// User to temporarily ban
    pub user: Id<UserMarker>,
    /// Duration (e.g. 30m, 12h, 7d, 30d)
    pub duration: String,
    /// Optional reason for the temporary ban
    #[command(max_length = 500)]
    pub reason: Option<String>,
    /// Days of message history to delete (0-7)
    #[command(min_value = 0, max_value = 7)]
    pub delete_days: Option<i64>,
}

/// `/mod unban` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "unban", desc = "Unban a user from the server")]
pub struct ModUnbanCommand {
    /// Banned user or user ID to unban
    pub user: Id<UserMarker>,
    /// Optional reason for lifting the ban
    #[command(max_length = 500)]
    pub reason: Option<String>,
}

/// `/mod lock` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "lock",
    desc = "Lock @everyone from sending messages in a channel"
)]
pub struct ModLockCommand {
    /// Channel to lock (defaults to current channel)
    #[command(channel_types = "guild_text guild_announcement")]
    pub channel: Option<Id<ChannelMarker>>,
    /// Optional reason for locking the channel
    #[command(max_length = 500)]
    pub reason: Option<String>,
}

/// `/mod unlock` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "unlock",
    desc = "Unlock @everyone message permissions in a channel"
)]
pub struct ModUnlockCommand {
    /// Channel to unlock (defaults to current channel)
    #[command(channel_types = "guild_text guild_announcement")]
    pub channel: Option<Id<ChannelMarker>>,
    /// Optional reason for unlocking the channel
    #[command(max_length = 500)]
    pub reason: Option<String>,
}

/// `/mod logs` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(name = "logs", desc = "Inspect moderation infraction history")]
pub struct ModLogsCommand {
    /// Filter history by user
    pub user: Option<Id<UserMarker>>,
    /// Filter history by infraction kind
    pub kind: Option<InfractionKindChoice>,
    /// Maximum number of entries to show (1-25)
    #[command(min_value = 1, max_value = 25)]
    pub limit: Option<i64>,
}

/// Builds the `/mod` Twilight [`Command`] definition for startup command sync.
#[must_use]
pub fn create_command() -> Command {
    ModCommand::create_command().into()
}

/// Parses a flexible duration string such as `"30s"`, `"10m"`, `"2h"`, `"7d"`, or `"1h 30m"`
/// into a positive number of seconds.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if the string is empty, malformed, zero, or overflows.
pub fn parse_duration_secs(raw: &str) -> Result<u64, DiscordError> {
    let input = raw.trim();
    if input.is_empty() {
        return Err(DiscordError::Validation(
            "duration cannot be empty; use e.g. 30s, 10m, 2h, 7d".to_owned(),
        ));
    }

    let bytes = input.as_bytes();
    let mut idx = 0usize;
    let mut total_secs = 0_u64;
    let mut parsed_any = false;

    while idx < bytes.len() {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }

        let num_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == num_start {
            return Err(DiscordError::Validation(format!(
                "invalid duration `{input}`; expected <number><unit> like 30s, 10m, 2h, 7d"
            )));
        }
        let amount = input[num_start..idx]
            .parse::<u64>()
            .map_err(|_| DiscordError::Validation("duration value out of range".to_owned()))?;

        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let unit_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_alphabetic() {
            idx += 1;
        }
        if idx == unit_start {
            return Err(DiscordError::Validation(format!(
                "missing duration unit in `{input}`; use s, m, h, d, or w"
            )));
        }

        let unit_secs = match input[unit_start..idx].to_ascii_lowercase().as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => 1_u64,
            "m" | "min" | "mins" | "minute" | "minutes" => SECONDS_PER_MINUTE,
            "h" | "hr" | "hrs" | "hour" | "hours" => SECONDS_PER_HOUR,
            "d" | "day" | "days" => SECONDS_PER_DAY,
            "w" | "wk" | "wks" | "week" | "weeks" => SECONDS_PER_WEEK,
            other => {
                return Err(DiscordError::Validation(format!(
                    "unsupported duration unit `{other}`; use s, m, h, d, or w"
                )));
            }
        };

        let segment = amount
            .checked_mul(unit_secs)
            .ok_or_else(|| DiscordError::Validation("duration overflow".to_owned()))?;
        total_secs = total_secs
            .checked_add(segment)
            .ok_or_else(|| DiscordError::Validation("duration overflow".to_owned()))?;
        parsed_any = true;
    }

    if !parsed_any || total_secs == 0 {
        return Err(DiscordError::Validation(
            "duration must be greater than zero".to_owned(),
        ));
    }
    Ok(total_secs)
}

/// Formats `secs` into a concise human-readable duration such as `"10m"`, `"2h"`, or `"7d"`.
#[must_use]
pub fn format_duration_human(secs: u64) -> String {
    if secs == 0 {
        return "0s".to_owned();
    }
    let days = secs / SECONDS_PER_DAY;
    let rem_days = secs % SECONDS_PER_DAY;
    let hours = rem_days / SECONDS_PER_HOUR;
    let rem_hours = rem_days % SECONDS_PER_HOUR;
    let mins = rem_hours / SECONDS_PER_MINUTE;
    let seconds = rem_hours % SECONDS_PER_MINUTE;

    let mut parts = Vec::with_capacity(4);
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if mins > 0 {
        parts.push(format!("{mins}m"));
    }
    if seconds > 0 {
        parts.push(format!("{seconds}s"));
    }
    parts.join(" ")
}

struct CommandDispatch<'a> {
    service: ModerationService,
    interaction: &'a Interaction,
    tw_guild_id: Id<GuildMarker>,
    guild_id: GuildId,
    actor: ActorAuthority,
    bot_user_id: UserId,
    bot_highest_role_position: i64,
    resolved: Option<&'a InteractionDataResolved>,
    cache: &'a DefaultInMemoryCache,
    deps: &'a BotDependencies,
    locale: Locale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetLookupMode {
    InGuildMember,
    OptionalMember,
    Ban,
    Unban,
}

impl CommandDispatch<'_> {
    const fn mod_ctx(&self) -> ModerationContext<'_> {
        ModerationContext {
            guild_id: self.guild_id,
            actor: &self.actor,
            bot_user_id: self.bot_user_id,
            bot_highest_role_position: self.bot_highest_role_position,
        }
    }

    async fn resolve_target(
        &self,
        user: Id<UserMarker>,
        mode: TargetLookupMode,
    ) -> Result<ResolvedTarget, DiscordError> {
        resolve_target_info_async(self, user, mode).await
    }

    fn map_or_propagate(
        &self,
        err: AppError,
        target_display: &str,
        no_active_action: Option<&str>,
    ) -> Result<InteractionResponse, DiscordError> {
        map_target_or_propagate(
            err,
            target_display,
            no_active_action,
            self.deps,
            self.locale,
        )
    }
}

/// Executes `/mod` subcommands and returns a validated Components V2 response.
///
/// # Errors
///
/// Returns [`DiscordError`] on guild-context absence, RBAC denial, parse/validation
/// failure, or backend port failure.
pub async fn handle_interaction(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let parsed = ModCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;
    let locale = resolve_interaction_locale(interaction, deps, Locale::Es).await;
    let service = build_moderation_service(deps)?;

    let tw_bot_id = cache
        .current_user()
        .map_or_else(|| interaction.application_id.cast(), |u| u.id);
    let bot_user_id = UserId::new(tw_bot_id.get())?;
    let resolved = data.resolved.as_ref();
    let cached_owner_id = cache.guild(tw_guild_id).map(|g| g.owner_id());
    let bot_highest_role_position = if let Some(member) = cache.member(tw_guild_id, tw_bot_id) {
        highest_role_pos(member.roles(), resolved, cache)
    } else if !matches!(
        parsed,
        ModCommand::Lock(_) | ModCommand::Unlock(_) | ModCommand::Logs(_)
    ) && let Some(rest) = &deps.rest
    {
        rest.fetch_member_hierarchy(tw_guild_id, tw_bot_id, cached_owner_id, cache)
            .await
            .ok()
            .flatten()
            .map_or(0, |snap| snap.highest_role_position)
    } else {
        0
    };

    let dc = CommandDispatch {
        service,
        interaction,
        tw_guild_id,
        guild_id,
        actor,
        bot_user_id,
        bot_highest_role_position,
        resolved,
        cache,
        deps,
        locale,
    };

    match parsed {
        ModCommand::Warn(cmd) => handle_warn(&dc, &cmd).await,
        ModCommand::Unwarn(cmd) => handle_unwarn(&dc, &cmd).await,
        ModCommand::Mute(cmd) => handle_mute(&dc, &cmd).await,
        ModCommand::Unmute(cmd) => handle_unmute(&dc, &cmd).await,
        ModCommand::Kick(cmd) => handle_kick(&dc, &cmd).await,
        ModCommand::Ban(cmd) => handle_ban(&dc, &cmd).await,
        ModCommand::Tempban(cmd) => handle_tempban(&dc, &cmd).await,
        ModCommand::Unban(cmd) => handle_unban(&dc, &cmd).await,
        ModCommand::Lock(cmd) => handle_lock(&dc, cmd.channel, cmd.reason.as_deref(), true).await,
        ModCommand::Unlock(cmd) => {
            handle_lock(&dc, cmd.channel, cmd.reason.as_deref(), false).await
        }
        ModCommand::Logs(cmd) => handle_logs(&dc, &cmd).await,
    }
}

/// Spawns the background expired-sanction reaper task (`Tempban` unbans & `Mute` expiry)
/// ticking every `interval` until `shutdown` emits `true`.
#[must_use]
pub fn spawn_expiry_reaper(
    deps: BotDependencies,
    interval: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let service = match build_moderation_service(&deps) {
            Ok(svc) => svc,
            Err(err) => {
                tracing::warn!(error = %err, "moderation expiry reaper disabled: missing dependencies");
                return;
            }
        };

        let tick_every = if interval.is_zero() {
            Duration::from_secs(DEFAULT_REAP_INTERVAL_SECS)
        } else {
            interval
        };
        let mut ticker = tokio::time::interval(tick_every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                biased;
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if *shutdown.borrow() {
                        break;
                    }
                    let now_ms = SystemClock.now_epoch_ms();
                    match service.reap_expired_sanctions(now_ms, DEFAULT_REAP_BATCH_LIMIT).await {
                        Ok(report) if report.scanned > 0 => {
                            tracing::info!(
                                scanned = report.scanned,
                                unbanned_tempbans = report.unbanned_tempbans,
                                expired_mutes = report.expired_mutes,
                                failed = report.failed,
                                "moderation expiry reaper tick complete"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(error = %err, "moderation expiry reaper tick failed");
                        }
                    }
                }
            }
        }
    })
}

fn build_moderation_service(deps: &BotDependencies) -> Result<ModerationService, DiscordError> {
    let repo = deps.moderation_repo.clone().ok_or_else(|| {
        DiscordError::InvalidConfig("moderation repository port is not configured".to_owned())
    })?;
    let gateway = deps.gateway.clone().ok_or_else(|| {
        DiscordError::InvalidConfig("discord gateway port is not configured".to_owned())
    })?;
    let mut service = ModerationService::new(
        Arc::clone(&deps.guild_configs),
        repo,
        gateway,
        Arc::new(SystemClock),
    );
    if let Some(channel_admin) = deps.channel_admin.clone() {
        service = service.with_channel_admin(channel_admin);
    }
    if let Some(audit_repo) = deps.audit_repo.clone() {
        service = service.with_audit_repo(audit_repo);
    }
    Ok(service)
}

async fn handle_warn(
    dc: &CommandDispatch<'_>,
    cmd: &ModWarnCommand,
) -> Result<InteractionResponse, DiscordError> {
    let target = dc
        .resolve_target(cmd.user, TargetLookupMode::InGuildMember)
        .await?;
    let outcome = match dc
        .service
        .warn(dc.mod_ctx(), &target.target, &cmd.reason)
        .await
    {
        Ok(out) => out,
        Err(err) => return dc.map_or_propagate(err, &target.display_name, None),
    };

    let mut warn_args = FluentArgs::new();
    warn_args.set("count", i64::from(outcome.active_warns));
    warn_args.set("user", target.display_name.as_str());
    warn_args.set("reason", outcome.infraction.reason.as_str());
    let mut body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-warn-applied",
        Some(&warn_args),
        &format!(
            "Warning #{} recorded for **{}**. Reason: {}.",
            outcome.active_warns, target.display_name, outcome.infraction.reason
        ),
    );

    if let Some(esc) = outcome.escalated {
        let action_label = match esc.escalation {
            WarnEscalation::Mute { duration_secs } => {
                format!("mute ({})", format_duration_human(duration_secs))
            }
            WarnEscalation::Kick => "kick".to_owned(),
            WarnEscalation::Ban => "ban".to_owned(),
        };
        let mut esc_args = FluentArgs::new();
        esc_args.set("count", i64::from(outcome.active_warns));
        esc_args.set("action", action_label.as_str());
        let notice = tr(
            &dc.deps.translator,
            dc.locale,
            "mod-escalation-notice",
            Some(&esc_args),
            &format!(
                "Warning threshold reached ({}): automatic **{action_label}** applied.",
                outcome.active_warns
            ),
        );
        let _ = write!(body, "\n{notice}");
    }

    let components = build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_unwarn(
    dc: &CommandDispatch<'_>,
    cmd: &ModUnwarnCommand,
) -> Result<InteractionResponse, DiscordError> {
    let target = dc
        .resolve_target(cmd.user, TargetLookupMode::OptionalMember)
        .await?;
    let reason = normalize_reason(cmd.reason.as_deref(), DEFAULT_UNWARN_REASON);
    let outcome = match dc
        .service
        .unwarn(dc.mod_ctx(), &target.target, Some(&reason))
        .await
    {
        Ok(out) => out,
        Err(err) => return dc.map_or_propagate(err, &target.display_name, Some("warn")),
    };

    let mut args = FluentArgs::new();
    args.set("user", target.display_name.as_str());
    args.set("count", i64::from(outcome.remaining_active_warns));
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-unwarn-applied",
        Some(&args),
        &format!(
            "Latest active warning cleared for **{}**. Active warnings: {}.",
            target.display_name, outcome.remaining_active_warns
        ),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_mute(
    dc: &CommandDispatch<'_>,
    cmd: &ModMuteCommand,
) -> Result<InteractionResponse, DiscordError> {
    let duration_secs = parse_duration_secs(&cmd.duration)?.min(MAX_TIMEOUT_SECS);
    let duration_label = format_duration_human(duration_secs);
    let target = dc
        .resolve_target(cmd.user, TargetLookupMode::InGuildMember)
        .await?;
    let reason = normalize_reason(cmd.reason.as_deref(), DEFAULT_MUTE_REASON);

    let inf = match dc
        .service
        .mute(dc.mod_ctx(), &target.target, duration_secs, &reason)
        .await
    {
        Ok(inf) => inf,
        Err(err) => return dc.map_or_propagate(err, &target.display_name, None),
    };

    let mut args = FluentArgs::new();
    args.set("user", target.display_name.as_str());
    args.set("duration", duration_label.as_str());
    args.set("reason", inf.reason.as_str());
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-mute-applied",
        Some(&args),
        &format!(
            "**{}** muted for **{duration_label}**. Reason: {}.",
            target.display_name, inf.reason
        ),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_unmute(
    dc: &CommandDispatch<'_>,
    cmd: &ModUnmuteCommand,
) -> Result<InteractionResponse, DiscordError> {
    let target = dc
        .resolve_target(cmd.user, TargetLookupMode::InGuildMember)
        .await?;
    let reason = normalize_reason(cmd.reason.as_deref(), DEFAULT_UNMUTE_REASON);

    if let Err(err) = dc
        .service
        .unmute(dc.mod_ctx(), &target.target, Some(&reason))
        .await
    {
        return dc.map_or_propagate(err, &target.display_name, None);
    }

    let mut args = FluentArgs::new();
    args.set("user", target.display_name.as_str());
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-unmute-applied",
        Some(&args),
        &format!("Timeout lifted for **{}**.", target.display_name),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_kick(
    dc: &CommandDispatch<'_>,
    cmd: &ModKickCommand,
) -> Result<InteractionResponse, DiscordError> {
    let target = dc
        .resolve_target(cmd.user, TargetLookupMode::InGuildMember)
        .await?;
    let inf = match dc
        .service
        .kick(dc.mod_ctx(), &target.target, &cmd.reason)
        .await
    {
        Ok(inf) => inf,
        Err(err) => return dc.map_or_propagate(err, &target.display_name, None),
    };

    let mut args = FluentArgs::new();
    args.set("user", target.display_name.as_str());
    args.set("reason", inf.reason.as_str());
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-kick-applied",
        Some(&args),
        &format!(
            "**{}** kicked. Reason: {}.",
            target.display_name, inf.reason
        ),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_ban(
    dc: &CommandDispatch<'_>,
    cmd: &ModBanCommand,
) -> Result<InteractionResponse, DiscordError> {
    let delete_seconds = parse_delete_days_to_seconds(cmd.delete_days)?;
    let target = dc.resolve_target(cmd.user, TargetLookupMode::Ban).await?;
    let inf = match dc
        .service
        .ban(dc.mod_ctx(), &target.target, delete_seconds, &cmd.reason)
        .await
    {
        Ok(inf) => inf,
        Err(err) => return dc.map_or_propagate(err, &target.display_name, None),
    };

    let mut args = FluentArgs::new();
    args.set("user", target.display_name.as_str());
    args.set("reason", inf.reason.as_str());
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-ban-applied",
        Some(&args),
        &format!(
            "**{}** banned. Reason: {}.",
            target.display_name, inf.reason
        ),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_tempban(
    dc: &CommandDispatch<'_>,
    cmd: &ModTempbanCommand,
) -> Result<InteractionResponse, DiscordError> {
    let duration_secs = parse_duration_secs(&cmd.duration)?;
    let duration_label = format_duration_human(duration_secs);
    let delete_seconds = parse_delete_days_to_seconds(cmd.delete_days)?;
    let target = dc.resolve_target(cmd.user, TargetLookupMode::Ban).await?;
    let reason = normalize_reason(cmd.reason.as_deref(), DEFAULT_TEMPBAN_REASON);

    let inf = match dc
        .service
        .tempban(
            dc.mod_ctx(),
            &target.target,
            duration_secs,
            delete_seconds,
            &reason,
        )
        .await
    {
        Ok(inf) => inf,
        Err(err) => return dc.map_or_propagate(err, &target.display_name, None),
    };

    let mut args = FluentArgs::new();
    args.set("user", target.display_name.as_str());
    args.set("duration", duration_label.as_str());
    args.set("reason", inf.reason.as_str());
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-tempban-applied",
        Some(&args),
        &format!(
            "**{}** temporarily banned for **{duration_label}**. Reason: {}.",
            target.display_name, inf.reason
        ),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_unban(
    dc: &CommandDispatch<'_>,
    cmd: &ModUnbanCommand,
) -> Result<InteractionResponse, DiscordError> {
    let target = dc.resolve_target(cmd.user, TargetLookupMode::Unban).await?;
    let reason = normalize_reason(cmd.reason.as_deref(), DEFAULT_UNBAN_REASON);

    if let Err(err) = dc
        .service
        .unban(dc.mod_ctx(), &target.target, Some(&reason))
        .await
    {
        return dc.map_or_propagate(err, &target.display_name, None);
    }

    let mut args = FluentArgs::new();
    args.set("user", target.display_name.as_str());
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-unban-applied",
        Some(&args),
        &format!("Ban revoked for user **{}**.", target.display_name),
    );
    let components = build_accented_v2_components(None, &body, NEBULOSA_SUCCESS_ACCENT_COLOR)?;
    v2_channel_response(components, false)
}

async fn handle_lock(
    dc: &CommandDispatch<'_>,
    explicit_channel: Option<Id<ChannelMarker>>,
    raw_reason: Option<&str>,
    locked: bool,
) -> Result<InteractionResponse, DiscordError> {
    let tw_chan = explicit_channel
        .or_else(|| interaction_channel_id(dc.interaction))
        .ok_or_else(|| DiscordError::Validation("missing target channel".to_owned()))?;
    let channel_id = ChannelId::new(tw_chan.get())?;

    let fallback_reason = if locked {
        DEFAULT_LOCK_REASON
    } else {
        DEFAULT_UNLOCK_REASON
    };
    let reason = normalize_reason(raw_reason, fallback_reason);
    if locked {
        dc.service
            .lock_channel(dc.guild_id, &dc.actor, channel_id, &reason)
            .await?;
    } else {
        dc.service
            .unlock_channel(dc.guild_id, &dc.actor, channel_id, &reason)
            .await?;
    }

    let channel_mention = format!("<#{}>", channel_id.get());
    let mod_mention = format!("<@{}>", dc.actor.user_id.get());
    let mut args = FluentArgs::new();
    args.set("channel", channel_mention.as_str());
    args.set("moderator", mod_mention.as_str());
    args.set("reason", reason.as_str());

    let (ftl_key, accent, fallback) = if locked {
        (
            "mod-lock-applied",
            NEBULOSA_WARN_ACCENT_COLOR,
            format!("Channel {channel_mention} locked by {mod_mention} ({reason})."),
        )
    } else {
        (
            "mod-unlock-applied",
            NEBULOSA_SUCCESS_ACCENT_COLOR,
            format!("Channel {channel_mention} unlocked by {mod_mention} ({reason})."),
        )
    };
    let body = tr(
        &dc.deps.translator,
        dc.locale,
        ftl_key,
        Some(&args),
        &fallback,
    );
    let components = build_accented_v2_components(None, &body, accent)?;
    v2_channel_response(components, false)
}

async fn handle_logs(
    dc: &CommandDispatch<'_>,
    cmd: &ModLogsCommand,
) -> Result<InteractionResponse, DiscordError> {
    let target_uid = cmd.user.map(|id| UserId::new(id.get())).transpose()?;
    let kind_filter: Option<InfractionKind> = cmd.kind.map(Into::into);
    let max_entries = usize::try_from(cmd.limit.unwrap_or(10).clamp(1, 25)).unwrap_or(10);

    let mut rows = dc
        .service
        .list_logs(dc.guild_id, &dc.actor, target_uid, kind_filter, None)
        .await?;
    rows.truncate(max_entries);

    let subject_label = match cmd.user {
        Some(uid) => resolve_user_display(uid, dc.resolved, dc.cache),
        None => resolve_guild_name(dc.cache, dc.tw_guild_id),
    };

    if rows.is_empty() {
        let mut args = FluentArgs::new();
        args.set("user", subject_label.as_str());
        let empty_text = tr(
            &dc.deps.translator,
            dc.locale,
            "mod-logs-empty",
            Some(&args),
            &format!("No moderation infractions recorded for {subject_label}."),
        );
        let components = build_accented_v2_components(None, &empty_text, NEBULOSA_ACCENT_COLOR)?;
        return v2_channel_response(components, true);
    }

    let mut title_args = FluentArgs::new();
    title_args.set("user", subject_label.as_str());
    title_args.set("count", i64::try_from(rows.len()).unwrap_or(i64::MAX));
    let title = tr(
        &dc.deps.translator,
        dc.locale,
        "mod-logs-title",
        Some(&title_args),
        &format!("Moderation History · {subject_label} ({})", rows.len()),
    );

    let body = format_logs_body(&rows);
    let components = build_v2_status_components(&title, &body)?;
    v2_channel_response(components, true)
}

fn format_logs_body(rows: &[Infraction]) -> String {
    let mut out = String::new();
    for inf in rows {
        let state = if inf.active { "active" } else { "inactive" };
        let ts_secs = inf.created_at_epoch_ms.div_euclid(1_000);
        let reason_snippet = if inf.reason.is_empty() {
            "—".to_owned()
        } else {
            truncate_chars(&inf.reason, 80)
        };
        let duration_part = inf.duration_secs.map_or_else(String::new, |secs| {
            format!(" ({})", format_duration_human(secs))
        });
        let _ = writeln!(
            out,
            "• `{}` [{state}]{duration_part} <@{}> by <@{}> (<t:{ts_secs}:R>): {reason_snippet}",
            infraction_kind_label(inf.kind),
            inf.target_user_id.get(),
            inf.moderator_id.get(),
        );
    }
    truncate_chars(out.trim_end(), 1_950)
}

const fn infraction_kind_label(kind: InfractionKind) -> &'static str {
    match kind {
        InfractionKind::Warn => "WARN",
        InfractionKind::Mute => "MUTE",
        InfractionKind::Kick => "KICK",
        InfractionKind::Ban => "BAN",
        InfractionKind::Tempban => "TEMPBAN",
    }
}

struct ResolvedTarget {
    target: ModerationTarget,
    display_name: String,
}

async fn resolve_target_info_async(
    dc: &CommandDispatch<'_>,
    tw_target_id: Id<UserMarker>,
    mode: TargetLookupMode,
) -> Result<ResolvedTarget, DiscordError> {
    let user_id = UserId::new(tw_target_id.get())?;
    let (mut is_bot, mut is_guild_owner, cached_owner_id, local_role_pos) = {
        let resolved_user = dc.resolved.and_then(|r| r.users.get(&tw_target_id));
        let cached_user = dc.cache.user(tw_target_id);
        let resolved_member = dc.resolved.and_then(|r| r.members.get(&tw_target_id));
        let cached_member = dc.cache.member(dc.tw_guild_id, tw_target_id);

        let bot_flag = resolved_user
            .map(|u| u.bot)
            .or_else(|| cached_user.as_ref().map(|u| u.bot))
            .unwrap_or(false);
        let owner_id = dc.cache.guild(dc.tw_guild_id).map(|g| g.owner_id());
        let owner_flag = owner_id.is_some_and(|owner| owner == tw_target_id);

        let member_roles: Option<&[Id<RoleMarker>]> = resolved_member
            .map(|m| m.roles.as_slice())
            .or_else(|| cached_member.as_ref().map(|m| m.roles()));

        let role_pos = member_roles.and_then(|roles| {
            if roles.is_empty() {
                return Some(0_i64);
            }
            let mut max_pos = i64::MIN;
            for rid in roles {
                let pos = dc.cache.role(*rid).map(|r| r.position).or_else(|| {
                    dc.resolved
                        .and_then(|res| res.roles.get(rid).map(|r| r.position))
                })?;
                max_pos = max_pos.max(pos);
            }
            Some(max_pos)
        });
        (bot_flag, owner_flag, owner_id, role_pos)
    };
    let display_name = resolve_user_display(tw_target_id, dc.resolved, dc.cache);

    let highest_role_position = if let Some(pos) = local_role_pos
        && (cached_owner_id.is_some() || mode == TargetLookupMode::Unban)
    {
        pos
    } else if mode == TargetLookupMode::Unban {
        if let Some(rest) = &dc.deps.rest
            && let Ok(Some(snap)) = rest
                .fetch_member_hierarchy(dc.tw_guild_id, tw_target_id, cached_owner_id, dc.cache)
                .await
        {
            is_bot = snap.is_bot;
            is_guild_owner = snap.is_guild_owner;
            snap.highest_role_position
        } else {
            // Off-server unban targets legitimately lack a guild member record.
            -1
        }
    } else {
        let Some(rest) = &dc.deps.rest else {
            return Err(DiscordError::Validation(
                "cannot verify target member role hierarchy; guild cache unavailable".to_owned(),
            ));
        };
        match rest
            .fetch_member_hierarchy(dc.tw_guild_id, tw_target_id, cached_owner_id, dc.cache)
            .await
        {
            Ok(Some(snap)) => {
                is_bot = snap.is_bot;
                is_guild_owner = snap.is_guild_owner;
                snap.highest_role_position
            }
            Ok(None)
                if matches!(
                    mode,
                    TargetLookupMode::Ban | TargetLookupMode::OptionalMember
                ) && cached_owner_id.is_some() =>
            {
                -1
            }
            Ok(None) => {
                return Err(DiscordError::Validation(
                    "target member could not be verified in this server".to_owned(),
                ));
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    guild_id = %dc.guild_id,
                    target_id = %tw_target_id,
                    "cold-cache moderation hierarchy REST lookup failed; failing closed"
                );
                return Err(DiscordError::Validation(
                    "cannot verify target member role hierarchy right now; please retry".to_owned(),
                ));
            }
        }
    };

    Ok(ResolvedTarget {
        target: ModerationTarget {
            user_id,
            is_bot,
            is_guild_owner,
            highest_role_position,
        },
        display_name,
    })
}

fn resolve_user_display(
    tw_user_id: Id<UserMarker>,
    resolved: Option<&InteractionDataResolved>,
    cache: &DefaultInMemoryCache,
) -> String {
    let resolved_user = resolved.and_then(|r| r.users.get(&tw_user_id));
    let cached_user = cache.user(tw_user_id);

    resolved_user
        .and_then(|u| {
            u.global_name
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .or(Some(u.name.as_str()))
        })
        .or_else(|| {
            cached_user.as_ref().and_then(|u| {
                u.global_name
                    .as_deref()
                    .filter(|n| !n.trim().is_empty())
                    .or(Some(u.name.as_str()))
            })
        })
        .map_or_else(|| format!("User {}", tw_user_id.get()), ToOwned::to_owned)
}

fn highest_role_pos(
    roles: &[Id<RoleMarker>],
    resolved: Option<&InteractionDataResolved>,
    cache: &DefaultInMemoryCache,
) -> i64 {
    roles
        .iter()
        .filter_map(|rid| {
            cache
                .role(*rid)
                .map(|r| r.position)
                .or_else(|| resolved.and_then(|res| res.roles.get(rid).map(|r| r.position)))
        })
        .max()
        .unwrap_or(0)
}

fn parse_delete_days_to_seconds(delete_days: Option<i64>) -> Result<u32, DiscordError> {
    let Some(days) = delete_days else {
        return Ok(0);
    };
    if !(0..=7).contains(&days) {
        return Err(DiscordError::Validation(
            "delete_days must be between 0 and 7".to_owned(),
        ));
    }
    let days_u32 = u32::try_from(days)
        .map_err(|_| DiscordError::Validation("delete_days out of range".to_owned()))?;
    Ok(days_u32.saturating_mul(86_400))
}

fn normalize_reason(raw: Option<&str>, fallback: &str) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn map_target_or_propagate(
    err: AppError,
    target_display: &str,
    no_active_action: Option<&str>,
    deps: &BotDependencies,
    locale: Locale,
) -> Result<InteractionResponse, DiscordError> {
    if let AppError::Domain(DomainError::Validation(ref msg)) = err {
        if is_target_validation_message(msg) {
            let mut args = FluentArgs::new();
            args.set("user", target_display);
            args.set("reason", msg.as_str());
            let body = tr(
                &deps.translator,
                locale,
                "mod-target-blocked",
                Some(&args),
                &format!("Cannot moderate **{target_display}**: {msg}."),
            );
            let components =
                build_accented_v2_components(None, &body, NEBULOSA_ERROR_ACCENT_COLOR)?;
            return v2_channel_response(components, true);
        }
        if let Some(action) = no_active_action
            && is_no_active_warn_message(msg)
        {
            let mut args = FluentArgs::new();
            args.set("action", action);
            args.set("user", target_display);
            let body = tr(
                &deps.translator,
                locale,
                "mod-no-active-sanction",
                Some(&args),
                &format!("No active {action} found for {target_display}."),
            );
            let components = build_accented_v2_components(None, &body, NEBULOSA_WARN_ACCENT_COLOR)?;
            return v2_channel_response(components, true);
        }
    }
    Err(DiscordError::App(err))
}

fn build_accented_v2_components(
    title: Option<&str>,
    body: &str,
    accent_color: u32,
) -> Result<Vec<Component>, DiscordError> {
    let mut container = ContainerBuilder::new().accent_color(Some(accent_color));
    if let Some(title_text) = title
        && !title_text.trim().is_empty()
    {
        container = container.component(
            TextDisplayBuilder::new(truncate_chars(&format!("## {title_text}"), 2_000)).build(),
        );
        container = container.component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        );
    }
    container = container.component(TextDisplayBuilder::new(truncate_chars(body, 2_000)).build());
    let components = vec![Component::Container(container.build())];
    validate_v2_components(&components)?;
    Ok(components)
}
