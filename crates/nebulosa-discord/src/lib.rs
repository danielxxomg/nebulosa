//! Discord Gateway, HTTP, minimal cache, RBAC, and Components V2 adapter (`twilight 0.18`).

use std::time::Duration;

pub mod audit_pipeline;
pub mod commands;
pub mod components;
pub mod config;
pub mod error;
pub mod gateway;
pub mod http_adapter;
pub mod rbac;

const DISCORD_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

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
#[expect(
    deprecated,
    reason = "ring kept in Sprint 1 to avoid aws-lc-rs CMake build overhead; revisit in P2"
)]
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Verifies a Discord bot token against `GET /users/@me` under a 5-second timeout,
/// returning `(bot_user_id, bot_username)` without exposing the token in errors.
///
/// # Errors
///
/// Returns [`DiscordError::InvalidConfig`] when `token` is empty, or
/// [`DiscordError::Http`] if the REST request fails, times out, or returns an invalid payload.
pub async fn probe_bot_user(token: &str) -> Result<(u64, String), DiscordError> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err(DiscordError::InvalidConfig(
            "discord token cannot be empty".to_owned(),
        ));
    }
    let client = twilight_http::Client::new(trimmed.to_owned());
    probe_bot_user_with_http(&client, trimmed).await
}

/// Verifies Discord bot credentials against `GET /users/@me` using a caller-supplied
/// [`twilight_http::Client`] under a 5-second timeout.
///
/// # Errors
///
/// Returns [`DiscordError::Http`] if the REST request fails, times out, or deserialization fails.
pub async fn probe_bot_user_with_http(
    http: &twilight_http::Client,
    secret_to_mask: &str,
) -> Result<(u64, String), DiscordError> {
    let response = tokio::time::timeout(DISCORD_PROBE_TIMEOUT, http.current_user())
        .await
        .map_err(|_| DiscordError::Http("Discord REST /users/@me timed out after 5s".to_owned()))?
        .map_err(|err| DiscordError::Http(mask_token_in_error(&err.to_string(), secret_to_mask)))?;
    let user = response
        .model()
        .await
        .map_err(|err| DiscordError::Http(mask_token_in_error(&err.to_string(), secret_to_mask)))?;
    Ok((user.id.get(), user.name))
}

fn mask_token_in_error(raw: &str, secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return raw.to_owned();
    }
    raw.replace(trimmed, "[REDACTED]")
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[test]
    fn v2_status_container_passes_twilight_validation() -> Result<(), DiscordError> {
        install_tls_provider();
        let _cache = default_cache();
        let components = build_v2_status_components("Nebulosa", "Ready")?;
        assert_eq!(components.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn probe_bot_user_with_http_handles_success_and_masks_failures()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        let host = server.uri().trim_start_matches("http://").to_owned();
        let secret = "super-secret-discord-token-xyz";
        let http = twilight_http::Client::builder()
            .token(format!("Bot {secret}"))
            .proxy(host, true)
            .ratelimiter(None)
            .build();

        Mock::given(method("GET"))
            .and(path("/api/v10/users/@me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "123456789012345678",
                "username": "NebulosaBot",
                "discriminator": "0",
                "avatar": null,
                "bot": true,
                "mfa_enabled": false
            })))
            .expect(1)
            .mount(&server)
            .await;

        let (id, name) = probe_bot_user_with_http(&http, secret).await?;
        assert_eq!(id, 123_456_789_012_345_678);
        assert_eq!(name, "NebulosaBot");

        let server_fail = MockServer::start().await;
        let host_fail = server_fail.uri().trim_start_matches("http://").to_owned();
        let http_fail = twilight_http::Client::builder()
            .token(format!("Bot {secret}"))
            .proxy(host_fail, true)
            .ratelimiter(None)
            .build();
        Mock::given(method("GET"))
            .and(path("/api/v10/users/@me"))
            .respond_with(ResponseTemplate::new(401).set_body_string("401 Unauthorized"))
            .mount(&server_fail)
            .await;

        let err = probe_bot_user_with_http(&http_fail, secret)
            .await
            .err()
            .map_or_else(String::new, |e| e.to_string());
        assert_ne!(err, "");
        assert!(!err.contains(secret));
        Ok(())
    }
}
