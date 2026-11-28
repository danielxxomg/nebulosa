//! `/config` granular guild configuration command backed by `GuildConfigService`.

use std::fmt::Write as _;

use nebulosa_app::Translator;
use nebulosa_app::config_service::UpdateXpConfigInput;
use nebulosa_domain::{ChannelId, GuildConfig, GuildId, LevelRoleMode, PermissionKey, RoleId};
use twilight_cache_inmemory::DefaultInMemoryCache;
use twilight_interactions::command::{
    CommandInputData, CommandModel, CommandOption, CreateCommand, CreateOption, DescLocalizations,
};
use twilight_model::application::command::Command;
use twilight_model::application::interaction::Interaction;
use twilight_model::application::interaction::application_command::CommandData;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::SeparatorSpacingSize;
use twilight_model::guild::Permissions;
use twilight_model::http::interaction::InteractionResponse;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, RoleMarker};
use twilight_util::builder::message::{ContainerBuilder, SeparatorBuilder, TextDisplayBuilder};

use crate::commands::moderation::{format_duration_human, parse_duration_secs};
use crate::commands::setup::{resolve_guild_name, tr};
use crate::components::{
    NEBULOSA_ACCENT_COLOR, NEBULOSA_SUCCESS_ACCENT_COLOR, truncate_chars, v2_channel_response,
    validate_v2_components,
};
use crate::rbac::extract_actor_authority;
use crate::{BotDependencies, DiscordError};

const SECONDS_PER_HOUR: u64 = 3_600;

const fn config_default_permissions() -> Permissions {
    Permissions::MANAGE_GUILD
}

fn config_desc_localizations() -> DescLocalizations {
    DescLocalizations::new(
        "View and configure warning thresholds, permissions, XP, ticket retention, and economy",
        [
            (
                "es-ES",
                "Consulta y configura umbrales de advertencia, permisos, XP, retención y economía",
            ),
            (
                "es-419",
                "Consulta y configura umbrales de advertencia, permisos, XP, retención y economía",
            ),
            (
                "ja",
                "警告しきい値、権限ロール、XP設定、チケット保持期間、経済設定を管理します",
            ),
            (
                "zh-CN",
                "查看并配置警告阈值、权限角色、经验值、工单保留与经济设置",
            ),
        ],
    )
}

/// Capability permission key choices for `/config permissions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum PermissionKeyChoice {
    /// Issue and retract warnings (`moderation.warn`).
    #[option(name = "Moderation: Warn (moderation.warn)", value = "moderation.warn")]
    ModerationWarn,
    /// Timeout/mute and unmute members (`moderation.mute`).
    #[option(name = "Moderation: Mute (moderation.mute)", value = "moderation.mute")]
    ModerationMute,
    /// Kick members (`moderation.kick`).
    #[option(name = "Moderation: Kick (moderation.kick)", value = "moderation.kick")]
    ModerationKick,
    /// Ban, tempban, and unban members (`moderation.ban`).
    #[option(name = "Moderation: Ban (moderation.ban)", value = "moderation.ban")]
    ModerationBan,
    /// Claim, transfer, close, reopen, and manage tickets (`tickets.manage`).
    #[option(name = "Tickets: Manage (tickets.manage)", value = "tickets.manage")]
    TicketsManage,
    /// Manage guild economy and XP (`economy.manage`).
    #[option(name = "Economy: Manage (economy.manage)", value = "economy.manage")]
    EconomyManage,
    /// Manage welcome and goodbye greetings (`greeting.manage`).
    #[option(name = "Greeting: Manage (greeting.manage)", value = "greeting.manage")]
    GreetingManage,
}

impl From<PermissionKeyChoice> for PermissionKey {
    fn from(choice: PermissionKeyChoice) -> Self {
        match choice {
            PermissionKeyChoice::ModerationWarn => Self::ModerationWarn,
            PermissionKeyChoice::ModerationMute => Self::ModerationMute,
            PermissionKeyChoice::ModerationKick => Self::ModerationKick,
            PermissionKeyChoice::ModerationBan => Self::ModerationBan,
            PermissionKeyChoice::TicketsManage => Self::TicketsManage,
            PermissionKeyChoice::EconomyManage => Self::EconomyManage,
            PermissionKeyChoice::GreetingManage => Self::GreetingManage,
        }
    }
}

/// Mutation action choices for `/config permissions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum PermissionActionChoice {
    /// Add a role override to the selected permission key.
    #[option(name = "Add Role", value = "add")]
    Add,
    /// Remove a role override from the selected permission key.
    #[option(name = "Remove Role", value = "remove")]
    Remove,
    /// Clear all explicit role overrides for the selected permission key.
    #[option(name = "Clear All Roles", value = "clear")]
    Clear,
}

/// Ignored channel list action choices for `/config xp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum IgnoredChannelActionChoice {
    /// Add `ignored_channel` to the XP exclusion list.
    #[option(name = "Add Channel", value = "add")]
    Add,
    /// Remove `ignored_channel` from the XP exclusion list.
    #[option(name = "Remove Channel", value = "remove")]
    Remove,
    /// Clear all ignored XP channels.
    #[option(name = "Clear All Channels", value = "clear")]
    Clear,
}

/// Level-role reward assignment strategy choices for `/config xp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum LevelRoleModeChoice {
    /// Assign only the highest unlocked tier role.
    #[option(name = "Highest Only", value = "highest_only")]
    HighestOnly,
    /// Keep all unlocked tier roles cumulatively.
    #[option(name = "Cumulative", value = "cumulative")]
    Cumulative,
}

impl From<LevelRoleModeChoice> for LevelRoleMode {
    fn from(choice: LevelRoleModeChoice) -> Self {
        match choice {
            LevelRoleModeChoice::HighestOnly => Self::HighestOnly,
            LevelRoleModeChoice::Cumulative => Self::Cumulative,
        }
    }
}

/// Level-role tier mutation action choices for `/config xp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandOption, CreateOption)]
pub enum RoleTierActionChoice {
    /// Add or update a level-role reward tier.
    #[option(name = "Add / Replace Tier", value = "add")]
    Add,
    /// Remove a matching level-role reward tier.
    #[option(name = "Remove Tier", value = "remove")]
    Remove,
}

/// `/config` slash command group (`view`, `thresholds`, `permissions`, `xp`, `retention`).
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "config",
    desc_localizations = "config_desc_localizations",
    default_permissions = "config_default_permissions",
    contexts = "guild"
)]
pub enum ConfigCommand {
    /// View current thresholds, permissions, XP, and retention settings
    #[command(name = "view")]
    View(ConfigViewCommand),
    /// Configure automatic warning escalation thresholds
    #[command(name = "thresholds")]
    Thresholds(ConfigThresholdsCommand),
    /// Configure per-capability role overrides
    #[command(name = "permissions")]
    Permissions(ConfigPermissionsCommand),
    /// Configure XP awards, cooldowns, ignored channels, and level-role rewards
    #[command(name = "xp")]
    Xp(ConfigXpCommand),
    /// Configure ticket retention, inactivity timers, and daily coin rewards
    #[command(name = "retention")]
    Retention(ConfigRetentionCommand),
}

/// `/config view` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "view",
    desc = "View current warning thresholds, permissions, XP, and retention settings"
)]
pub struct ConfigViewCommand {}

/// `/config thresholds` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "thresholds",
    desc = "Configure automatic warning thresholds (pass 0 to disable an optional threshold)"
)]
pub struct ConfigThresholdsCommand {
    /// Active warnings triggering auto-mute (0 to disable)
    #[command(min_value = 0, max_value = 100)]
    pub mute_at: Option<i64>,
    /// Auto-mute duration (e.g. 30m, 1h, 1d)
    #[command(min_length = 2, max_length = 32)]
    pub mute_duration: Option<String>,
    /// Active warnings triggering auto-kick (0 to disable)
    #[command(min_value = 0, max_value = 100)]
    pub kick_at: Option<i64>,
    /// Active warnings triggering auto-ban (0 to disable)
    #[command(min_value = 0, max_value = 100)]
    pub ban_at: Option<i64>,
}

/// `/config permissions` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "permissions",
    desc = "Add, remove, or clear explicit role overrides for a capability permission key"
)]
pub struct ConfigPermissionsCommand {
    /// Capability permission key to configure
    pub permission: PermissionKeyChoice,
    /// Action to apply (add, remove, or clear)
    pub action: PermissionActionChoice,
    /// Role to add or remove (required when action is add or remove)
    pub role: Option<Id<RoleMarker>>,
}

/// `/config xp` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "xp",
    desc = "Configure XP awards, anti-spam filters, channels, and level-role tiers"
)]
pub struct ConfigXpCommand {
    /// Enable or disable message XP awards
    pub enabled: Option<bool>,
    /// XP awarded per eligible message (1-10000)
    #[command(min_value = 1, max_value = 10_000)]
    pub xp_per_message: Option<i64>,
    /// Per-member cooldown in seconds between XP awards (0-86400)
    #[command(min_value = 0, max_value = 86_400)]
    pub cooldown_secs: Option<i64>,
    /// Minimum trimmed characters required to earn XP (0-500)
    #[command(min_value = 0, max_value = 500)]
    pub min_chars: Option<i64>,
    /// Base XP threshold for level 1 (1-1000000)
    #[command(min_value = 1, max_value = 1_000_000)]
    pub base_xp: Option<i64>,
    /// Channel for level-up announcements
    #[command(channel_types = "guild_text guild_announcement")]
    pub notify_channel: Option<Id<ChannelMarker>>,
    /// Set true to clear the level-up notification channel override
    pub clear_notify_channel: Option<bool>,
    /// Channel to add to or remove from XP ignore list
    #[command(channel_types = "guild_text guild_announcement")]
    pub ignored_channel: Option<Id<ChannelMarker>>,
    /// Action for the ignored channel (add, remove, or clear all)
    pub ignore_action: Option<IgnoredChannelActionChoice>,
    /// Level-role reward assignment mode
    pub mode: Option<LevelRoleModeChoice>,
    /// Level required for the level-role reward tier (1-1000)
    #[command(min_value = 1, max_value = 1_000)]
    pub level: Option<i64>,
    /// Role granted for the specified level tier
    pub role: Option<Id<RoleMarker>>,
    /// Action for the level-role tier (defaults to add)
    pub role_action: Option<RoleTierActionChoice>,
}

/// `/config retention` subcommand payload.
#[derive(Debug, Clone, CommandModel, CreateCommand)]
#[command(
    name = "retention",
    desc = "Configure ticket transcript retention, inactivity timers, and daily coin rewards"
)]
pub struct ConfigRetentionCommand {
    /// Ticket transcript retention window in days (1-3650)
    #[command(min_value = 1, max_value = 3_650)]
    pub transcript_days: Option<i64>,
    /// Hours of ticket inactivity before sending warning (1-720)
    #[command(min_value = 1, max_value = 720)]
    pub warn_hours: Option<i64>,
    /// Hours of ticket inactivity before auto-closing (2-1440)
    #[command(min_value = 2, max_value = 1_440)]
    pub close_hours: Option<i64>,
    /// Base coin reward for /economy daily (1-100000)
    #[command(min_value = 1, max_value = 100_000)]
    pub daily_coins: Option<i64>,
}

/// Builds the `/config` Twilight [`Command`] definition for startup registration.
#[must_use]
pub fn create_command() -> Command {
    ConfigCommand::create_command().into()
}

/// Executes `/config <view|thresholds|permissions|xp|retention>` and returns an
/// ephemeral Components V2 configuration dashboard.
///
/// # Errors
///
/// Returns [`DiscordError`] on guild-context absence, RBAC denial (`SetupPolicy`),
/// validation error, or storage failure.
pub async fn handle_interaction(
    interaction: &Interaction,
    data: &CommandData,
    cache: &DefaultInMemoryCache,
    deps: &BotDependencies,
) -> Result<InteractionResponse, DiscordError> {
    let tw_guild_id = interaction.guild_id.ok_or(DiscordError::GuildOnly)?;
    let guild_id = GuildId::new(tw_guild_id.get())?;
    let actor = extract_actor_authority(interaction, cache)?;

    let parsed = ConfigCommand::from_interaction(CommandInputData::from(data.clone()))
        .map_err(|err| DiscordError::ParseCommand(err.to_string()))?;

    let (config, notice, accent_color) = match parsed {
        ConfigCommand::View(_) => {
            let cfg = deps.guild_configs.authorize_view(&actor, guild_id).await?;
            (cfg, None, NEBULOSA_ACCENT_COLOR)
        }
        ConfigCommand::Thresholds(sub) => {
            let cfg = handle_thresholds(&actor, guild_id, &sub, deps).await?;
            (
                cfg,
                Some("Warning escalation thresholds updated.".to_owned()),
                NEBULOSA_SUCCESS_ACCENT_COLOR,
            )
        }
        ConfigCommand::Permissions(sub) => {
            let key: PermissionKey = sub.permission.into();
            let cfg = handle_permissions(&actor, guild_id, &sub, deps).await?;
            (
                cfg,
                Some(format!(
                    "Permission role overrides updated for `{}`.",
                    key.as_str()
                )),
                NEBULOSA_SUCCESS_ACCENT_COLOR,
            )
        }
        ConfigCommand::Xp(sub) => {
            deps.guild_configs.authorize_view(&actor, guild_id).await?;
            let patch = build_xp_patch(&sub)?;
            let cfg = deps
                .guild_configs
                .update_xp_config(&actor, guild_id, patch)
                .await?;
            (
                cfg,
                Some("XP awards and level-role settings updated.".to_owned()),
                NEBULOSA_SUCCESS_ACCENT_COLOR,
            )
        }
        ConfigCommand::Retention(sub) => {
            let cfg = handle_retention(&actor, guild_id, &sub, deps).await?;
            (
                cfg,
                Some("Ticket retention, inactivity timers, and daily reward updated.".to_owned()),
                NEBULOSA_SUCCESS_ACCENT_COLOR,
            )
        }
    };

    let guild_name = resolve_guild_name(cache, tw_guild_id);
    let components = build_config_dashboard_components(
        &config,
        &guild_name,
        notice.as_deref(),
        accent_color,
        &deps.translator,
    )?;
    v2_channel_response(components, true)
}

async fn handle_thresholds(
    actor: &nebulosa_domain::ActorAuthority,
    guild_id: GuildId,
    sub: &ConfigThresholdsCommand,
    deps: &BotDependencies,
) -> Result<GuildConfig, DiscordError> {
    deps.guild_configs.authorize_view(actor, guild_id).await?;
    let mute_at = parse_optional_threshold(sub.mute_at, "mute_at")?;
    let mute_duration_secs = sub
        .mute_duration
        .as_deref()
        .map(parse_duration_secs)
        .transpose()?;
    let kick_at = parse_optional_threshold(sub.kick_at, "kick_at")?;
    let ban_at = parse_optional_threshold(sub.ban_at, "ban_at")?;
    if mute_at == ThresholdChange::Unchanged
        && mute_duration_secs.is_none()
        && kick_at == ThresholdChange::Unchanged
        && ban_at == ThresholdChange::Unchanged
    {
        return Err(DiscordError::Validation(
            "specify at least one option (`mute_at`, `mute_duration`, `kick_at`, or `ban_at`)"
                .to_owned(),
        ));
    }
    Ok(deps
        .guild_configs
        .update_warn_thresholds(
            actor,
            guild_id,
            mute_at.into_arg(),
            mute_duration_secs,
            kick_at.into_arg(),
            ban_at.into_arg(),
        )
        .await?)
}

async fn handle_permissions(
    actor: &nebulosa_domain::ActorAuthority,
    guild_id: GuildId,
    sub: &ConfigPermissionsCommand,
    deps: &BotDependencies,
) -> Result<GuildConfig, DiscordError> {
    let key: PermissionKey = sub.permission.into();
    let (remove, clear_all) = match sub.action {
        PermissionActionChoice::Add => (false, false),
        PermissionActionChoice::Remove => (true, false),
        PermissionActionChoice::Clear => (false, true),
    };
    let role_id = sub.role.map(|id| RoleId::new(id.get())).transpose()?;
    Ok(deps
        .guild_configs
        .set_permission_role(actor, guild_id, key, role_id, remove, clear_all)
        .await?)
}

async fn handle_retention(
    actor: &nebulosa_domain::ActorAuthority,
    guild_id: GuildId,
    sub: &ConfigRetentionCommand,
    deps: &BotDependencies,
) -> Result<GuildConfig, DiscordError> {
    deps.guild_configs.authorize_view(actor, guild_id).await?;
    let warn_hours = parse_optional_u64(sub.warn_hours, "warn_hours")?;
    let close_hours = parse_optional_u64(sub.close_hours, "close_hours")?;
    let transcript_days = parse_optional_u32(sub.transcript_days, "transcript_days")?;
    let daily_coins = parse_optional_u64(sub.daily_coins, "daily_coins")?;
    if warn_hours.is_none()
        && close_hours.is_none()
        && transcript_days.is_none()
        && daily_coins.is_none()
    {
        return Err(DiscordError::Validation(
            "specify at least one option (`transcript_days`, `warn_hours`, `close_hours`, or `daily_coins`)"
                .to_owned(),
        ));
    }
    Ok(deps
        .guild_configs
        .update_ticket_settings(
            actor,
            guild_id,
            warn_hours,
            close_hours,
            transcript_days,
            daily_coins,
        )
        .await?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThresholdChange {
    Unchanged,
    Disable,
    Set(u32),
}

impl ThresholdChange {
    #[allow(clippy::option_option)]
    const fn into_arg(self) -> Option<Option<u32>> {
        match self {
            Self::Unchanged => None,
            Self::Disable => Some(None),
            Self::Set(n) => Some(Some(n)),
        }
    }
}

fn parse_optional_threshold(
    raw: Option<i64>,
    field: &str,
) -> Result<ThresholdChange, DiscordError> {
    let Some(value) = raw else {
        return Ok(ThresholdChange::Unchanged);
    };
    if value < 0 {
        return Err(DiscordError::Validation(format!(
            "`{field}` must be >= 0 (use 0 to disable)"
        )));
    }
    if value == 0 {
        return Ok(ThresholdChange::Disable);
    }
    let threshold = u32::try_from(value)
        .map_err(|_| DiscordError::Validation(format!("`{field}` is out of range")))?;
    Ok(ThresholdChange::Set(threshold))
}

fn parse_optional_u32(raw: Option<i64>, field: &str) -> Result<Option<u32>, DiscordError> {
    raw.map(|v| {
        u32::try_from(v)
            .map_err(|_| DiscordError::Validation(format!("`{field}` must be a positive integer")))
    })
    .transpose()
}

fn parse_optional_u64(raw: Option<i64>, field: &str) -> Result<Option<u64>, DiscordError> {
    raw.map(|v| {
        u64::try_from(v).map_err(|_| {
            DiscordError::Validation(format!("`{field}` must be a non-negative integer"))
        })
    })
    .transpose()
}

fn parse_optional_usize(raw: Option<i64>, field: &str) -> Result<Option<usize>, DiscordError> {
    raw.map(|v| {
        usize::try_from(v).map_err(|_| {
            DiscordError::Validation(format!("`{field}` must be a non-negative integer"))
        })
    })
    .transpose()
}

fn build_xp_patch(sub: &ConfigXpCommand) -> Result<UpdateXpConfigInput, DiscordError> {
    let xp_per_message = parse_optional_u32(sub.xp_per_message, "xp_per_message")?;
    let cooldown_secs = parse_optional_u64(sub.cooldown_secs, "cooldown_secs")?;
    let min_chars = parse_optional_usize(sub.min_chars, "min_chars")?;
    let base_xp = parse_optional_u64(sub.base_xp, "base_xp")?;

    let notify_channel = if sub.clear_notify_channel == Some(true) {
        if sub.notify_channel.is_some() {
            return Err(DiscordError::Validation(
                "cannot set `notify_channel` and `clear_notify_channel` at the same time"
                    .to_owned(),
            ));
        }
        Some(None)
    } else if let Some(ch) = sub.notify_channel {
        Some(Some(ChannelId::new(ch.get())?))
    } else {
        None
    };

    let (ignore_channel, clear_ignored_channels) = match (sub.ignored_channel, sub.ignore_action) {
        (None, Some(IgnoredChannelActionChoice::Clear)) => (None, true),
        (Some(_), Some(IgnoredChannelActionChoice::Clear)) => {
            return Err(DiscordError::Validation(
                "omit `ignored_channel` when `ignore_action` is `clear`".to_owned(),
            ));
        }
        (Some(ch), Some(IgnoredChannelActionChoice::Remove)) => {
            (Some((ChannelId::new(ch.get())?, false)), false)
        }
        (Some(ch), Some(IgnoredChannelActionChoice::Add) | None) => {
            (Some((ChannelId::new(ch.get())?, true)), false)
        }
        (None, Some(IgnoredChannelActionChoice::Add | IgnoredChannelActionChoice::Remove)) => {
            return Err(DiscordError::Validation(
                "`ignored_channel` is required when `ignore_action` is `add` or `remove`"
                    .to_owned(),
            ));
        }
        (None, None) => (None, false),
    };

    let level_role = match (sub.level, sub.role, sub.role_action) {
        (None, None, None) => None,
        (Some(lvl_raw), Some(role_raw), action) => {
            let level = u32::try_from(lvl_raw).map_err(|_| {
                DiscordError::Validation("`level` must be a positive integer".to_owned())
            })?;
            let role_id = RoleId::new(role_raw.get())?;
            let add = !matches!(action, Some(RoleTierActionChoice::Remove));
            Some((level, role_id, add))
        }
        _ => {
            return Err(DiscordError::Validation(
                "both `level` and `role` are required to add or remove a level-role tier"
                    .to_owned(),
            ));
        }
    };

    let patch = UpdateXpConfigInput {
        enabled: sub.enabled,
        xp_per_message,
        cooldown_secs,
        min_chars,
        base_xp,
        notify_channel,
        ignore_channel,
        clear_ignored_channels,
        level_role_mode: sub.mode.map(Into::into),
        level_role,
    };

    if patch == UpdateXpConfigInput::default() {
        return Err(DiscordError::Validation(
            "specify at least one XP setting to update".to_owned(),
        ));
    }

    Ok(patch)
}

/// Renders a validated Components V2 configuration summary dashboard for `config`.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if Components V2 validation limits are exceeded.
pub fn build_config_dashboard_components(
    config: &GuildConfig,
    guild_name: &str,
    notice: Option<&str>,
    accent_color: u32,
    translator: &Translator,
) -> Result<Vec<Component>, DiscordError> {
    let loc = config.locale;
    let enabled_label = tr(translator, loc, "setup-status-enabled", None, "Enabled");
    let disabled_label = tr(translator, loc, "setup-status-disabled", None, "Disabled");
    let unset_label = tr(translator, loc, "setup-status-unset", None, "Not set");

    let header = match notice {
        Some(msg) => format!("## ⚙️ Guild Configuration · {guild_name}\n✅ {msg}"),
        None => format!(
            "## ⚙️ Guild Configuration · {guild_name}\nUse `/config thresholds`, `/config permissions`, `/config xp`, or `/config retention` to update settings."
        ),
    };

    let thresholds_and_retention = format_thresholds_and_retention(config, &disabled_label);
    let xp_block = format_xp_summary(config, &enabled_label, &disabled_label, &unset_label);
    let permissions_block = format_permissions_summary(config, &unset_label);

    let container = ContainerBuilder::new()
        .accent_color(Some(accent_color))
        .component(TextDisplayBuilder::new(truncate_chars(&header, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(true)
                .build(),
        )
        .component(
            TextDisplayBuilder::new(truncate_chars(&thresholds_and_retention, 2_000)).build(),
        )
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(false)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&xp_block, 2_000)).build())
        .component(
            SeparatorBuilder::new()
                .spacing(SeparatorSpacingSize::Small)
                .divider(false)
                .build(),
        )
        .component(TextDisplayBuilder::new(truncate_chars(&permissions_block, 2_000)).build())
        .build();

    let components = vec![Component::Container(container)];
    validate_v2_components(&components)?;
    Ok(components)
}

fn format_thresholds_and_retention(config: &GuildConfig, disabled_label: &str) -> String {
    let format_threshold = |val: Option<u32>| -> String {
        val.map_or_else(
            || disabled_label.to_owned(),
            |count| format!("{count} warns"),
        )
    };
    let warn_hours = config.tickets.warn_inactive_secs / SECONDS_PER_HOUR;
    let close_hours = config.tickets.close_inactive_secs / SECONDS_PER_HOUR;

    let mut out = String::new();
    let _ = writeln!(out, "**Warn Thresholds & Retention**");
    let _ = writeln!(
        out,
        "• **Auto-Mute:** {} ({}) | **Auto-Kick:** {} | **Auto-Ban:** {}",
        format_threshold(config.warn_thresholds.mute_at),
        format_duration_human(config.warn_thresholds.mute_duration_secs),
        format_threshold(config.warn_thresholds.kick_at),
        format_threshold(config.warn_thresholds.ban_at),
    );
    let _ = write!(
        out,
        "• **Ticket Timers:** warn at **{}h**, auto-close at **{}h** | **Retention:** **{}d** | **Daily Base:** **{} coins**",
        warn_hours, close_hours, config.tickets.retention_days, config.daily_base_coins,
    );
    out
}

fn format_xp_summary(
    config: &GuildConfig,
    enabled_label: &str,
    disabled_label: &str,
    unset_label: &str,
) -> String {
    let status = if config.xp.enabled {
        enabled_label
    } else {
        disabled_label
    };
    let notify = config
        .xp
        .notify_channel_id
        .map_or_else(|| unset_label.to_owned(), |id| format!("<#{id}>"));
    let ignored = if config.xp.ignored_channels.is_empty() {
        "None".to_owned()
    } else {
        config
            .xp
            .ignored_channels
            .iter()
            .map(|id| format!("<#{id}>"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mode = match config.xp.level_role_mode {
        LevelRoleMode::HighestOnly => "Highest Only",
        LevelRoleMode::Cumulative => "Cumulative",
    };
    let tiers = if config.xp.level_roles.is_empty() {
        "None".to_owned()
    } else {
        config
            .xp
            .level_roles
            .iter()
            .map(|tier| format!("Lv {} → <@&{}>", tier.level, tier.role_id))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut out = String::new();
    let _ = writeln!(out, "**XP & Level Rewards**");
    let _ = writeln!(
        out,
        "• **Status:** {status} | **Per Msg:** {} XP | **Cooldown:** {}s | **Min Chars:** {} | **Base XP:** {}",
        config.xp.xp_per_message, config.xp.cooldown_secs, config.xp.min_chars, config.xp.base_xp,
    );
    let _ = writeln!(
        out,
        "• **Notify Channel:** {notify} | **Ignored:** {ignored}"
    );
    let _ = write!(out, "• **Role Mode:** {mode} | **Tiers:** {tiers}");
    out
}

fn format_permissions_summary(config: &GuildConfig, unset_label: &str) -> String {
    let mod_fallback = config
        .moderator_role_id
        .map_or_else(|| unset_label.to_owned(), |id| format!("<@&{id}>"));

    let mut out = String::new();
    let _ = writeln!(
        out,
        "**Permission Overrides** (Moderator Fallback: {mod_fallback})"
    );
    for (idx, key) in PermissionKey::ALL.iter().enumerate() {
        let value = match config.permission_roles.get(key) {
            Some(roles) if !roles.is_empty() => roles
                .iter()
                .map(|r| format!("<@&{r}>"))
                .collect::<Vec<_>>()
                .join(", "),
            _ if key.is_moderation() => match config.moderator_role_id {
                Some(mod_role) => format!("Fallback (<@&{mod_role}>)"),
                None => "Admin only".to_owned(),
            },
            _ => "Admin only".to_owned(),
        };
        if idx + 1 == PermissionKey::ALL.len() {
            let _ = write!(out, "• `{}`: {value}", key.as_str());
        } else {
            let _ = writeln!(out, "• `{}`: {value}", key.as_str());
        }
    }
    out
}
