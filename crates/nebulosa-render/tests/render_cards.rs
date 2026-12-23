//! Integration tests for `nebulosa-render` using real `Nebulosa-Assets` and 4-locale Fluent bundles.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use nebulosa_app::{
    CardFormat, CardKind, CardRenderPort, CardRenderRequest, RendererPort, Translator,
};
use nebulosa_domain::{GuildId, Locale};
use nebulosa_render::{
    CardRenderer, RenderError, font_family_for_locale, font_stack_for_locale, sanitize_display_text,
};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

fn assets_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Nebulosa-Assets")
}

fn test_guild_id() -> Result<GuildId, nebulosa_domain::DomainError> {
    GuildId::new(987_654_321)
}

fn assert_valid_animated_webp(bytes: &[u8]) {
    assert!(
        bytes.len() > 32,
        "WebP output unexpectedly small: {}",
        bytes.len()
    );
    assert_eq!(&bytes[..4], b"RIFF", "missing RIFF header");
    assert_eq!(&bytes[8..12], b"WEBP", "missing WEBP signature");
    assert!(
        bytes.windows(4).any(|w| w == b"ANIM"),
        "WebP stream missing ANIM chunk for animation"
    );
    assert!(
        bytes.windows(4).any(|w| w == b"ANMF"),
        "WebP stream missing ANMF frame chunks"
    );
}

fn assert_valid_png(bytes: &[u8]) {
    assert!(
        bytes.len() > 32,
        "PNG output unexpectedly small: {}",
        bytes.len()
    );
    assert_eq!(&bytes[..8], PNG_MAGIC, "missing PNG magic header");
}

fn build_renderer(max_concurrent: usize) -> Result<CardRenderer, Box<dyn std::error::Error>> {
    let translator = Arc::new(Translator::new()?);
    let renderer = CardRenderer::from_assets_dir(assets_dir(), max_concurrent, translator)?;
    Ok(renderer)
}

#[test]
fn loads_real_fonts_and_images_and_validates_inputs() -> Result<(), Box<dyn std::error::Error>> {
    let translator = Arc::new(Translator::new()?);

    assert!(matches!(
        CardRenderer::from_assets_dir(assets_dir(), 0, Arc::clone(&translator)),
        Err(RenderError::InvalidConcurrency(0))
    ));
    assert!(matches!(
        CardRenderer::from_assets_dir(
            assets_dir().join("nonexistent-dir"),
            1,
            Arc::clone(&translator)
        ),
        Err(RenderError::MissingAsset(_))
    ));

    let renderer = CardRenderer::from_assets_dir(assets_dir(), 2, translator)?;
    assert_eq!(renderer.available_permits(), 2);

    let keys = renderer.loaded_image_keys();
    for expected in [
        "banana/banana_01.webp",
        "banana/banana_02.webp",
        "banana/banana_03.webp",
        "banana/banana_04.webp",
        "banana/banana_05.webp",
        "banana/dorada.webp",
        "logo/nebulosa",
    ] {
        assert!(
            keys.contains(&expected),
            "missing loaded image key {expected}: {keys:?}"
        );
    }

    assert_eq!(
        font_stack_for_locale(Locale::Ja),
        ["Inter", "Noto Sans JP", "Noto Sans SC", "Twemoji Mozilla"]
    );
    assert_eq!(
        font_stack_for_locale(Locale::ZhCn),
        ["Inter", "Noto Sans SC", "Noto Sans JP", "Twemoji Mozilla"]
    );
    assert_eq!(
        font_stack_for_locale(Locale::Es),
        ["Inter", "Noto Sans SC", "Noto Sans JP", "Twemoji Mozilla"]
    );
    assert_eq!(
        font_stack_for_locale(Locale::En),
        ["Inter", "Noto Sans SC", "Noto Sans JP", "Twemoji Mozilla"]
    );
    let _ = font_family_for_locale(Locale::ZhCn);

    Ok(())
}

#[test]
fn sanitizes_untrusted_text_and_truncates_safely() {
    let dirty = "  Nebulosa\n\r\t\0\u{2068}Admin\u{2069}\u{202E}   Cosmic ✨  ";
    let clean = sanitize_display_text(dirty, 32);
    assert!(!clean.contains('\n'));
    assert!(!clean.contains('\0'));
    assert!(!clean.contains('\u{2068}'));
    assert!(!clean.contains('\u{2069}'));
    assert!(!clean.contains('\u{202E}'));
    assert_eq!(clean, "Nebulosa Admin Cosmic ✨");

    let long = "星海旅人".repeat(12);
    let truncated = sanitize_display_text(&long, 16);
    assert!(truncated.chars().count() <= 16);
    assert!(truncated.ends_with('…'));

    let empty = sanitize_display_text("  \n\t\u{202E}  ", 16);
    assert_eq!(empty, "Traveler");
}

#[tokio::test]
async fn renders_all_card_kinds_across_all_locales_in_webp_and_png()
-> Result<(), Box<dyn std::error::Error>> {
    fn check_traits<T: RendererPort + CardRenderPort>(r: &T) {
        assert!(<T as RendererPort>::supports_animated_webp(r));
        assert!(<T as CardRenderPort>::supports_animated_webp(r));
    }

    let renderer = build_renderer(2)?;
    let guild_id = test_guild_id()?;
    check_traits(&renderer);

    let variants = [
        CardKind::Welcome {
            username: "星野テスト 🚀".to_owned(),
            guild_name: "Nebulosa 银河指挥部".to_owned(),
        },
        CardKind::Goodbye {
            username: "Voyager_77 🌌".to_owned(),
            guild_name: "Constelación Orion".to_owned(),
        },
        CardKind::Rank {
            username: "漢字テスト名".to_owned(),
            level: 14,
            xp: 48_250,
            rank: Some(3),
            coins: 1_250,
            base_xp: 100,
        },
        CardKind::Rank {
            username: "Newcomer".to_owned(),
            level: 0,
            xp: 0,
            rank: None,
            coins: 100,
            base_xp: 100,
        },
        CardKind::Banana {
            username: "BananaPilot".to_owned(),
            asset_filename: "banana_03.webp".to_owned(),
            length_cm: 19,
            is_dorada: false,
        },
        CardKind::Banana {
            username: "GoldenExplorer".to_owned(),
            asset_filename: "dorada.webp".to_owned(),
            length_cm: 30,
            is_dorada: true,
        },
    ];

    for locale in Locale::ALL {
        for kind in &variants {
            let request = CardRenderRequest {
                guild_id,
                locale,
                kind: kind.clone(),
            };

            let webp = renderer.render_card(request.clone()).await?;
            assert_eq!(
                webp.format,
                CardFormat::AnimatedWebp,
                "expected AnimatedWebp for {locale} / {kind:?}"
            );
            assert_valid_animated_webp(&webp.bytes);
            assert!(
                webp.bytes.windows(4).filter(|w| *w == b"ANMF").count() >= 2,
                "expected multi-frame AnimatedWebp for {locale} / {kind:?}"
            );

            let png_bytes = renderer.render_static_png(&request).await?;
            assert_valid_png(&png_bytes);
        }
    }

    assert_eq!(renderer.available_permits(), 2);
    Ok(())
}

#[tokio::test]
async fn semaphore_saturation_rejects_unguarded_png_fallback()
-> Result<(), Box<dyn std::error::Error>> {
    let renderer = build_renderer(1)?.with_acquire_timeout(Duration::from_millis(20));
    let _held_permit = renderer.permits().acquire().await?;
    assert_eq!(renderer.available_permits(), 0);

    let request = CardRenderRequest {
        guild_id: test_guild_id()?,
        locale: Locale::Es,
        kind: CardKind::Welcome {
            username: "RaidJoiner".to_owned(),
            guild_name: "Nebula".to_owned(),
        },
    };

    let Err(err) = renderer.render_card(request).await else {
        return Err("saturated semaphore must not spawn unguarded PNG render".into());
    };
    assert!(
        matches!(err, nebulosa_app::AppError::Render(_)),
        "expected AppError::Render, got {err:?}"
    );
    assert_eq!(renderer.available_permits(), 0);
    Ok(())
}

#[test]
fn audits_uncovered_characters_for_all_ftl_bundles_and_card_templates()
-> Result<(), Box<dyn std::error::Error>> {
    let renderer = build_renderer(1)?;
    let translator = renderer.translator();
    let guild_id = test_guild_id()?;

    // 1. Audit all card templates across all 4 locales: zero missing glyphs allowed.
    let card_samples = [
        CardKind::Welcome {
            username: "NebulosaUser".to_owned(),
            guild_name: "NebulaServer".to_owned(),
        },
        CardKind::Goodbye {
            username: "NebulosaUser".to_owned(),
            guild_name: "NebulaServer".to_owned(),
        },
        CardKind::Rank {
            username: "NebulosaUser".to_owned(),
            level: 5,
            xp: 1200,
            rank: Some(1),
            coins: 750,
            base_xp: 100,
        },
        CardKind::Rank {
            username: "NebulosaUser".to_owned(),
            level: 0,
            xp: 0,
            rank: None,
            coins: 0,
            base_xp: 100,
        },
        CardKind::Banana {
            username: "NebulosaUser".to_owned(),
            asset_filename: "banana_01.webp".to_owned(),
            length_cm: 24,
            is_dorada: false,
        },
        CardKind::Banana {
            username: "NebulosaUser".to_owned(),
            asset_filename: "dorada.webp".to_owned(),
            length_cm: 30,
            is_dorada: true,
        },
    ];

    for locale in Locale::ALL {
        for kind in &card_samples {
            let req = CardRenderRequest {
                guild_id,
                locale,
                kind: kind.clone(),
            };
            let uncovered = renderer.uncovered_characters_for_card(&req)?;
            assert!(
                uncovered.is_empty(),
                "card template had uncovered glyphs in {locale} for {kind:?}: {uncovered:?}"
            );
        }
    }

    // 2. Audit ALL 4 `.ftl` message bundles (`Translator::all_message_texts`).
    // Report every uncovered codepoint (e.g., newer emojis or variation selectors)
    // while strictly ensuring zero uncovered Latin/CJK letters, digits, or standard text!
    let mut findings: BTreeMap<(Locale, char), Vec<String>> = BTreeMap::new();
    for locale in Locale::ALL {
        for (key, text) in translator.all_message_texts(locale)? {
            let uncovered = renderer.uncovered_characters_for_text(locale, &text)?;
            for ch in uncovered {
                assert!(
                    !ch.is_ascii_alphanumeric()
                        && !('\u{4E00}'..='\u{9FFF}').contains(&ch)
                        && !('\u{3040}'..='\u{30FF}').contains(&ch),
                    "unexpected missing text glyph {ch:?} (U+{:04X}) in {locale}/{key}: {text}",
                    ch as u32
                );
                findings.entry((locale, ch)).or_default().push(key.clone());
            }
        }
    }

    for ((locale, ch), keys) in &findings {
        eprintln!(
            "UNCOVERED_FTL_GLYPH locale={locale} char={ch:?} codepoint=U+{:04X} keys={keys:?}",
            *ch as u32
        );
    }

    // Verify `uncovered_characters_for_text` genuinely detects unmapped codepoints.
    let probe_missing = renderer.uncovered_characters_for_text(Locale::En, "Nebulosa \u{10000}")?;
    assert_eq!(probe_missing, vec!['\u{10000}']);

    Ok(())
}
