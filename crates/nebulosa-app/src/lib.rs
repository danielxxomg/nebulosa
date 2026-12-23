//! Application use cases, outbound ports, L1 caching, and Fluent i18n setup.

pub mod audit;
pub mod cache;
pub mod config_service;
pub mod economy_fun;
pub mod greetings;
pub mod help;
pub mod i18n;
pub mod ids;
pub mod moderation;
pub mod ports;
pub mod tickets;

use moka::future::Cache;
use nebulosa_domain::{DomainError, GuildId, Locale};
use thiserror::Error;

pub use cache::NebulosaCaches;
pub use config_service::GuildConfigService;
pub use fluent::{FluentArgs, FluentValue};
pub use help::{CommandAvailability, HelpCatalog, HelpEntry, HelpModule, LocalizedText};
pub use i18n::{Translator, build_fluent_bundle};
pub use ids::next_monotonic_id;
pub use ports::{
    ArchivedAttachment, ArchivedMessage, AuditLogEntry, AuditLogRepo, BoxFuture, CardDeliveryPort,
    CardFormat, CardKind, CardRenderPort, CardRenderRequest, ClockPort, CreateTicketChannelParams,
    DiscordGatewayPort, EconomyRepo, GuildConfigRepo, ModerationRepo, OutboxRepo, RenderedCard,
    RendererPort, StoragePort, SystemClock, TicketChannelPort, TicketRepo, TranscriptStore,
};

/// Application-layer boundary errors across use cases and driven ports.
#[derive(Debug, Error)]
pub enum AppError {
    /// Propagated pure domain validation failure.
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// Localization parsing or formatting error.
    #[error("i18n error: {0}")]
    I18n(String),
    /// Persistence port failure.
    #[error("storage error: {0}")]
    Storage(String),
    /// Discord gateway or REST failure.
    #[error("discord error: {0}")]
    Discord(String),
    /// Rendering port failure.
    #[error("render error: {0}")]
    Render(String),
}

/// Creates a bounded L1 `moka` cache mapping guilds to their active [`Locale`].
#[must_use]
pub fn new_guild_locale_cache(max_capacity: u64) -> Cache<GuildId, Locale> {
    Cache::new(max_capacity)
}
