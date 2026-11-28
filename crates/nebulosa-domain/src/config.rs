//! Guild-scoped configuration models and pure validation rules.

use std::collections::{BTreeMap, BTreeSet};

use crate::rbac::{PermissionKey, SetupPolicy};
use crate::{ChannelId, DomainError, GuildId, Locale, RoleId};

/// Automatic moderation action triggered when a member hits a warning threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarnEscalation {
    /// Apply a Discord timeout/mute for `duration_secs`.
    Mute {
        /// Mute duration in seconds.
        duration_secs: u64,
    },
    /// Kick the member from the guild.
    Kick,
    /// Ban the member from the guild.
    Ban,
}

/// Configurable warning thresholds evaluated with `>=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WarnThresholds {
    /// Active warning count that triggers automatic mute (default `3`).
    pub mute_at: Option<u32>,
    /// Automatic mute duration in seconds (default `3600` = 1h).
    pub mute_duration_secs: u64,
    /// Active warning count that triggers automatic kick (default `5`).
    pub kick_at: Option<u32>,
    /// Optional active warning count that triggers automatic ban.
    pub ban_at: Option<u32>,
}

impl Default for WarnThresholds {
    fn default() -> Self {
        Self {
            mute_at: Some(3),
            mute_duration_secs: 3600,
            kick_at: Some(5),
            ban_at: None,
        }
    }
}

impl WarnThresholds {
    /// Validates threshold ordering and non-zero durations.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if thresholds are zero, out of order,
    /// or `mute_duration_secs` is zero when `mute_at` is enabled.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.mute_at == Some(0) || self.kick_at == Some(0) || self.ban_at == Some(0) {
            return Err(DomainError::Validation(
                "warning thresholds must be >= 1".to_owned(),
            ));
        }
        if self.mute_at.is_some() && self.mute_duration_secs == 0 {
            return Err(DomainError::Validation(
                "mute_duration_secs must be > 0 when mute_at is enabled".to_owned(),
            ));
        }
        if let (Some(m), Some(k)) = (self.mute_at, self.kick_at)
            && k <= m
        {
            return Err(DomainError::Validation(
                "kick_at threshold must be strictly greater than mute_at".to_owned(),
            ));
        }
        if let (Some(k), Some(b)) = (self.kick_at, self.ban_at)
            && b <= k
        {
            return Err(DomainError::Validation(
                "ban_at threshold must be strictly greater than kick_at".to_owned(),
            ));
        }
        if let (Some(m), Some(b)) = (self.mute_at, self.ban_at)
            && b <= m
        {
            return Err(DomainError::Validation(
                "ban_at threshold must be strictly greater than mute_at".to_owned(),
            ));
        }
        Ok(())
    }

    /// Evaluates the highest applicable escalation for `active_warns` using `>=`.
    #[must_use]
    pub const fn evaluate(&self, active_warns: u32) -> Option<WarnEscalation> {
        if let Some(ban_at) = self.ban_at
            && active_warns >= ban_at
        {
            return Some(WarnEscalation::Ban);
        }
        if let Some(kick_at) = self.kick_at
            && active_warns >= kick_at
        {
            return Some(WarnEscalation::Kick);
        }
        if let Some(mute_at) = self.mute_at
            && active_warns >= mute_at
        {
            return Some(WarnEscalation::Mute {
                duration_secs: self.mute_duration_secs,
            });
        }
        None
    }
}

/// Mode controlling how level reward roles are assigned on level-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LevelRoleMode {
    /// Keep only the role matching the highest unlocked tier (default).
    #[default]
    HighestOnly,
    /// Keep all unlocked tier roles cumulatively.
    Cumulative,
}

/// Role reward unlocked at a specific level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelRoleTier {
    /// Minimum level required.
    pub level: u32,
    /// Role granted for reaching this tier.
    pub role_id: RoleId,
}

/// XP gain, anti-spam filtering, and level curve configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XpConfig {
    /// Whether message XP awards are active.
    pub enabled: bool,
    /// XP granted per eligible message (default `10`).
    pub xp_per_message: u32,
    /// Per-member cooldown in seconds between XP awards (default `60`).
    pub cooldown_secs: u64,
    /// Minimum trimmed character length required to earn XP (default `0` so passive XP
    /// works out of the box without privileged `Intents::MESSAGE_CONTENT`; increase via
    /// `/config xp` only when content inspection is enabled).
    pub min_chars: usize,
    /// Channels excluded from earning XP.
    pub ignored_channels: BTreeSet<ChannelId>,
    /// Base XP threshold for level 1 (default `100`).
    pub base_xp: u64,
    /// Notification channel override for level-up announcements.
    pub notify_channel_id: Option<ChannelId>,
    /// Level-up role assignment strategy.
    pub level_role_mode: LevelRoleMode,
    /// Configured level-role tiers.
    pub level_roles: Vec<LevelRoleTier>,
}

impl Default for XpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            xp_per_message: 10,
            cooldown_secs: 60,
            min_chars: 0,
            ignored_channels: BTreeSet::new(),
            base_xp: 100,
            notify_channel_id: None,
            level_role_mode: LevelRoleMode::HighestOnly,
            level_roles: Vec::new(),
        }
    }
}

impl XpConfig {
    /// Determines whether a message should earn XP given anti-spam and channel rules.
    #[must_use]
    pub fn is_message_eligible(
        &self,
        content: &str,
        channel_id: ChannelId,
        is_bot: bool,
        elapsed_since_last_xp_secs: Option<u64>,
    ) -> bool {
        if !self.enabled || is_bot || self.ignored_channels.contains(&channel_id) {
            return false;
        }
        if content.trim().chars().count() < self.min_chars {
            return false;
        }
        if let Some(elapsed) = elapsed_since_last_xp_secs
            && elapsed < self.cooldown_secs
        {
            return false;
        }
        true
    }

    /// Selects the target role IDs for `level` according to [`LevelRoleMode`].
    #[must_use]
    pub fn roles_for_level(&self, level: u32) -> Vec<RoleId> {
        let mut unlocked: Vec<LevelRoleTier> = self
            .level_roles
            .iter()
            .copied()
            .filter(|tier| tier.level <= level)
            .collect();
        unlocked.sort_by_key(|tier| tier.level);

        match self.level_role_mode {
            LevelRoleMode::HighestOnly => {
                unlocked.last().map(|t| vec![t.role_id]).unwrap_or_default()
            }
            LevelRoleMode::Cumulative => {
                let mut seen = BTreeSet::new();
                unlocked
                    .into_iter()
                    .filter_map(|t| seen.insert(t.role_id).then_some(t.role_id))
                    .collect()
            }
        }
    }
}

/// Support ticket lifecycle and retention settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketConfig {
    /// Seconds of inactivity before sending a warning (`36h` = `129_600`).
    pub warn_inactive_secs: u64,
    /// Seconds of inactivity before auto-closing (`48h` = `172_800`).
    pub close_inactive_secs: u64,
    /// Maximum custom intake fields per category (`<= 3`).
    pub max_custom_fields: u8,
    /// Transcript retention window in days (`90`).
    pub retention_days: u32,
}

impl Default for TicketConfig {
    fn default() -> Self {
        Self {
            warn_inactive_secs: 36 * 3600,
            close_inactive_secs: 48 * 3600,
            max_custom_fields: 3,
            retention_days: 90,
        }
    }
}

impl TicketConfig {
    /// Validates ticket timing and Discord modal bounds.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `max_custom_fields` is `0` or `> 3`,
    /// `warn_inactive_secs >= close_inactive_secs`, or `retention_days == 0`.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.max_custom_fields == 0 || self.max_custom_fields > 3 {
            return Err(DomainError::Validation(
                "max_custom_fields must be between 1 and 3".to_owned(),
            ));
        }
        if self.warn_inactive_secs == 0 || self.warn_inactive_secs >= self.close_inactive_secs {
            return Err(DomainError::Validation(
                "warn_inactive_secs must be positive and strictly less than close_inactive_secs"
                    .to_owned(),
            ));
        }
        if self.retention_days == 0 {
            return Err(DomainError::Validation(
                "retention_days must be >= 1".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Greeting module delivery mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GreetingMode {
    /// Render an animated/static visual card with Components V2 fallback (default).
    #[default]
    Card,
    /// Send a Components V2 text message.
    Text,
}

/// Welcome or goodbye channel configuration.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GreetingConfig {
    /// Whether the greeting flow is active.
    pub enabled: bool,
    /// Target channel for greeting dispatch.
    pub channel_id: Option<ChannelId>,
    /// Visual card or text-only delivery mode.
    pub mode: GreetingMode,
    /// Optional custom message template.
    pub custom_message: Option<String>,
}

/// Authoritative per-guild configuration stored locally and mirrored to Supabase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuildConfig {
    /// Guild identifier scoping all configuration.
    pub guild_id: GuildId,
    /// Active server locale.
    pub locale: Locale,
    /// Who can invoke guild setup commands.
    pub setup_policy: SetupPolicy,
    /// Fallback moderator role for `moderation.*` keys.
    pub moderator_role_id: Option<RoleId>,
    /// Explicit per-key role overrides.
    pub permission_roles: BTreeMap<PermissionKey, Vec<RoleId>>,
    /// Channel for structured guild audit logs.
    pub audit_log_channel_id: Option<ChannelId>,
    /// Automatic warning escalation thresholds.
    pub warn_thresholds: WarnThresholds,
    /// XP and level-role configuration.
    pub xp: XpConfig,
    /// Ticket lifecycle configuration.
    pub tickets: TicketConfig,
    /// Welcome greeting settings.
    pub welcome: GreetingConfig,
    /// Goodbye greeting settings.
    pub goodbye: GreetingConfig,
    /// Daily claim base reward in coins.
    pub daily_base_coins: u64,
}

impl GuildConfig {
    /// Creates a new [`GuildConfig`] with production defaults for `guild_id`.
    #[must_use]
    pub fn new(guild_id: GuildId) -> Self {
        Self {
            guild_id,
            locale: Locale::default(),
            setup_policy: SetupPolicy::default(),
            moderator_role_id: None,
            permission_roles: BTreeMap::new(),
            audit_log_channel_id: None,
            warn_thresholds: WarnThresholds::default(),
            xp: XpConfig::default(),
            tickets: TicketConfig::default(),
            welcome: GreetingConfig::default(),
            goodbye: GreetingConfig::default(),
            daily_base_coins: 100,
        }
    }

    /// Validates all nested configuration invariants.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] when any nested config is invalid.
    pub fn validate(&self) -> Result<(), DomainError> {
        self.warn_thresholds.validate()?;
        self.tickets.validate()?;
        if self.daily_base_coins == 0 {
            return Err(DomainError::Validation(
                "daily_base_coins must be >= 1".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warn_thresholds_evaluate_with_greater_or_equal() -> Result<(), DomainError> {
        let thresholds = WarnThresholds::default();
        thresholds.validate()?;
        assert_eq!(thresholds.evaluate(2), None);
        assert_eq!(
            thresholds.evaluate(3),
            Some(WarnEscalation::Mute {
                duration_secs: 3600
            })
        );
        assert_eq!(
            thresholds.evaluate(4),
            Some(WarnEscalation::Mute {
                duration_secs: 3600
            })
        );
        assert_eq!(thresholds.evaluate(5), Some(WarnEscalation::Kick));
        assert_eq!(thresholds.evaluate(7), Some(WarnEscalation::Kick));

        let with_ban = WarnThresholds {
            ban_at: Some(7),
            ..thresholds
        };
        with_ban.validate()?;
        assert_eq!(with_ban.evaluate(7), Some(WarnEscalation::Ban));

        let bad_order = WarnThresholds {
            kick_at: Some(3),
            ..thresholds
        };
        assert!(bad_order.validate().is_err());
        Ok(())
    }

    #[test]
    fn xp_filters_and_level_role_modes_work() -> Result<(), DomainError> {
        let ignored = ChannelId::new(10)?;
        let active = ChannelId::new(11)?;
        let r5 = RoleId::new(50)?;
        let r10 = RoleId::new(60)?;
        let mut xp = XpConfig::default();
        assert!(xp.is_message_eligible("", active, false, None));
        xp.min_chars = 3;
        xp.ignored_channels.insert(ignored);
        xp.level_roles = vec![
            LevelRoleTier {
                level: 10,
                role_id: r10,
            },
            LevelRoleTier {
                level: 5,
                role_id: r5,
            },
        ];

        assert!(!xp.is_message_eligible("hi", active, false, None));
        assert!(!xp.is_message_eligible("   ab   ", active, false, None));
        assert!(!xp.is_message_eligible("hello world", ignored, false, None));
        assert!(!xp.is_message_eligible("hello world", active, true, None));
        assert!(!xp.is_message_eligible("hello world", active, false, Some(59)));
        assert!(xp.is_message_eligible("hello world", active, false, Some(60)));
        assert!(xp.is_message_eligible("hello world", active, false, None));

        assert_eq!(xp.roles_for_level(10), vec![r10]);
        xp.level_role_mode = LevelRoleMode::Cumulative;
        assert_eq!(xp.roles_for_level(10), vec![r5, r10]);
        Ok(())
    }

    #[test]
    fn ticket_config_defaults_and_bounds_hold() -> Result<(), DomainError> {
        let cfg = TicketConfig::default();
        assert_eq!(cfg.warn_inactive_secs, 36 * 3600);
        assert_eq!(cfg.close_inactive_secs, 48 * 3600);
        assert_eq!(cfg.max_custom_fields, 3);
        assert_eq!(cfg.retention_days, 90);
        cfg.validate()?;

        let too_many_fields = TicketConfig {
            max_custom_fields: 4,
            ..cfg
        };
        assert!(too_many_fields.validate().is_err());

        let bad_timers = TicketConfig {
            warn_inactive_secs: 48 * 3600,
            close_inactive_secs: 48 * 3600,
            ..cfg
        };
        assert!(bad_timers.validate().is_err());

        let guild_cfg = GuildConfig::new(GuildId::new(42)?);
        guild_cfg.validate()?;
        Ok(())
    }
}
