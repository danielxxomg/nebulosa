//! Application use cases, outbound ports, L1 caching, and Fluent i18n setup.

use fluent::{FluentResource, concurrent::FluentBundle};
use moka::future::Cache;
use nebulosa_domain::{DomainError, GuildId, Locale};
use thiserror::Error;
use unic_langid::LanguageIdentifier;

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
    /// Rendering port failure.
    #[error("render error: {0}")]
    Render(String),
}

/// Outbound port implemented by the dual-database persistence adapter.
pub trait StoragePort: Send + Sync {
    /// Returns the human-readable storage topology identifier.
    fn backend_name(&self) -> &'static str;
}

/// Outbound port implemented by the visual card renderer adapter.
pub trait RendererPort: Send + Sync {
    /// Reports whether animated WebP streaming is available.
    fn supports_animated_webp(&self) -> bool;
}

/// Builds a concurrent [`FluentBundle`] with Unicode directional isolating disabled
/// so Discord markdown and Takumi text layout are never corrupted by FSI/PDI marks.
///
/// # Errors
///
/// Returns [`AppError::I18n`] if the language identifier, FTL syntax, or bundle
/// registration fails.
pub fn build_fluent_bundle(
    locale: Locale,
    ftl_source: &str,
) -> Result<FluentBundle<FluentResource>, AppError> {
    let langid: LanguageIdentifier = locale
        .as_tag()
        .parse()
        .map_err(|err| AppError::I18n(format!("invalid langid: {err}")))?;
    let resource = FluentResource::try_new(ftl_source.to_owned())
        .map_err(|(_, errs)| AppError::I18n(format!("invalid ftl resource: {errs:?}")))?;
    let mut bundle = FluentBundle::new_concurrent(vec![langid]);
    bundle.set_use_isolating(false);
    bundle
        .add_resource(resource)
        .map_err(|errs| AppError::I18n(format!("failed to register ftl resource: {errs:?}")))?;
    Ok(bundle)
}

/// Creates a bounded L1 `moka` cache mapping guilds to their active [`Locale`].
#[must_use]
pub fn new_guild_locale_cache(max_capacity: u64) -> Cache<GuildId, Locale> {
    Cache::new(max_capacity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluent::FluentArgs;

    #[test]
    fn fluent_bundle_disables_directional_isolates() -> Result<(), AppError> {
        let bundle = build_fluent_bundle(Locale::Es, "welcome = Hola **{ $user }**!")?;
        let msg = bundle
            .get_message("welcome")
            .and_then(|m| m.value())
            .ok_or_else(|| AppError::I18n("missing welcome message".to_owned()))?;
        let mut args = FluentArgs::new();
        args.set("user", "Nebulosa");
        let mut errors = Vec::new();
        let formatted = bundle.format_pattern(msg, Some(&args), &mut errors);

        assert!(errors.is_empty());
        assert_eq!(formatted, "Hola **Nebulosa**!");
        assert!(!formatted.contains('\u{2068}'));
        assert!(!formatted.contains('\u{2069}'));

        let _cache = new_guild_locale_cache(64);
        Ok(())
    }
}
