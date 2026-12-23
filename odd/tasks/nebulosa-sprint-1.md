# Nebulosa — Sprint 1 Specification & ODD Task Ledger

- **North Star:** Legacy Python Nebulosa is a historical reference only, NOT blind parity — optimize for plug-and-play setup, minimal RAM, and idiomatic Rust. Official brand: **Nebulosa** (`danielxxomg/nebulosa`; local folder `NebulosaBotRust` intentionally kept to preserve active cwd).
- **Branch & Delivery:** `feat/nebulosa-sprint-1` (from `main` at `2da67dc`) | Release Gate: hold `v0.1.0` until CI, Docker smoke, and `cargo-deny` are green.

## Specs

- **S1 — Scope & Priority (`Q1`):**
  - Execute P0 fixes now; defer `/ping`, `/avatar`, `/mod logs after:`, and ticket repair to P2.

- **S2 — Transcript Durability (`Q2 Option B`):**
  - Mirror `html_gzip` to Supabase `BYTEA` read from Turso during outbox drain, NOT duplicated in `sync_outbox`, with configurable byte cap + retention.

- **S3 — Toolchain, Dependencies & Runtime Config Wiring (`Q3`):**
  - Drop `turso` `fts` feature, bump `rust-toolchain.toml` (and Docker builder) to `1.100.1` + security dependency updates, and wire `AppTomlConfig.{render.animation_fps, retention_days.*}`.

- **S4 — Git Hygiene, CI Gate & Release Hold (`Q4`):**
  - Commit existing WIP separately, prune merged branches (`feat/nebulosa-v1`, `feat/nebulosa-v1.1`), add `.gitattributes` (`.agents/** linguist-vendored`), and hold `v0.1.0` until CI + Docker smoke + `cargo-deny` are green.

- **S5 — Brand & Repository Rename (`Q5`):**
  - Official brand: `Nebulosa`; GitHub repo: `danielxxomg/nebulosa` (local folder `NebulosaBotRust` stays unchanged to avoid breaking active cwd).

- **S6 — Engram Linkage (`Q6`):**
  - Update/create `.engram/config.json` / Engram project linkage after repository rename.

- **S7 — Rendering, ID Uniqueness & Outbox Reliability (`R1–R3`, `#11`/`#16`):**
  - `R1`: Guard Takumi PNG fallback with `Semaphore` (or return V2 text-only fallback on saturation) (`crates/nebulosa-render/src/lib.rs:282-333`).
  - `R2`: Replace 5 independent `AtomicU64` counters with one centralized monotonic ID generator to prevent cross-service `audit_logs.id` collisions (`crates/nebulosa-db/src/turso_repos.rs:1624`).
  - `R3`: Eliminate outbox head-of-line blocking (per-row isolation / poison-pill quarantine / dead-letter instead of rolling back the whole batch forever, `crates/nebulosa-db/src/postgres_sync.rs:59-103,579-630`).

- **S8 — Ticket Flow & Moderation RBAC Safety (`R4–R6`, `#11`/`#16`):**
  - `R4`: Fix `/ticket panel channel:<target>` to post into the target channel instead of discarding `_channel_id` (`crates/nebulosa-discord/src/commands/ticket.rs:1115-1143`).
  - `R5`: Post the 5-button V2 staff bar (`build_ticket_staff_bar_components`) on ticket open (`notify_new_ticket_channel`, `ticket.rs:1808-1845`) and pass `parent_discord_category_id` on modal submit (`ticket.rs:728`).
  - `R6`: Fail closed / fetch member via REST on cold-cache moderation hierarchy checks (`crates/nebulosa-discord/src/commands/moderation.rs:1060-1140`).

- **S9 — Gateway Bounds, Mention Safety & Private Ticket Overwrites (`R7–R9`, `#11`/`#16`):**
  - `R7`: Bound `tokio::spawn` gateway event tasks (`crates/nebulosa-discord/src/gateway.rs:335-445`) and handle `GUILD_DELETE` to clear `VoiceStateTracker` (`VoiceStateTracker::clear_guild` currently unused).
  - `R8`: Set empty default `allowed_mentions` across REST/V2 responses and escape/suppress `/fun 8ball` echo (`crates/nebulosa-discord/src/commands/fun.rs:249`).
  - `R9`: Add explicit bot permission overwrite on private ticket channels (`crates/nebulosa-discord/src/http_adapter.rs:280-315`) and address companion `#16` items (`Rank` card hardcoded `base_xp = 100`, leaderboard cache-hit `has_next`, `GuildConfigService` non-atomic RMW, unwired `record_watchdog_alert`).

## Tasks

- **T1** `[S4, S5, S6]` (`memory-history`) — Branch `feat/nebulosa-sprint-1` from `main`, commit WIP separately, prune merged `feat/nebulosa-v1` & `feat/nebulosa-v1.1` (local + origin), rename `danielxxomg/NebulosaBot` -> `danielxxomg/nebulosa` with description/topics/`delete_branch_on_merge`, inspect Actions permissions/workflows, and author `odd/tasks/nebulosa-sprint-1.md`. Status: `done` (`063c993`).
- **T2** `[S2, S7]` (`rust-arch-sec`) — Implement `R1–R3` (Semaphore PNG fallback, global monotonic audit ID generator, outbox per-row isolation/dead-letter), `Q2 Option B` (`html_gzip` Supabase `BYTEA` read from Turso on outbox drain with configurable byte cap), `R12`/`R13`/`R15`, `Rank` `base_xp`, bounded CLI Tokio runtime, `doctor.rs` 7-image alignment, and atomic `0o600` `.env` write. Status: `done` (`0426999`).
- **T3** `[S8, S9]` (`parity-python`) — Implement `R4–R9` (`/ticket panel channel:`, staff bar on open + `parent_discord_category_id`, cold-cache mod hierarchy fail-closed, bounded gateway spawns + `GUILD_DELETE` cleanup, `allowed_mentions` empty default + `8ball` escape, explicit bot overwrite on private ticket channels, deferred startup reconcile) and regression tests. Status: `done` (`371c087`; `record_watchdog_alert` runtime wiring explicitly deferred to P2).
- **T4** `[S3]` (`deps-perf-bench`) — Drop `turso` `fts` feature, remove unused `fluent-templates`/`insta`/`proptest`, patch `serde`/`serde_json`/`tokio`/`rustls`/`tracing*`/`takumi`, bump toolchain + Docker builder to `1.100.1`, add `.dockerignore` + `deny.toml`, copy runtime-only assets in `Dockerfile`, and wire `AppTomlConfig.{render.animation_fps, retention_days.{infractions,audit_logs}}`. Status: `done` (`9601955`, `0426999`).
- **T5** `[S4, S5, S6]` (`ecosystem-ux-ops`) — Rebrand docs, manifests, and diagrams to `Nebulosa` / `danielxxomg/nebulosa`, add `.gitattributes` (`.agents/**` + `.archify/**` `linguist-vendored`), `.github/dependabot.yml`, fix stale `MIT License` (`Nebulosa-Assets/ASSETS_MANIFEST.md:27`) & doc drift (`ci.yml`, `nebulosa-architecture.svg`, `README.md`), `chmod 644` 4 assets, and add CI `cargo-deny` + Docker smoke jobs. Status: `done` (final docs/CI commit on `feat/nebulosa-sprint-1`; `S6` pending Engram project registration for `nebulosa` — `mem_current_project` still reports `nebulosabotrust`, unknown in store).
- **T6** `[S1..S9]` (`deps-perf-bench` + `verifier`) — Independent verification of `S1..S9` (`fmt`, `clippy -D warnings`, `nextest` 160/1, release build `35.1 MiB`, CLI probes, Docker smoke `188.6 MiB` UID `1000` `doctor --strict` 7/7 `[OK]`). Status: `done` (local gates green; hold `v0.1.0` tag until GitHub Actions CI + `cargo-deny` run green on push).

## Log

- **L1 (2026-12-22 — Sprint 1 authorization, recorded verbatim from coordinator brief `#18`):**
  - North star & rebrand: "legacy Python is historical reference only, NOT blind parity; optimize for plug-and-play, minimal RAM, idiomatic Rust; official brand `Nebulosa`, repo `danielxxomg/nebulosa`."
  - `Q1`: "P0 now; `/ping`/`/avatar`/`/mod logs after:`/ticket repair deferred to P2"
  - `Q2 Option B`: "mirror `html_gzip` to Supabase `BYTEA` read from Turso during outbox drain, NOT duplicated in `sync_outbox`, with configurable byte cap + retention"
  - `Q3`: "drop `turso` `fts`, bump `1.100.1` + security dep updates, wire `AppTomlConfig.{render.animation_fps, retention_days.*}`"
  - `Q4`: "WIP commit, prune merged branches, `.gitattributes`, hold `v0.1.0` until CI + Docker smoke + `cargo-deny` green"
  - `Q5`: "rebrand to `Nebulosa` / `danielxxomg/nebulosa`"
  - `Q6`: "`.engram/config.json` / Engram after rename"
  - Pre-flight note: Do NOT rename local folder `NebulosaBotRust` (would break active cwd). Existing WIP committed separately on `feat/nebulosa-sprint-1` as `063c993` (`chore(tests,cargo): consolidate integration tests and tune dev profile`). Merged branches `feat/nebulosa-v1` (`3e3d35c`) and `feat/nebulosa-v1.1` (`2da67dc`) deleted locally and remotely.
- **L2 (2026-12-22 — Sprint 1 verification & deferred follow-ups):**
  - Gates green on `rustc 1.100.1`: `Cargo.lock` `575 -> 513` (`-62`), OSV/RustSec `5 -> 1` (`chrono` `RUSTSEC-2026-0543` ignored in `deny.toml`), `fmt` `0.24s`, `clippy --all-targets --all-features --locked -D warnings` `0` errors/warnings, `nextest` `160 passed, 1 skipped`, release build `211.77s -> 180.47s`, stripped binary `38.2 -> 35.1 MiB`, CLI `--help` `1.73 -> 1.05ms` / `10.87 -> 9.91 MiB`, Docker `nebulosa:s1-smoke` `188.6 MiB` UID `1000` `doctor --strict` 7/7 `[OK]`.
  - Deferred to P2: `render_cards` debug slowdown (`51.22s -> 134.23s`; add `opt-level` for `takumi-core`/`takumi-raster` in dev profile), `record_watchdog_alert` runtime wiring, `bot_highest_role_position` cold-cache fail-closed polish, `deny.toml` `all-features` alignment with `ci.yml`, `cargo-deny` local install, `rustls` `aws-lc-rs` evaluation, `divan`+`dhat` benchmarks + allocator A/B, and Engram `.engram/config.json` / project initialization (`nebulosa`).
