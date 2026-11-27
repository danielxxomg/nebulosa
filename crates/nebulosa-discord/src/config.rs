//! Facade configuration and injected service dependencies for the Discord bot runtime.
//!
//! Keeps `nebulosa-cli` cleanly decoupled from `twilight-*` types.

use std::fmt;
use std::num::NonZeroU64;
use std::sync::Arc;

use nebulosa_app::{
    CardRenderPort, GuildConfigService, HelpCatalog, NebulosaCaches, StoragePort, Translator,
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
