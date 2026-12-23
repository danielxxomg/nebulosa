//! Takumi rasterization, animated WebP streaming, static PNG encoding, and glyph audit helpers.

use std::collections::HashMap;
use std::sync::Arc;

use nebulosa_domain::Locale;
use takumi::prelude::{
    AnimatedWebpOptions, AnimationFormat, Fonts, ImageSource, Lang, OutputFormat, RenderOptions,
    SequentialScene, Style, StyleSheet, Viewport,
};
use takumi::{render, uncovered_characters, write_animation, write_image};

use crate::templates::{CARD_HEIGHT, CARD_WIDTH};
use crate::{RenderError, font_family_for_locale};

const ANIMATION_DURATION_MS: u32 = 1200;
pub(crate) const DEFAULT_ANIMATION_FPS: u32 = 10;
const ANIMATION_WEBP_QUALITY: u8 = 82;
const ANIMATION_WEBP_SPEED: u8 = 2;

/// Converts a domain [`Locale`] into a Takumi BCP-47 [`Lang`] tag.
#[must_use]
pub(crate) fn locale_to_takumi_lang(locale: Locale) -> Lang {
    // All four `Locale` tags (`es`, `en`, `ja`, `zh-CN`) are valid BCP-47 strings.
    Lang::parse(locale.as_tag()).unwrap_or_else(|_| {
        #[expect(clippy::expect_used)]
        Lang::parse("en").expect("static fallback BCP-47 tag 'en' is always valid")
    })
}

/// Builds a [`RenderOptions`] struct for `node` under `locale` using pre-loaded shared resources.
pub(crate) fn build_render_options<'a>(
    fonts: &'a Fonts,
    images: &HashMap<Arc<str>, ImageSource>,
    stylesheet: &Arc<StyleSheet>,
    locale: Locale,
    node: takumi::prelude::Node,
) -> RenderOptions<'a> {
    RenderOptions::builder()
        .viewport(Viewport::new((CARD_WIDTH, CARD_HEIGHT)))
        .node(node)
        .fonts(fonts)
        .images(images.clone())
        .stylesheet(Arc::clone(stylesheet))
        .font_families(Some(font_family_for_locale(locale)))
        .lang(Some(locale_to_takumi_lang(locale)))
        .build()
}

/// Renders `node` into a streaming Animated WebP byte buffer (`1200ms` loop at `fps`).
///
/// # Errors
///
/// Returns [`RenderError::Takumi`] if layout, painting, or WebP encoding fails.
pub(crate) fn render_animated_webp_sync(
    fonts: &Fonts,
    images: &HashMap<Arc<str>, ImageSource>,
    stylesheet: &Arc<StyleSheet>,
    locale: Locale,
    node: takumi::prelude::Node,
    fps: u32,
) -> Result<Vec<u8>, RenderError> {
    let options = build_render_options(fonts, images, stylesheet, locale, node);
    let scenes = [SequentialScene::builder()
        .options(options)
        .duration_ms(ANIMATION_DURATION_MS)
        .build()];
    let format = AnimationFormat::WebP(
        AnimatedWebpOptions::builder()
            .lossless(false)
            .quality(ANIMATION_WEBP_QUALITY)
            .speed(Some(ANIMATION_WEBP_SPEED))
            .build(),
    );

    let mut out = Vec::with_capacity(64 * 1024);
    write_animation(&scenes, fps, format, &mut out)
        .map_err(|err| RenderError::Takumi(err.to_string()))?;
    Ok(out)
}

/// Renders `node` into a static PNG byte buffer.
///
/// # Errors
///
/// Returns [`RenderError::Takumi`] if layout, painting, or PNG encoding fails.
pub(crate) fn render_static_png_sync(
    fonts: &Fonts,
    images: &HashMap<Arc<str>, ImageSource>,
    stylesheet: &Arc<StyleSheet>,
    locale: Locale,
    node: takumi::prelude::Node,
) -> Result<Vec<u8>, RenderError> {
    let options = build_render_options(fonts, images, stylesheet, locale, node);
    let bitmap = render(options).map_err(|err| RenderError::Takumi(err.to_string()))?;
    let mut out = Vec::with_capacity(64 * 1024);
    write_image(&bitmap, &mut out, OutputFormat::Png)
        .map_err(|err| RenderError::Takumi(err.to_string()))?;
    Ok(out)
}

/// Audits `node` under `locale` and returns every character without a glyph in registered fonts.
///
/// # Errors
///
/// Returns [`RenderError::Takumi`] if Takumi layout fails.
pub(crate) fn uncovered_characters_for_node(
    fonts: &Fonts,
    images: &HashMap<Arc<str>, ImageSource>,
    stylesheet: &Arc<StyleSheet>,
    locale: Locale,
    node: takumi::prelude::Node,
) -> Result<Vec<char>, RenderError> {
    let options = build_render_options(fonts, images, stylesheet, locale, node);
    uncovered_characters(options).map_err(|err| RenderError::Takumi(err.to_string()))
}

/// Audits raw `text` under `locale` without images or card framing.
///
/// # Errors
///
/// Returns [`RenderError::Takumi`] if Takumi layout fails.
pub(crate) fn uncovered_characters_for_plain_text(
    fonts: &Fonts,
    locale: Locale,
    text: &str,
) -> Result<Vec<char>, RenderError> {
    let node = takumi::prelude::Node::container([takumi::prelude::Node::text(text)
        .with_style(Style::default().font_size(takumi::prelude::Length::Px(20.0)))]);
    let options = RenderOptions::builder()
        .viewport(Viewport::new((CARD_WIDTH, CARD_HEIGHT)))
        .node(node)
        .fonts(fonts)
        .font_families(Some(font_family_for_locale(locale)))
        .lang(Some(locale_to_takumi_lang(locale)))
        .build();
    uncovered_characters(options).map_err(|err| RenderError::Takumi(err.to_string()))
}
