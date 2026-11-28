---
name: nebulosa-twilight-sqlx
description: "Trigger: twilight, Components V2, turso, sqlx, Supavisor, takumi, fluent. Enforce NebulosaBotRust Discord, dual-DB, render, and i18n invariants."
license: AGPL-3.0-only
metadata:
  author: "danielxxomg"
  version: "1.0"
---

## Activation Contract

Activate when writing or reviewing NebulosaBotRust adapters for:
- Discord (`twilight 0.18.0`, `twilight-interactions 0.18.0`)
- Dual-DB persistence (`turso 0.8.4`, `sqlx 0.9.1`, Supabase Free Tier)
- Card rendering or i18n (`takumi 2.22.1`, `fluent 0.17`, `fluent-templates 0.15`)

## Hard Rules

- **Discord (`twilight 0.18.0`):** Install `rustls::crypto::ring::default_provider().install_default()` once at boot. Call `.flags(MessageFlags::IS_COMPONENTS_V2)` before `.components(...)` on `CreateMessage`; never mix top-level `content` or `embeds`. Sync clean commands via `twilight-interactions`; add zero legacy `custom_id` fallback.
- **Local DB (`turso 0.8.4`):** Disable `default-features` to prevent implicit `mimalloc` allocation. Respect `COMPAT.md` (no `WITHOUT ROWID`, `VACUUM`, `FILTER (WHERE)`, or `SKIP LOCKED`).
- **Cloud Mirror (`sqlx 0.9.1`):** Mutate domain tables and `sync_outbox` in one atomic Turso transaction. On Supavisor `:6543`, set `statement_cache_capacity(0)` and `max_connections <= 5`. Hydrate missing `.db` files from Supabase before starting gateway shards.
- **Rendering (`takumi 2.22.1`):** Load disk fonts once into `Arc<Fonts>` (`Inter`, `NotoSansJP`, `NotoSansSC`, `Twemoji.Mozilla` `COLRv0`). Stream with `write_animation` in `spawn_blocking` guarded by `Semaphore(1..=2)`. Order `FontFamily` dynamically for `ja` vs `zh-CN`.
- **i18n (`fluent 0.17`):** Call `bundle.set_use_isolating(false)` on all bundles (`es`, `en`, `ja`, `zh-CN`). Maintain 100% key parity and validate glyphs with `takumi::uncovered_characters()`.

## Decision Gates

| Scope | Reference | Verification |
|---|---|---|
| Discord Gateway, V2 UI, modals, commands | `references/twilight-018.md` | `twilight-validate` + snapshots |
| Turso SQL, MVCC, outbox, Supabase sync | `references/dual-db-turso-sqlx.md` | Turso test + outbox idempotency |
| Animated cards, fonts, `.ftl` locales | `references/takumi-fluent.md` | `uncovered_characters()` + render smoke |

## Execution Steps

1. Read the matching `references/` file before editing adapter code.
2. Isolate Discord models, dialect SQL, and renderers behind `nebulosa-app` ports.
3. Verify all `## Hard Rules` and run targeted `cargo test` checks.

## Output Contract

Return changed files, enforced stack invariants, and observed `cargo test` results.

## References

- `references/twilight-018.md` — `twilight 0.18.0` Components V2, `Shard`, cache flags, `twilight-interactions 0.18.0`.
- `references/dual-db-turso-sqlx.md` — `turso 0.8.4` MVCC/`COMPAT.md` and `sqlx 0.9.1` Supavisor `:6543` outbox/hydration.
- `references/takumi-fluent.md` — `takumi 2.22.1` `write_animation`/CJK/`COLRv0` and `fluent 0.17` / `fluent-templates 0.15`.
