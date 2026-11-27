# Card Rendering (`takumi 2.22.1`) & Localization (`fluent 0.17` / `fluent-templates 0.15`)

Verified against `takumi 2.22.1` (`takumi-core 0.39.0`, `takumi-raster 0.9.1`), `fluent 0.17.0`, `fluent-bundle 0.16.0`, and `fluent-templates 0.15.1`.

## 1. `takumi 2.22.1` Build & Pterodactyl RAM Constraints

- **C compiler at build time:** On all non-`wasm32` targets, `takumi-raster 0.9.1` unconditionally compiles `libwebp-sys` and `libz-rs-sys` (requires `cc`/`gcc` + `pkg-config`, no `cmake`). Compile release Linux binaries in CI/Docker with `gcc`, then deploy the prebuilt binary + `Nebulosa-Assets/` to Pterodactyl.
- **Bounded concurrency:** Render inside `tokio::task::spawn_blocking` guarded by a `tokio::sync::Semaphore` with `1..=2` permits so burst joins/raids cannot exhaust Pterodactyl RAM or block Tokio worker threads. On permit timeout/saturation, fall back to a Components V2 card without an image attachment.
- **Rayon memory cap:** With default `rayon` enabled, `write_animation` decodes/holds `N_threads` uncompressed RGBA frames simultaneously. For low-RAM splits, either set `default-features = false` on `takumi` (explicitly enabling `["raster-backend", "woff2", "woff", "svg-source", "image-decoding", "font-face"]` without `rayon`) or cap the Rayon global thread pool to `2..=4` threads at startup.

## 2. Startup Font Loading & Emoji / CJK Rules

`takumi` loads **zero system fonts**. Read disk fonts once at startup into `Arc<Fonts>` (never `include_bytes!` multi-MB CJK/emoji fonts into the binary):

```rust
use std::{fs, path::Path, sync::Arc};
use takumi::prelude::*;

pub fn load_fonts(dir: &Path) -> takumi::prelude::Result<Arc<Fonts>> {
    let mut fonts = Fonts::default();
    for file in [
        "Inter-Regular.ttf",
        "Inter-SemiBold.ttf",
        "Inter-Bold.ttf",
        "NotoSansJP-Regular.woff2",
        "NotoSansSC-Regular.woff2",
        "Twemoji.Mozilla.ttf",
    ] {
        let bytes = fs::read(dir.join(file))?;
        fonts.register(FontResource::new(bytes))?;
    }
    Ok(Arc::new(fonts))
}
```

- **Color Emoji constraint:** `takumi` supports `COLRv0`/`CPAL` and `CBDT`/`CBLC`/`sbix` color glyphs, and skips `COLRv1` transforms/non-solid brushes. Ship `Twemoji.Mozilla.ttf` (`COLRv0`), never pure `COLRv1` `NotoColorEmoji`. `.woff2` CJK subsets decode natively via the default `woff2` feature.
- **Dynamic CJK `font-family` ordering (Han unification):** Order `Noto Sans JP` vs `Noto Sans SC` per target card locale so shared Kanji/Hanzi resolve to the authentic glyph variant:

```rust
pub fn font_family_for_locale(locale: &str) -> FontFamily {
    let stack = match locale {
        "ja" => ["Inter", "Noto Sans JP", "Noto Sans SC", "Twemoji Mozilla"],
        _ => ["Inter", "Noto Sans SC", "Noto Sans JP", "Twemoji Mozilla"], // zh-CN, es, en
    };
    FontFamily::from_names(stack.into_iter().map(str::to_owned))
}
```

## 3. Static Render & Streaming `write_animation`

Use `RenderOptions::builder()` + `write_image` for static PNG/WebP, and `write_animation` (never `render_animation`, which materializes every frame in RAM) for Animated WebP/APNG/GIF:

```rust
use takumi::prelude::*;
use takumi::{render, write_animation, write_image};

pub fn render_static_png(
    fonts: &Fonts,
    node: Node,
    locale: &str,
) -> takumi::prelude::Result<Vec<u8>> {
    let options = RenderOptions::builder()
        .viewport(Viewport::new((960, 320)))
        .node(node)
        .fonts(fonts)
        .font_families(Some(font_family_for_locale(locale)))
        .build();

    let bitmap = render(options)?;
    let mut out = Vec::new();
    write_image(&bitmap, &mut out, OutputFormat::Png)?;
    Ok(out)
}

pub fn render_animated_webp(
    scenes: &[SequentialScene<'_>],
    fps: u32,
) -> takumi::prelude::Result<Vec<u8>> {
    let format = AnimationFormat::WebP(AnimatedWebpOptions::builder().quality(80).build());
    let mut out = Vec::new();
    // Streams frame-by-frame; WebP/APNG cap <= 90 fps, GIF <= 50 fps
    write_animation(scenes, fps, format, &mut out)?;
    Ok(out)
}
```

Build each scene with `SequentialScene::builder().options(opts).duration_ms(ms).build()`.

## 4. `fluent 0.17` / `fluent-templates 0.15` & CI Glyph Coverage

Fluent wraps interpolated arguments in Unicode directional isolate marks (`\u{2068}` FSI / `\u{2069}` PDI) by default, which corrupts Discord markdown (`**{ $user }**`, `<#{ $channel }>`) and breaks `takumi` glyph/text layout. **Always disable isolation (`set_use_isolating(false)`):**

### Option A: Direct Concurrent Bundle (`fluent 0.17.0`)

```rust
use fluent::concurrent::FluentBundle;
use fluent::{FluentArgs, FluentResource};
use unic_langid::langid;

let mut bundle: FluentBundle<FluentResource> =
    FluentBundle::new_concurrent(vec![langid!("es")]);
bundle.set_use_isolating(false);
```

### Option B: `fluent-templates 0.15.1` (`static_loader!` / `ArcLoader`)

```rust
use fluent_templates::{ArcLoader, static_loader};
use unic_langid::langid;

static_loader! {
    pub static LOCALES = {
        locales: "./locales",
        fallback_language: "en",
        customise: |bundle| {
            bundle.set_use_isolating(false);
        },
    };
}

// Or runtime loading:
let loader = ArcLoader::builder("./locales", langid!("en"))
    .customize(|bundle| bundle.set_use_isolating(false))
    .build()?;
```

### CI Invariants for `es`, `en`, `ja`, `zh-CN`

1. **100% key parity:** Test that every message ID and attribute exists across all four `.ftl` bundles (`es`, `en`, `ja`, `zh-CN`) with zero missing keys or formatting errors.
2. **Zero uncovered glyphs:** Format representative card strings for all four locales and assert `takumi::uncovered_characters(options)?.is_empty()`. Keep `FontFallback` resilient for arbitrary user nicknames containing rare Unicode symbols.
