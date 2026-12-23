# Nebulosa-Assets Manifest

Verified visual and typographic asset inventory for **Nebulosa** (`danielxxomg/nebulosa`). All new artifacts preserve the Nebulosa cosmic-tech identity (`#9B5DE5`, `#A855F7`, `#FF2E97`, `#00E5FF`, and `#F59E0B` / `#FDE047` for rare golden tier) alongside the four untouched original files.

## Preserved Originals (Unmodified)

| Path | Format | Dimensions / Mode | Bytes | Notes / License |
| --- | --- | --- | ---: | --- |
| `assets/images/banana.webp` | Lossless WebP | `512x512` RGBA | 12,888 | Original banana reference illustration |
| `logo/Nebulosa-4x4.png` | PNG | `1536x1536` RGBA | 2,893,551 | Original square Nebulosa logo |
| `logo/Nebulosa-Banner.png` | PNG | `3168x1344` RGBA | 7,340,768 | Original high-res banner |
| `assets/fonts/Inter-Regular.ttf` | TrueType (`00010000`) | Weight `400`, `2,926` glyphs (`2,857` cmap) | 407,056 | `Version 4.000;git-a52131595` — SIL OFL 1.1 (`rsms/inter` v4.0) |

## Banana Vector Sources & Rasterized Derivatives

All SVGs use a clean `512x512` `viewBox="0 0 512 512"` flat vector geometry modeled after `assets/images/banana.webp`, rasterized with `rsvg-convert` (`512x512`) and encoded as lossless RGBA WebP.

| Variant | SVG Source | SVG Bytes | WebP Output | WebP Dimensions | WebP Bytes | Motif |
| --- | --- | ---: | --- | --- | ---: | --- |
| `banana_01` | `assets/images/banana/svg/banana_01.svg` | 3,952 | `assets/images/banana/banana_01.webp` | `512x512` RGBA | 19,752 | Cyber-visor cosmic cool (`#00E5FF`, `#9B5DE5`, `#FF2E97`) |
| `banana_02` | `assets/images/banana/svg/banana_02.svg` | 4,017 | `assets/images/banana/banana_02.webp` | `512x512` RGBA | 23,954 | Starlight kawaii with orbiting cosmic ring |
| `banana_03` | `assets/images/banana/svg/banana_03.svg` | 4,037 | `assets/images/banana/banana_03.webp` | `512x512` RGBA | 32,620 | Astro-tech space helmet & ringed planet |
| `banana_04` | `assets/images/banana/svg/banana_04.svg` | 3,544 | `assets/images/banana/banana_04.webp` | `512x512` RGBA | 20,544 | Neon violet synth-circuit peel (`#A855F7`, `#00E5FF`, `#FF2E97`) |
| `banana_05` | `assets/images/banana/svg/banana_05.svg` | 3,657 | `assets/images/banana/banana_05.webp` | `512x512` RGBA | 21,750 | Nebula mystic eye headband & crescent moon |
| `dorada` | `assets/images/banana/svg/dorada.svg` | 5,219 | `assets/images/banana/dorada.webp` | `512x512` RGBA | 54,196 | 1% ultra-rare radiant golden cosmic crown & starburst |

- **SVG Authorship & License:** Original vector illustrations created for Nebulosa (`danielxxomg/nebulosa`); licensed under the repository **AGPL-3.0-only** license.

## Logo Derivatives

| Path | Format | Dimensions / Mode | Bytes | Derivation |
| --- | --- | --- | ---: | --- |
| `logo/Nebulosa-4x4-transparent.png` | PNG | `1536x1536` RGBA | 3,219,838 | Flood-fill & morphological smooth-step alpha matte from `Nebulosa-4x4.png` removing black background while preserving interior dark recesses and clean anti-aliased outer edges |
| `logo/Nebulosa-4x4-512.webp` | Lossless WebP | `512x512` RGBA | 109,524 | Lanczos downscale of `Nebulosa-4x4-transparent.png` for Discord avatars, thumbnails, and Takumi cards |
| `logo/Nebulosa-Banner-optimized.webp` | VP8 WebP (`q=88`) | `1280x543` RGB | 123,854 | Lanczos resize of `Nebulosa-Banner.png` for fast README and embed loading |

## Typography (`assets/fonts/`)

| File | Container / Magic | Weight & Coverage | Bytes | Upstream Source & Version | License |
| --- | --- | --- | ---: | --- | --- |
| `Inter-SemiBold.ttf` | TrueType (`00010000`) | `600`, `2,926` glyphs (`2,857` cmap) | 413,976 | [`rsms/inter` v4.0](https://github.com/rsms/inter/releases/tag/v4.0) (`Inter-4.0.zip`, `Version 4.000;git-a52131595`) | SIL OFL 1.1 |
| `Inter-Bold.ttf` | TrueType (`00010000`) | `700`, `2,926` glyphs (`2,857` cmap) | 415,072 | [`rsms/inter` v4.0](https://github.com/rsms/inter/releases/tag/v4.0) (`Inter-4.0.zip`, `Version 4.000;git-a52131595`) | SIL OFL 1.1 |
| `NotoSansJP-Regular.woff2` | WOFF2 (`774f4632`, TrueType) | `400` (`Noto Sans JP Regular`), `17,936` glyphs (`16,732` cmap) | 2,302,704 | Instantiated at `wght=400` (`updateFontNames=True`, `STAT` stripped) via `fontTools` from [`google/fonts` `ofl/notosansjp`](https://github.com/google/fonts/tree/main/ofl/notosansjp) (upstream [`notofonts/noto-cjk` `Sans2.004`](https://github.com/notofonts/noto-cjk/releases/tag/Sans2.004)) | SIL OFL 1.1 |
| `NotoSansSC-Regular.woff2` | WOFF2 (`774f4632`, TrueType) | `400` (`Noto Sans SC Regular`), `31,036` glyphs (`30,890` cmap) | 4,193,480 | Instantiated at `wght=400` (`updateFontNames=True`, `STAT` stripped) via `fontTools` from [`google/fonts` `ofl/notosanssc`](https://github.com/google/fonts/tree/main/ofl/notosanssc) (upstream [`notofonts/noto-cjk` `Sans2.004`](https://github.com/notofonts/noto-cjk/releases/tag/Sans2.004)) | SIL OFL 1.1 |
| `Twemoji.Mozilla.ttf` | TrueType (`00010000`) | `400`, `13,723` glyphs (`1,418` cmap), **`COLR` v0 + `CPAL` v0 (`1` palette)** | 1,474,284 | [`mozilla/twemoji-colr` `v0.7.0`](https://github.com/mozilla/twemoji-colr/releases/tag/v0.7.0) (`Version 0.7.0`, compatible with `takumi 2.23.x`) | Apache-2.0 (font code, Mozilla) & CC-BY-4.0 (Twemoji emoji artwork) |
