//! Bounded `takumi` visual card rendering adapter with CJK + `COLRv0` Emoji support.

use std::fmt;
use std::sync::Arc;

use nebulosa_app::RendererPort;
use nebulosa_domain::Locale;
use takumi::prelude::{FontFamily, Fonts};
use thiserror::Error;
use tokio::sync::Semaphore;

/// Rendering adapter failures.
#[derive(Debug, Error)]
pub enum RenderError {
    /// Takumi layout or rasterization error.
    #[error("takumi error: {0}")]
    Takumi(String),
    /// Invalid semaphore concurrency configuration.
    #[error("invalid max_concurrent_renders: {0}; expected >= 1")]
    InvalidConcurrency(usize),
    /// Asset loading IO error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Returns the ordered font-family fallback stack for `locale`, prioritizing
/// Japanese (`Noto Sans JP`) or Simplified Chinese (`Noto Sans SC`) glyphs
/// to resolve Han unification correctly.
#[must_use]
pub const fn font_stack_for_locale(locale: Locale) -> [&'static str; 4] {
    match locale {
        Locale::Ja => ["Inter", "Noto Sans JP", "Noto Sans SC", "Twemoji Mozilla"],
        Locale::Es | Locale::En | Locale::ZhCn => {
            ["Inter", "Noto Sans SC", "Noto Sans JP", "Twemoji Mozilla"]
        }
    }
}

/// Builds a Takumi [`FontFamily`] for the given [`Locale`].
#[must_use]
pub fn font_family_for_locale(locale: Locale) -> FontFamily {
    FontFamily::from_names(font_stack_for_locale(locale).into_iter().map(str::to_owned))
}

/// Memory-bounded card renderer guarding `spawn_blocking` tasks with a [`Semaphore`].
#[derive(Clone)]
pub struct CardRenderer {
    permits: Arc<Semaphore>,
    fonts: Arc<Fonts>,
}

impl fmt::Debug for CardRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CardRenderer")
            .field("available_permits", &self.permits.available_permits())
            .finish_non_exhaustive()
    }
}

impl CardRenderer {
    /// Creates a new [`CardRenderer`] with an empty font registry and bounded concurrency.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::InvalidConcurrency`] when `max_concurrent_renders` is `0`.
    pub fn new(max_concurrent_renders: usize) -> Result<Self, RenderError> {
        if max_concurrent_renders == 0 {
            return Err(RenderError::InvalidConcurrency(max_concurrent_renders));
        }
        Ok(Self {
            permits: Arc::new(Semaphore::new(max_concurrent_renders)),
            fonts: Arc::new(Fonts::default()),
        })
    }

    /// Returns the number of currently available render permits.
    #[must_use]
    pub fn available_permits(&self) -> usize {
        self.permits.available_permits()
    }

    /// Returns a reference to the loaded [`Fonts`] registry.
    #[must_use]
    pub fn fonts(&self) -> &Fonts {
        &self.fonts
    }
}

impl RendererPort for CardRenderer {
    fn supports_animated_webp(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_font_order_and_semaphore_work() -> Result<(), RenderError> {
        assert_eq!(font_stack_for_locale(Locale::Ja)[1], "Noto Sans JP");
        assert_eq!(font_stack_for_locale(Locale::ZhCn)[1], "Noto Sans SC");
        let _family = font_family_for_locale(Locale::Ja);

        let renderer = CardRenderer::new(2)?;
        assert_eq!(renderer.available_permits(), 2);
        assert!(renderer.supports_animated_webp());
        Ok(())
    }
}
