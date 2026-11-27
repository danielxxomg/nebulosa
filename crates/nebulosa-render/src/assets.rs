//! Disk asset loading for `takumi` fonts (`Inter`, `NotoSansJP`, `NotoSansSC`, `Twemoji.Mozilla`)
//! and pre-decoded Nebulosa visual images.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use takumi::prelude::{FontResource, Fonts, ImageSource};

use crate::RenderError;

/// Font paths required relative to `NEBULOSA_ASSETS_DIR`.
pub(crate) const REQUIRED_FONT_PATHS: [&str; 6] = [
    "assets/fonts/Inter-Regular.ttf",
    "assets/fonts/Inter-SemiBold.ttf",
    "assets/fonts/Inter-Bold.ttf",
    "assets/fonts/NotoSansJP-Regular.woff2",
    "assets/fonts/NotoSansSC-Regular.woff2",
    "assets/fonts/Twemoji.Mozilla.ttf",
];

/// Logical image keys paired with paths relative to `NEBULOSA_ASSETS_DIR`.
pub(crate) const REQUIRED_IMAGE_ASSETS: [(&str, &str); 7] = [
    ("logo/nebulosa", "logo/Nebulosa-4x4-512.webp"),
    (
        "banana/banana_01.webp",
        "assets/images/banana/banana_01.webp",
    ),
    (
        "banana/banana_02.webp",
        "assets/images/banana/banana_02.webp",
    ),
    (
        "banana/banana_03.webp",
        "assets/images/banana/banana_03.webp",
    ),
    (
        "banana/banana_04.webp",
        "assets/images/banana/banana_04.webp",
    ),
    (
        "banana/banana_05.webp",
        "assets/images/banana/banana_05.webp",
    ),
    ("banana/dorada.webp", "assets/images/banana/dorada.webp"),
];

/// Logical image key for the Nebulosa crest logo.
pub(crate) const LOGO_IMAGE_KEY: &str = "logo/nebulosa";

/// Loaded fonts and image resources shared across renders via `Arc`.
pub(crate) struct LoadedAssets {
    pub(crate) fonts: Arc<Fonts>,
    pub(crate) images: Arc<HashMap<Arc<str>, ImageSource>>,
}

/// Loads all required fonts and visual card images from `assets_dir` on disk.
///
/// # Errors
///
/// Returns [`RenderError::MissingAsset`] if any required file is missing or empty,
/// [`RenderError::Io`] on filesystem read failures, or [`RenderError::Takumi`] if
/// font/image decoding fails.
pub(crate) fn load_assets_from_dir(assets_dir: &Path) -> Result<LoadedAssets, RenderError> {
    if !assets_dir.is_dir() {
        return Err(RenderError::MissingAsset(assets_dir.to_path_buf()));
    }

    let mut fonts = Fonts::default();
    for rel in REQUIRED_FONT_PATHS {
        let full = assets_dir.join(rel);
        let bytes = read_nonempty_asset(&full)?;
        fonts
            .register(FontResource::new(bytes))
            .map_err(|err| RenderError::Takumi(format!("font '{rel}': {err}")))?;
    }

    let mut images = HashMap::with_capacity(REQUIRED_IMAGE_ASSETS.len());
    for (key, rel) in REQUIRED_IMAGE_ASSETS {
        let full = assets_dir.join(rel);
        let bytes = read_nonempty_asset(&full)?;
        let source = ImageSource::from_bytes(&bytes)
            .map_err(|err| RenderError::Takumi(format!("image '{rel}': {err}")))?;
        images.insert(Arc::from(key), source);
    }

    Ok(LoadedAssets {
        fonts: Arc::new(fonts),
        images: Arc::new(images),
    })
}

/// Maps a `CardKind::Banana` asset filename and rarity flag to a pre-loaded image key.
#[must_use]
pub(crate) fn banana_image_key(asset_filename: &str, is_dorada: bool) -> &'static str {
    if is_dorada || asset_filename == "dorada.webp" {
        return "banana/dorada.webp";
    }
    match asset_filename {
        "banana_02.webp" => "banana/banana_02.webp",
        "banana_03.webp" => "banana/banana_03.webp",
        "banana_04.webp" => "banana/banana_04.webp",
        "banana_05.webp" => "banana/banana_05.webp",
        _ => "banana/banana_01.webp",
    }
}

fn read_nonempty_asset(path: &Path) -> Result<Vec<u8>, RenderError> {
    match fs::read(path) {
        Ok(bytes) if !bytes.is_empty() => Ok(bytes),
        Ok(_) => Err(RenderError::MissingAsset(path.to_path_buf())),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            Err(RenderError::MissingAsset(path.to_path_buf()))
        }
        Err(err) => Err(RenderError::Io(err)),
    }
}
