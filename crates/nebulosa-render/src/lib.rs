//! Bounded `takumi` visual card rendering adapter with CJK + `COLRv0` Emoji support.

mod assets;
mod pipeline;
mod templates;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use nebulosa_app::{
    AppError, BoxFuture, CardFormat, CardRenderPort, CardRenderRequest, RenderedCard, RendererPort,
    Translator,
};
use nebulosa_domain::Locale;
use takumi::prelude::{FontFamily, Fonts, ImageSource, StyleSheet};
use thiserror::Error;
use tokio::sync::Semaphore;

use crate::assets::load_assets_from_dir;
use crate::pipeline::{
    DEFAULT_ANIMATION_FPS, render_animated_webp_sync, render_static_png_sync,
    uncovered_characters_for_node, uncovered_characters_for_plain_text,
};
use crate::templates::{build_card_node, build_card_stylesheet};

pub use templates::{CARD_HEIGHT, CARD_WIDTH, sanitize_display_text};

/// Default maximum wait time for an animation render permit before failing back to text-only V2.
pub const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(500);
/// Minimum supported animated WebP framerate.
pub const MIN_ANIMATION_FPS: u32 = 1;
/// Maximum supported animated WebP framerate.
pub const MAX_ANIMATION_FPS: u32 = 30;

/// Rendering adapter failures.
#[derive(Debug, Error)]
pub enum RenderError {
    /// Takumi layout, font, image, or rasterization error.
    #[error("takumi error: {0}")]
    Takumi(String),
    /// Stylesheet parsing error.
    #[error("css error: {0}")]
    Css(String),
    /// Invalid semaphore concurrency configuration.
    #[error("invalid max_concurrent_renders: {0}; expected >= 1")]
    InvalidConcurrency(usize),
    /// Required visual or font asset missing or empty on disk.
    #[error("missing or empty asset: {}", .0.display())]
    MissingAsset(PathBuf),
    /// Localization lookup or formatting failure.
    #[error(transparent)]
    I18n(#[from] AppError),
    /// Blocking task join error.
    #[error("render task join error: {0}")]
    TaskJoin(String),
    /// Asset loading IO error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<RenderError> for AppError {
    fn from(err: RenderError) -> Self {
        Self::Render(err.to_string())
    }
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
    acquire_timeout: Duration,
    animation_fps: u32,
    fonts: Arc<Fonts>,
    images: Arc<HashMap<Arc<str>, ImageSource>>,
    stylesheet: Arc<StyleSheet>,
    translator: Arc<Translator>,
}

impl fmt::Debug for CardRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CardRenderer")
            .field("available_permits", &self.permits.available_permits())
            .field("acquire_timeout", &self.acquire_timeout)
            .field("animation_fps", &self.animation_fps)
            .field("loaded_images", &self.images.len())
            .finish_non_exhaustive()
    }
}

impl CardRenderer {
    /// Creates a new [`CardRenderer`] with an empty font registry and bounded concurrency.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError::InvalidConcurrency`] when `max_concurrent_renders` is `0`,
    /// [`RenderError::I18n`] if loading embedded Fluent bundles fails, or [`RenderError::Css`]
    /// if the built-in stylesheet fails validation.
    pub fn new(max_concurrent_renders: usize) -> Result<Self, RenderError> {
        if max_concurrent_renders == 0 {
            return Err(RenderError::InvalidConcurrency(max_concurrent_renders));
        }
        Ok(Self {
            permits: Arc::new(Semaphore::new(max_concurrent_renders)),
            acquire_timeout: DEFAULT_ACQUIRE_TIMEOUT,
            animation_fps: DEFAULT_ANIMATION_FPS,
            fonts: Arc::new(Fonts::default()),
            images: Arc::new(HashMap::new()),
            stylesheet: build_card_stylesheet()?,
            translator: Arc::new(Translator::new()?),
        })
    }

    /// Loads required fonts (`Inter`, `NotoSansJP`, `NotoSansSC`, `Twemoji.Mozilla`) and
    /// visual assets (`Nebulosa-4x4-512.webp`, `banana_01..05.webp`, `dorada.webp`) from disk.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] if `max_concurrent_renders == 0`, any asset is missing/invalid,
    /// or stylesheet parsing fails.
    pub fn from_assets_dir(
        assets_dir: impl AsRef<Path>,
        max_concurrent_renders: usize,
        translator: impl Into<Arc<Translator>>,
    ) -> Result<Self, RenderError> {
        if max_concurrent_renders == 0 {
            return Err(RenderError::InvalidConcurrency(max_concurrent_renders));
        }
        let loaded = load_assets_from_dir(assets_dir.as_ref())?;
        Ok(Self {
            permits: Arc::new(Semaphore::new(max_concurrent_renders)),
            acquire_timeout: DEFAULT_ACQUIRE_TIMEOUT,
            animation_fps: DEFAULT_ANIMATION_FPS,
            fonts: loaded.fonts,
            images: loaded.images,
            stylesheet: build_card_stylesheet()?,
            translator: translator.into(),
        })
    }

    /// Overrides the timeout used when waiting for a render permit.
    #[must_use]
    pub const fn with_acquire_timeout(mut self, timeout: Duration) -> Self {
        self.acquire_timeout = timeout;
        self
    }

    /// Overrides the animated WebP framerate (clamped to `1..=30` fps, default `10`).
    #[must_use]
    pub const fn with_animation_fps(mut self, fps: u32) -> Self {
        self.animation_fps = if fps < MIN_ANIMATION_FPS {
            MIN_ANIMATION_FPS
        } else if fps > MAX_ANIMATION_FPS {
            MAX_ANIMATION_FPS
        } else {
            fps
        };
        self
    }

    /// Returns the configured animated WebP framerate.
    #[must_use]
    pub const fn animation_fps(&self) -> u32 {
        self.animation_fps
    }

    /// Returns the number of currently available render permits.
    #[must_use]
    pub fn available_permits(&self) -> usize {
        self.permits.available_permits()
    }

    /// Exposes the underlying render concurrency [`Semaphore`].
    #[must_use]
    pub fn permits(&self) -> &Semaphore {
        &self.permits
    }

    /// Returns a reference to the loaded [`Fonts`] registry.
    #[must_use]
    pub fn fonts(&self) -> &Fonts {
        &self.fonts
    }

    /// Returns a reference to the configured [`Translator`].
    #[must_use]
    pub fn translator(&self) -> &Translator {
        &self.translator
    }

    /// Returns sorted asset keys currently loaded in memory.
    #[must_use]
    pub fn loaded_image_keys(&self) -> Vec<&str> {
        let mut keys: Vec<&str> = self.images.keys().map(AsRef::as_ref).collect();
        keys.sort_unstable();
        keys
    }

    /// Renders a static PNG image for `request` inside `tokio::task::spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] if card translation, layout, or PNG encoding fails.
    pub async fn render_static_png(
        &self,
        request: &CardRenderRequest,
    ) -> Result<Vec<u8>, RenderError> {
        let node = build_card_node(&request.kind, request.locale, &self.translator)?;
        let fonts = Arc::clone(&self.fonts);
        let images = Arc::clone(&self.images);
        let stylesheet = Arc::clone(&self.stylesheet);
        let locale = request.locale;

        tokio::task::spawn_blocking(move || {
            render_static_png_sync(&fonts, &images, &stylesheet, locale, node)
        })
        .await
        .map_err(|err| RenderError::TaskJoin(err.to_string()))?
    }

    /// Renders a streaming Animated WebP image for `request` inside `tokio::task::spawn_blocking`.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] if card translation, layout, or WebP animation encoding fails.
    pub async fn render_animated_webp(
        &self,
        request: &CardRenderRequest,
    ) -> Result<Vec<u8>, RenderError> {
        let node = build_card_node(&request.kind, request.locale, &self.translator)?;
        let fonts = Arc::clone(&self.fonts);
        let images = Arc::clone(&self.images);
        let stylesheet = Arc::clone(&self.stylesheet);
        let locale = request.locale;
        let fps = self.animation_fps;

        tokio::task::spawn_blocking(move || {
            render_animated_webp_sync(&fonts, &images, &stylesheet, locale, node, fps)
        })
        .await
        .map_err(|err| RenderError::TaskJoin(err.to_string()))?
    }

    /// Audits `text` under `locale`'s font fallback stack and returns any uncovered codepoints.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] if Takumi layout fails.
    pub fn uncovered_characters_for_text(
        &self,
        locale: Locale,
        text: &str,
    ) -> Result<Vec<char>, RenderError> {
        uncovered_characters_for_plain_text(&self.fonts, locale, text)
    }

    /// Audits all rendered text inside the card template for `request` and returns uncovered codepoints.
    ///
    /// # Errors
    ///
    /// Returns [`RenderError`] if localization or Takumi layout fails.
    pub fn uncovered_characters_for_card(
        &self,
        request: &CardRenderRequest,
    ) -> Result<Vec<char>, RenderError> {
        let node = build_card_node(&request.kind, request.locale, &self.translator)?;
        uncovered_characters_for_node(
            &self.fonts,
            &self.images,
            &self.stylesheet,
            request.locale,
            node,
        )
    }
}

impl RendererPort for CardRenderer {
    fn supports_animated_webp(&self) -> bool {
        true
    }
}

impl CardRenderPort for CardRenderer {
    fn supports_animated_webp(&self) -> bool {
        true
    }

    fn render_card(
        &self,
        request: CardRenderRequest,
    ) -> BoxFuture<'_, Result<RenderedCard, AppError>> {
        Box::pin(async move {
            let _permit = match tokio::time::timeout(
                self.acquire_timeout,
                Arc::clone(&self.permits).acquire_owned(),
            )
            .await
            {
                Ok(Ok(permit)) => permit,
                Ok(Err(err)) => {
                    tracing::warn!(
                        guild_id = %request.guild_id,
                        locale = %request.locale,
                        error = %err,
                        "render semaphore closed; rejecting render so caller falls back to text-only V2"
                    );
                    return Err(AppError::Render(format!("render semaphore closed: {err}")));
                }
                Err(_) => {
                    tracing::warn!(
                        guild_id = %request.guild_id,
                        locale = %request.locale,
                        timeout_ms = self.acquire_timeout.as_millis(),
                        "render semaphore saturated; rejecting render so caller falls back to text-only V2"
                    );
                    return Err(AppError::Render(format!(
                        "render semaphore saturated after {}ms",
                        self.acquire_timeout.as_millis()
                    )));
                }
            };

            // Hold `_permit` across both animated WebP and static PNG fallback so
            // `spawn_blocking` rasterization never exceeds the bounded concurrency limit.
            match self.render_animated_webp(&request).await {
                Ok(bytes) => Ok(RenderedCard {
                    bytes,
                    format: CardFormat::AnimatedWebp,
                }),
                Err(err) => {
                    tracing::warn!(
                        guild_id = %request.guild_id,
                        locale = %request.locale,
                        error = %err,
                        "animated WebP card render failed; falling back to guarded static PNG"
                    );
                    let png_bytes = self.render_static_png(&request).await?;
                    Ok(RenderedCard {
                        bytes: png_bytes,
                        format: CardFormat::Png,
                    })
                }
            }
        })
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
        assert_eq!(renderer.animation_fps(), 10);
        assert_eq!(renderer.clone().with_animation_fps(0).animation_fps(), 1);
        assert_eq!(renderer.clone().with_animation_fps(24).animation_fps(), 24);
        assert_eq!(renderer.clone().with_animation_fps(90).animation_fps(), 30);
        assert!(<CardRenderer as RendererPort>::supports_animated_webp(
            &renderer
        ));
        assert!(<CardRenderer as CardRenderPort>::supports_animated_webp(
            &renderer
        ));
        Ok(())
    }
}
