//! Discord Gateway, HTTP, minimal cache, RBAC, and Components V2 adapter (`twilight 0.18`).

pub mod audit_pipeline;
pub mod commands;
pub mod components;
pub mod config;
pub mod error;
pub mod gateway;
pub mod http_adapter;
pub mod rbac;

pub use commands::registered_commands;
pub use components::{
    NEBULOSA_ACCENT_COLOR, NEBULOSA_ERROR_ACCENT_COLOR, NEBULOSA_ORCHID_COLOR,
    NEBULOSA_SUCCESS_ACCENT_COLOR, NEBULOSA_WARN_ACCENT_COLOR, build_stale_component_response,
    build_v2_card_attachment_components, build_v2_file_attachment_components,
    build_v2_status_components, validate_v2_components,
};
pub use config::{BotDependencies, DiscordRuntimeConfig};
pub use error::{DiscordError, build_ephemeral_error_response, map_error_message};
pub use gateway::{
    DiscordBot, default_cache, required_intents, sync_command_tree, wanted_event_flags,
};
pub use http_adapter::TwilightRestAdapter;
pub use rbac::{
    BotPermissionCheck, BotPermissionReport, BotPermissionSpec, REQUIRED_BOT_PERMISSIONS,
    evaluate_bot_permissions, extract_actor_authority, resolve_bot_permissions,
};

/// Installs the `ring` crypto provider for `rustls` once at process startup.
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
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
