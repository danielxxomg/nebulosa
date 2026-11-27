//! Pure domain primitives, identifiers, RBAC, configurations, and business invariants.

pub mod config;
pub mod economy;
pub mod i18n;
pub mod ids;
pub mod moderation;
pub mod outbox;
pub mod rbac;
pub mod tickets;

use thiserror::Error;

pub use config::{
    GreetingConfig, GreetingMode, GuildConfig, LevelRoleMode, LevelRoleTier, TicketConfig,
    WarnEscalation, WarnThresholds, XpConfig,
};
pub use economy::{
    BananaRoll, BananaVariant, DAILY_COOLDOWN_MS, DAILY_GRACE_WINDOW_MS, DailyClaimResult,
    LeaderboardEntry, LeaderboardKey, LeaderboardSort, MAX_STREAK_BONUS_DAYS, MemberEconomy,
    compare_leaderboard_entries, compute_rank, evaluate_level_from_xp, sort_leaderboard,
    xp_progress_percent, xp_required_for_level,
};
pub use i18n::Locale;
pub use ids::{CategoryId, ChannelId, GuildId, InfractionId, MessageId, RoleId, TicketId, UserId};
pub use moderation::{
    Infraction, InfractionKind, active_warn_count, deactivate_active_bans,
    deactivate_active_by_kinds, deactivate_active_mutes, deactivate_latest_active_warn,
};
pub use outbox::{OutboxEntity, OutboxOp, OutboxRecord};
pub use rbac::{
    ActorAuthority, ModerationTarget, PermissionKey, SetupPolicy, authorize_permission,
    authorize_setup, validate_moderation_target,
};
pub use tickets::{
    CustomFieldDef, CustomFieldStyle, InactivityStatus, MAX_CUSTOM_FIELDS, MAX_NOTES_PER_TICKET,
    MAX_SUBTICKET_DEPTH, ScheduledClose, Ticket, TicketCategory, TicketNote, TicketStatus,
};

/// Pure domain validation and invariant failures.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DomainError {
    /// Requested locale is outside the 4 supported product languages.
    #[error("unsupported locale: {0}")]
    UnsupportedLocale(String),
    /// A Discord or domain snowflake ID was zero or otherwise invalid.
    #[error("invalid {kind} snowflake: must be non-zero")]
    InvalidSnowflake {
        /// Identifier kind (`guild`, `user`, `channel`, `role`, `message`, `category`, `ticket`, or `infraction`).
        kind: &'static str,
    },
    /// Caller lacks the required domain permission key.
    #[error("permission denied: {0}")]
    PermissionDenied(&'static str),
    /// Generic domain rule violation.
    #[error("validation error: {0}")]
    Validation(String),
}
