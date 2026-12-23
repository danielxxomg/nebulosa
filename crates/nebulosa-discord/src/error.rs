//! Discord adapter error types and localized ephemeral Components V2 error mapping.

use nebulosa_app::{AppError, FluentArgs, Translator};
use nebulosa_domain::{DomainError, Locale};
use thiserror::Error;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::MessageFlags;
use twilight_model::http::interaction::InteractionResponse;
use twilight_util::builder::interaction_response::ChannelMessageBuilder;
use twilight_util::builder::message::{ContainerBuilder, TextDisplayBuilder};

use crate::components::{
    NEBULOSA_ERROR_ACCENT_COLOR, no_allowed_mentions, truncate_chars, validate_v2_components,
};

/// Errors produced by the Discord gateway, HTTP, RBAC, and Components V2 adapter.
#[derive(Debug, Error)]
pub enum DiscordError {
    /// Components V2 payload failed Twilight validation.
    #[error("component validation error: {0}")]
    Validation(String),
    /// Application-layer failure.
    #[error(transparent)]
    App(#[from] AppError),
    /// Pure domain invariant or RBAC denial.
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// Twilight HTTP REST failure.
    #[error("discord http error: {0}")]
    Http(String),
    /// Twilight gateway connection or shard failure.
    #[error("discord gateway error: {0}")]
    Gateway(String),
    /// Slash command payload parsing failure.
    #[error("command parse error: {0}")]
    ParseCommand(String),
    /// Interaction was invoked outside a guild where guild scope is mandatory.
    #[error("guild context is required for this command")]
    GuildOnly,
    /// Interaction lacked resolved guild member data.
    #[error("missing guild member payload on interaction")]
    MissingMember,
    /// Invalid runtime configuration passed to the Discord adapter.
    #[error("invalid discord config: {0}")]
    InvalidConfig(String),
}

/// Maps `err` to an actionable, secret-free localized message in `locale`.
#[must_use]
pub fn map_error_message(err: &DiscordError, locale: Locale, translator: &Translator) -> String {
    match err {
        DiscordError::Domain(domain_err) | DiscordError::App(AppError::Domain(domain_err)) => {
            map_domain_error(domain_err, locale, translator)
        }
        DiscordError::GuildOnly => translator
            .translate(locale, "error-guild-only", None)
            .unwrap_or_else(|_| {
                "This command can only be used inside a Discord server.".to_owned()
            }),
        DiscordError::Validation(reason) | DiscordError::ParseCommand(reason) => {
            let mut args = FluentArgs::new();
            args.set("reason", reason.as_str());
            translator
                .translate(locale, "error-invalid-input", Some(&args))
                .unwrap_or_else(|_| format!("Invalid input: {reason}"))
        }
        DiscordError::App(_)
        | DiscordError::Http(_)
        | DiscordError::Gateway(_)
        | DiscordError::MissingMember
        | DiscordError::InvalidConfig(_) => translator
            .translate(locale, "error-internal", None)
            .unwrap_or_else(|_| {
                "An unexpected internal error occurred. Run `nebulosa doctor` if this persists."
                    .to_owned()
            }),
    }
}

fn map_domain_error(err: &DomainError, locale: Locale, translator: &Translator) -> String {
    match err {
        DomainError::PermissionDenied(permission) => {
            let mut args = FluentArgs::new();
            args.set("permission", *permission);
            translator
                .translate(locale, "error-permission-denied", Some(&args))
                .unwrap_or_else(|_| format!("Missing permission: {permission}"))
        }
        DomainError::UnsupportedLocale(tag) => {
            let mut args = FluentArgs::new();
            args.set("reason", format!("unsupported locale `{tag}`"));
            translator
                .translate(locale, "error-invalid-input", Some(&args))
                .unwrap_or_else(|_| format!("Unsupported locale: {tag}"))
        }
        DomainError::Validation(reason) => {
            let mut args = FluentArgs::new();
            args.set("reason", reason.as_str());
            translator
                .translate(locale, "error-invalid-input", Some(&args))
                .unwrap_or_else(|_| format!("Invalid input: {reason}"))
        }
        DomainError::InvalidSnowflake { kind } => {
            let mut args = FluentArgs::new();
            args.set("reason", format!("invalid {kind} snowflake"));
            translator
                .translate(locale, "error-invalid-input", Some(&args))
                .unwrap_or_else(|_| format!("Invalid {kind} snowflake"))
        }
    }
}

/// Builds a localized ephemeral Components V2 error response (`EPHEMERAL | IS_COMPONENTS_V2`),
/// setting `.flags(...)` strictly before `.components(...)`.
#[must_use]
pub fn build_ephemeral_error_response(
    err: &DiscordError,
    locale: Locale,
    translator: &Translator,
) -> InteractionResponse {
    let text = truncate_chars(&map_error_message(err, locale, translator), 1_950);
    let container = ContainerBuilder::new()
        .accent_color(Some(NEBULOSA_ERROR_ACCENT_COLOR))
        .component(TextDisplayBuilder::new(text).build())
        .build();
    let components = vec![Component::Container(container)];

    let validated = if validate_v2_components(&components).is_ok() {
        components
    } else {
        vec![Component::Container(
            ContainerBuilder::new()
                .accent_color(Some(NEBULOSA_ERROR_ACCENT_COLOR))
                .component(TextDisplayBuilder::new("Unexpected command error.").build())
                .build(),
        )]
    };

    ChannelMessageBuilder::new()
        .flags(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
        .allowed_mentions(no_allowed_mentions())
        .components(validated)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ephemeral_error_response_sets_flags_and_localizes_permission_denied()
    -> Result<(), Box<dyn std::error::Error>> {
        let translator = Translator::new()?;
        let err = DiscordError::Domain(DomainError::PermissionDenied("setup"));
        let resp = build_ephemeral_error_response(&err, Locale::Es, &translator);
        let data = resp.data.as_ref().ok_or("missing interaction data")?;

        assert_eq!(
            data.flags,
            Some(MessageFlags::EPHEMERAL | MessageFlags::IS_COMPONENTS_V2)
        );
        assert!(data.content.is_none());
        assert!(data.embeds.is_none());
        let components = data.components.as_ref().ok_or("missing components")?;
        validate_v2_components(components)?;
        let json = serde_json::to_string(components)?;
        assert!(json.contains("setup"));
        Ok(())
    }
}
