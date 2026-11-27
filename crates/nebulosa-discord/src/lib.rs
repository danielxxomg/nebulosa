//! Discord Gateway, HTTP, minimal cache, and Components V2 adapter (`twilight 0.18`).

use thiserror::Error;
use twilight_cache_inmemory::{DefaultInMemoryCache, ResourceType};
use twilight_model::channel::message::Component;
use twilight_util::builder::message::{ContainerBuilder, TextDisplayBuilder};
use twilight_validate::component::component_v2;

/// Primary cosmic-violet accent color (`#9B5DE5`).
pub const NEBULOSA_ACCENT_COLOR: u32 = 0x009B_5DE5;

/// Discord adapter errors.
#[derive(Debug, Error)]
pub enum DiscordError {
    /// Components V2 payload failed Twilight validation.
    #[error("component validation error: {0}")]
    Validation(String),
}

/// Installs the `ring` crypto provider for `rustls` once at process startup.
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Builds a memory-bounded [`DefaultInMemoryCache`] with only required Discord resources.
#[must_use]
pub fn default_cache() -> DefaultInMemoryCache {
    DefaultInMemoryCache::builder()
        .resource_types(
            ResourceType::GUILD
                | ResourceType::CHANNEL
                | ResourceType::ROLE
                | ResourceType::MEMBER
                | ResourceType::USER_CURRENT
                | ResourceType::VOICE_STATE,
        )
        .message_cache_size(0)
        .build()
}

/// Builds and validates a minimal Components V2 status container.
///
/// # Errors
///
/// Returns [`DiscordError::Validation`] if the built components exceed Discord V2 limits.
pub fn build_v2_status_components(title: &str, body: &str) -> Result<Vec<Component>, DiscordError> {
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(format!("## {title}")).build())
        .component(TextDisplayBuilder::new(body).build())
        .build();
    let components = vec![Component::Container(container)];
    for component in &components {
        component_v2(component).map_err(|err| DiscordError::Validation(err.to_string()))?;
    }
    Ok(components)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_status_container_passes_twilight_validation() -> Result<(), DiscordError> {
        install_tls_provider();
        let _cache = default_cache();
        let components = build_v2_status_components("Nebulosa", "Ready")?;
        assert_eq!(components.len(), 1);
        Ok(())
    }
}
