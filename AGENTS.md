# Nebulosa — Project Instructions & Agent Contract

[archify explainer: on-demand]

## Architecture & Engineering Philosophy
- **Architecture:** Pragmatic Hexagonal Architecture (Vertical Slices / Ports & Adapters): `domain` (pure, zero IO) -> `application` (atomic use cases & trait ports) -> `adapters` (`discord/twilight`, `render/takumi`, `i18n/fluent`, `storage/turso+supabase`, `cli`).
- **Principles:** KISS, YAGNI, strict TDD for domain/use-case logic (`cargo test` RED -> GREEN -> REFACTOR), measurement-guided optimization. Legacy Python Nebulosa is historical reference only; optimize for plug-and-play setup, minimal RAM, and idiomatic Rust. Official repository: `danielxxomg/nebulosa`.
- **Technical Artifact Language:** English for all code, identifiers, comments, commit messages, and technical docs unless explicitly requested otherwise. Product user-facing strings use Fluent `.ftl` bundles with 100% parity across `es`, `en`, `ja`, and `zh-CN`.
- **Security:** Never read, print, or commit `.env` or secret values.

## Critical Stack Invariants
1. **Discord (`twilight 0.18.x` + `twilight-interactions 0.18.x`):** Use native Components V2 (`MessageFlags::IS_COMPONENTS_V2`, `Container`, `Section`, `MediaGallery`, `TextDisplay`, `Separator`, `Label`, `FileUpload`, `Checkbox`). Sync clean command tree on startup; zero legacy `custom_id` fallback needed.
2. **Local DB (`turso 0.8.x`):** Disable default `mimalloc` (`default-features = false`) unless explicitly benchmarked/chosen. Keep SQL compatible with Turso `COMPAT.md` and validate all queries via real integration tests.
3. **Cloud Sync (`sqlx 0.9.x` + Supabase Free Tier):** Turso local is authoritative primary (`<1 ms` reads/writes); every mutation writes atomically to `sync_outbox` inside the local transaction and drains asynchronously via idempotent upserts to Supabase Postgres (`statement_cache_capacity(0)` when using Supavisor Transaction `:6543`, `max_connections <= 5`). Cold-start hydrates local DB from Supabase if missing on disk.
4. **Rendering (`takumi 2.23.x`):** Use `write_animation` streaming, `tokio::task::spawn_blocking` + bounded `Semaphore` (1-2 permits) for Pterodactyl RAM safety. Load fonts from disk (`Inter` + `NotoSansJP` + `NotoSansSC` + `Twemoji.Mozilla` COLRv0) and order `font-family` dynamically per card locale (`ja` vs `zh-CN`).
5. **i18n (`fluent 0.17.x` + `fluent-templates 0.15.x`):** Call `bundle.set_use_isolating(false)` to prevent `\u{2068}`/`\u{2069}` directional isolate glyphs from breaking Discord markdown or Takumi card layout. Validate all `.ftl` strings against `takumi::uncovered_characters()` in CI.

## Project Skills Registry
- `.agents/skills/nebulosa-twilight-sqlx/SKILL.md` — Project-specific guide for `twilight 0.18`, `sqlx 0.9` Supavisor `:6543`, `turso 0.8`, `takumi 2.23`, and `fluent 0.17` conventions.
- Installed project skills under `.agents/skills/` (see `skills-lock.json`).
