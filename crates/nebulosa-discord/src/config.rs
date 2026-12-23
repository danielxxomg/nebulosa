//! Facade configuration and injected service dependencies for the Discord bot runtime.
//!
//! Keeps `nebulosa-cli` cleanly decoupled from `twilight-*` types.

use std::fmt;
use std::num::NonZeroU64;
use std::sync::Arc;

use nebulosa_app::{
    AuditLogRepo, CardDeliveryPort, CardRenderPort, DiscordGatewayPort, EconomyRepo,
    GuildConfigService, HelpCatalog, ModerationRepo, NebulosaCaches, StoragePort,
    TicketChannelPort, TicketRepo, TranscriptStore, Translator,
};
use nebulosa_domain::{GuildId, Locale};

/// Runtime configuration required to boot the Nebulosa Discord gateway and sync commands.
#[derive(Clone)]
pub struct DiscordRuntimeConfig {
    /// Bot token (redacted in `Debug`).
    pub token: String,
    /// Discord application snowflake ID.
    pub application_id: NonZeroU64,
    /// Optional development guild ID for instant guild-scoped command sync.
    pub dev_guild_id: Option<GuildId>,
    /// Fallback locale used outside guilds (for example DM `/help`).
    pub default_locale: Locale,
}

impl fmt::Debug for DiscordRuntimeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscordRuntimeConfig")
            .field("token", &"[REDACTED]")
            .field("application_id", &self.application_id)
            .field("dev_guild_id", &self.dev_guild_id)
            .field("default_locale", &self.default_locale)
            .finish()
    }
}

/// Application ports and caches injected into Discord slash-command and gateway handlers.
#[derive(Clone)]
pub struct BotDependencies {
    /// Guild configuration use-case service (L1 cache + Turso/Outbox persistence).
    pub guild_configs: Arc<GuildConfigService>,
    /// Help command catalog covering all 7 vertical modules.
    pub help_catalog: Arc<HelpCatalog>,
    /// 4-locale Fluent translator (`es`, `en`, `ja`, `zh-CN`).
    pub translator: Arc<Translator>,
    /// Shared L1 Moka caches.
    pub caches: NebulosaCaches,
    /// Storage backend telemetry port.
    pub storage: Arc<dyn StoragePort>,
    /// Card rendering capability & pipeline port.
    pub renderer: Arc<dyn CardRenderPort>,
    /// Optional moderation infractions repository port.
    pub moderation_repo: Option<Arc<dyn ModerationRepo>>,
    /// Optional support ticket lifecycle & categories repository port.
    pub ticket_repo: Option<Arc<dyn TicketRepo>>,
    /// Optional gzip-compressed ticket transcript archive store.
    pub transcripts: Option<Arc<dyn TranscriptStore>>,
    /// Optional member economy, XP & leaderboard repository port.
    pub economy_repo: Option<Arc<dyn EconomyRepo>>,
    /// Optional structured guild audit log repository port.
    pub audit_repo: Option<Arc<dyn AuditLogRepo>>,
    /// Optional Discord REST gateway outbound port (DMs, timeouts, bans, role sync).
    pub gateway: Option<Arc<dyn DiscordGatewayPort>>,
    /// Optional rich Components V2 card and file delivery port.
    pub card_delivery: Option<Arc<dyn CardDeliveryPort>>,
    /// Optional ticket channel creation, lock/unlock, and message archival port.
    pub channel_admin: Option<Arc<dyn TicketChannelPort>>,
    /// Optional concrete Twilight REST adapter for multi-channel V2 posting and cold-cache lookups.
    pub rest: Option<Arc<crate::TwilightRestAdapter>>,
}

impl BotDependencies {
    /// Creates [`BotDependencies`] with required core services and optional vertical ports unset.
    #[must_use]
    pub fn new(
        guild_configs: Arc<GuildConfigService>,
        help_catalog: Arc<HelpCatalog>,
        translator: Arc<Translator>,
        caches: NebulosaCaches,
        storage: Arc<dyn StoragePort>,
        renderer: Arc<dyn CardRenderPort>,
    ) -> Self {
        Self {
            guild_configs,
            help_catalog,
            translator,
            caches,
            storage,
            renderer,
            moderation_repo: None,
            ticket_repo: None,
            transcripts: None,
            economy_repo: None,
            audit_repo: None,
            gateway: None,
            card_delivery: None,
            channel_admin: None,
            rest: None,
        }
    }

    /// Attaches the [`ModerationRepo`] port.
    #[must_use]
    pub fn with_moderation_repo(mut self, repo: Arc<dyn ModerationRepo>) -> Self {
        self.moderation_repo = Some(repo);
        self
    }

    /// Attaches the [`TicketRepo`] port.
    #[must_use]
    pub fn with_ticket_repo(mut self, repo: Arc<dyn TicketRepo>) -> Self {
        self.ticket_repo = Some(repo);
        self
    }

    /// Attaches the [`TranscriptStore`] port.
    #[must_use]
    pub fn with_transcripts(mut self, store: Arc<dyn TranscriptStore>) -> Self {
        self.transcripts = Some(store);
        self
    }

    /// Attaches the [`EconomyRepo`] port.
    #[must_use]
    pub fn with_economy_repo(mut self, repo: Arc<dyn EconomyRepo>) -> Self {
        self.economy_repo = Some(repo);
        self
    }

    /// Attaches the [`AuditLogRepo`] port.
    #[must_use]
    pub fn with_audit_repo(mut self, repo: Arc<dyn AuditLogRepo>) -> Self {
        self.audit_repo = Some(repo);
        self
    }

    /// Attaches the [`DiscordGatewayPort`] outbound REST port.
    #[must_use]
    pub fn with_gateway(mut self, gateway: Arc<dyn DiscordGatewayPort>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// Attaches the [`CardDeliveryPort`] outbound REST port.
    #[must_use]
    pub fn with_card_delivery(mut self, card_delivery: Arc<dyn CardDeliveryPort>) -> Self {
        self.card_delivery = Some(card_delivery);
        self
    }

    /// Attaches the [`TicketChannelPort`] outbound REST port.
    #[must_use]
    pub fn with_channel_admin(mut self, channel_admin: Arc<dyn TicketChannelPort>) -> Self {
        self.channel_admin = Some(channel_admin);
        self
    }

    /// Attaches the concrete [`crate::TwilightRestAdapter`] for multi-channel V2 posting
    /// and cold-cache moderation hierarchy verification.
    #[must_use]
    pub fn with_rest(mut self, rest: Arc<crate::TwilightRestAdapter>) -> Self {
        self.rest = Some(rest);
        self
    }
}

impl fmt::Debug for BotDependencies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BotDependencies")
            .field("storage_backend", &self.storage.backend_name())
            .field("supports_webp", &self.renderer.supports_animated_webp())
            .field("caches", &self.caches)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_config_redacts_token_in_debug() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = DiscordRuntimeConfig {
            token: "super-secret-discord-token".to_owned(),
            application_id: NonZeroU64::new(123_456_789).ok_or("non-zero")?,
            dev_guild_id: None,
            default_locale: Locale::Es,
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-discord-token"));
        assert!(rendered.contains("[REDACTED]"));
        Ok(())
    }
}
