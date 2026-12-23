<p align="center">
  <img src="Nebulosa-Assets/logo/Nebulosa-Banner-optimized.webp" alt="Nebulosa Banner" width="760" />
</p>

<h1 align="center">Nebulosa</h1>

<p align="center">
  <strong>Cosmic-tech multi-server Discord platform engineered in Rust</strong><br />
  Twilight Components V2 · Animated Takumi WebP Cards · Turso Local Primary + Supabase Async Mirror · 4-Locale Fluent i18n
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--only-9B5DE5.svg" alt="AGPL-3.0-only License" /></a>
  <img src="https://img.shields.io/badge/rust-MSRV%201.94%20%7C%20toolchain%201.100.1-A855F7.svg" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/twilight-0.18%20Components%20V2-00E5FF.svg" alt="Twilight 0.18" />
  <img src="https://img.shields.io/badge/locales-es%20%7C%20en%20%7C%20ja%20%7C%20zh--CN-FF2E97.svg" alt="Locales" />
</p>

---

Nebulosa (`danielxxomg/nebulosa`) is a multi-guild Discord community engine designed from the ground up with **cosmic-tech personality**, **sub-millisecond local reads**, and **strict Hexagonal Architecture**. It prioritizes **plug-and-play setup, minimal RAM, and idiomatic Rust** (the retired Python predecessor serves only as historical context), pairing an interactive visual surface (Components V2 + streaming animated WebP cards) with zero-ceremony operator ergonomics built for both local development and **Pterodactyl Rust eggs**.

## Highlights

- **Operator Comfort First (`nebulosa` CLI):** Guided `nebulosa setup` interactive wizard, preflight `nebulosa doctor` diagnostics (Discord, Turso, Supabase, fonts, and `.ftl` glyph parity), and graceful `nebulosa run` signal handling (`SIGINT` / `SIGTERM`).
- **Native Components V2 UI (`twilight 0.18`):** Zero legacy message embeds or stale `custom_id` fallbacks—uses `Container`, `Section`, `MediaGallery`, `TextDisplay`, `Separator`, `Label` modals, and `FileDisplay` attachments across `/setup`, `/doctor`, `/info`, `/help`, `/greeting`, `/mod`, `/ticket`, `/economy`, and `/fun`.
- **Animated Card Engine (`takumi 2.23`):** Streams animated WebP cards (`write_animation`) with `Semaphore`-bounded static PNG fallback inside `spawn_blocking` permits for low-RAM containers. Loads disk fonts (`Inter`, `NotoSansJP`, `NotoSansSC`, and `Twemoji.Mozilla` `COLRv0`) and dynamically orders font stacks per locale (`ja` vs `zh-CN`).
- **Local-First Dual-DB (`turso 0.8` + `sqlx 0.9`):** Embedded local Turso SQLite serves sub-millisecond reads/writes as the authoritative primary. Every mutation writes atomically to `sync_outbox` in the same local transaction and drains asynchronously with per-row isolation and idempotent `sync_seq` upserts to Supabase Postgres (`:6543` Supavisor transaction mode with `statement_cache_capacity(0)`). Ticket transcript `html_gzip` archives are read from Turso during outbox drain and mirrored to Supabase `BYTEA` up to the configurable byte cap (not duplicated in `sync_outbox`), with cold-start hydration when the local `.db` file is missing.
- **100% 4-Locale Parity (`fluent 0.17`):** Spanish (`es`), English (`en`), Japanese (`ja`), and Simplified Chinese (`zh-CN`) with `set_use_isolating(false)` and automated `takumi::uncovered_characters()` glyph audits in tests.

---

## Hexagonal Architecture

```mermaid
flowchart TB
    subgraph Drivers["Primary / Driving Adapters"]
        GW["nebulosa-discord\nTwilight 0.18 Gateway, REST & Components V2"]
        CLI["nebulosa-cli\nsetup · doctor · run"]
    end

    subgraph Core["Pure Core & Application Use Cases"]
        APP["nebulosa-app\nConfig · Greeting · Moderation · Tickets\nEconomy/Fun · Audit · Help · Translator · Moka L1"]
        DOM["nebulosa-domain\nZero-IO Entities, RBAC Matrix, Invariants"]
    end

    subgraph Driven["Secondary / Driven Adapters"]
        DB["nebulosa-db\nTurso Local Primary + Outbox + Supabase sqlx"]
        REND["nebulosa-render\nTakumi 2.23 Animated WebP / PNG + Fonts"]
    end

    GW --> APP
    CLI --> APP
    CLI --> DB
    CLI --> REND
    CLI --> GW
    APP --> DOM
    APP -. "Repository & Delivery Ports" .-> DB
    APP -. "CardRenderPort" .-> REND
    APP -. "DiscordGatewayPort & TicketChannelPort" .-> GW
```

### Workspace Crates

| Crate | Responsibility | Key Dependencies |
|---|---|---|
| [`crates/nebulosa-domain`](crates/nebulosa-domain) | Pure entities, snowflake IDs, RBAC permission matrix, validation rules | `thiserror` (zero IO) |
| [`crates/nebulosa-app`](crates/nebulosa-app) | Use-case services (`config_service`, `greetings`, `moderation`, `tickets`, `economy_fun`, `audit`, `help`), L1 `moka` cache, `Translator`, driven port traits | `moka`, `fluent`, `fluent-bundle`, `flate2` |
| [`crates/nebulosa-db`](crates/nebulosa-db) | Turso local DB (`default-features = false`), atomic `sync_outbox`, idempotent Supabase Postgres drain worker, cold-start hydration, retention cleanup | `turso`, `sqlx` |
| [`crates/nebulosa-render`](crates/nebulosa-render) | Takumi SVG/HTML-to-WebP/PNG card renderer, `Semaphore` worker pool, disk font loader, uncovered glyph verification | `takumi`, `tokio` |
| [`crates/nebulosa-discord`](crates/nebulosa-discord) | Multi-shard Gateway loop (`EventTypeFlags` pre-filtering), bounded `DefaultInMemoryCache`, Components V2 interaction & modal routing, REST adapters | `twilight-*`, `twilight-interactions` |
| [`crates/nebulosa-cli`](crates/nebulosa-cli) | `nebulosa` binary (`setup`, `doctor --live`, `run`), config loader, Pterodactyl startup preflight | `clap`, `inquire`, `toml`, `tracing-subscriber` |

> Exported Archify visual SVGs: [Architecture](docs/diagrams/nebulosa-architecture.svg) · [Dual-DB Dataflow](docs/diagrams/nebulosa-dual-db.svg) · [Schema ERD](docs/diagrams/nebulosa-erd.svg)

---

## Dual-DB Persistence & Sync Flow

```mermaid
sequenceDiagram
    participant D as "Discord Event / Slash Command"
    participant A as "nebulosa-app Service"
    participant T as "Turso Local DB (Primary)"
    participant O as "sync_outbox (Same TX)"
    participant W as "Async Outbox Worker"
    participant S as "Supabase Postgres (:6543)"

    Note over T,S: On cold start when local .db is missing, hydrate_from_supabase_if_missing restores tables + max sync_seq
    D->>A: Handle command or gateway event
    A->>T: BEGIN TRANSACTION
    T->>T: Mutate domain row (sync_seq = next)
    T->>O: Insert outbox payload atomically
    T-->>A: COMMIT (< 1ms local latency)
    A-->>D: Respond immediately via Components V2
    loop Background Drain + Keepalive
        W->>O: Fetch pending outbox batch
        W->>S: Idempotent upsert (WHERE EXCLUDED.sync_seq > target.sync_seq)
        S-->>W: Ack committed
        W->>O: Mark synced / increment retry on transient error
    end
```

### Schema Overview

```mermaid
erDiagram
    schema_migrations {
        bigint version PK
        text name
        bigint applied_at_epoch_ms
    }
    guild_configs {
        bigint guild_id PK
        text locale
        jsonb config_json
        bigint sync_seq
        bigint updated_at_epoch_ms
    }
    ticket_sequences {
        bigint guild_id PK
        bigint last_seq
        bigint sync_seq
        bigint updated_at_epoch_ms
    }
    ticket_categories {
        bigint guild_id PK
        bigint id PK
        text name
        integer position
        jsonb custom_fields_json
        bigint sync_seq
    }
    tickets {
        bigint guild_id PK
        bigint id PK
        bigint category_id
        bigint channel_id
        bigint author_id
        bigint parent_ticket_id
        text status
        bigint sequence_number
        bigint sync_seq
    }
    ticket_notes {
        bigint guild_id PK
        bigint ticket_id PK
        bigint id PK
        bigint author_id
        text content
        bigint sync_seq
    }
    ticket_transcripts {
        bigint id PK
        bigint guild_id
        bigint ticket_id
        text storage_key
        bytea html_gzip
        bigint byte_len
        bigint sync_seq
    }
    infractions {
        bigint guild_id PK
        bigint id PK
        bigint target_user_id
        bigint moderator_id
        text kind
        boolean active
        bigint expires_at_epoch_ms
        bigint sync_seq
    }
    member_economy {
        bigint guild_id PK
        bigint user_id PK
        bigint coins
        bigint xp
        bigint level
        bigint daily_streak
        bigint sync_seq
    }
    audit_logs {
        bigint guild_id PK
        bigint id PK
        jsonb payload_json
        bigint created_at_epoch_ms
        bigint sync_seq
    }
    sync_outbox {
        bigint seq PK
        bigint guild_id
        text entity_type
        text entity_id
        text op
        text payload_json
        bigint created_at_epoch_ms
        bigint synced_at_epoch_ms
    }

    guild_configs ||--o| ticket_sequences : sequences
    guild_configs ||--o{ ticket_categories : configures
    ticket_categories ||--o{ tickets : categorizes
    tickets ||--o{ ticket_notes : stores
    tickets ||--o| ticket_transcripts : archives
    guild_configs ||--o{ infractions : governs
    guild_configs ||--o{ member_economy : tracks
    guild_configs ||--o{ audit_logs : emits
    guild_configs ||--o{ sync_outbox : queues_local
```

> `sync_outbox` lives exclusively on the local Turso primary and drains asynchronously to Supabase Postgres (mirrored domain tables plus `schema_migrations`). Ticket transcript `html_gzip` blobs are read directly from Turso `ticket_transcripts` during drain up to `transcript_sync_max_bytes` rather than duplicated inside `sync_outbox`.

---

## Discord Modules & Slash Commands

| Command | Highlights |
|---|---|
| `/setup` | Interactive Components V2 control center for server locale (`es`, `en`, `ja`, `zh-CN`), admin setup policy, roles, channels, and bot permission preflight |
| `/config` | Granular guild settings (`view`, `thresholds`, `permissions`, `xp`, `retention`) for auto-escalation, RBAC role overrides, level roles, and ticket/daily settings |
| `/doctor` | Live server & runtime diagnostics checking Turso, Supabase mirror status, renderer status, guild modules, and required Discord permissions |
| `/info` | Cosmic server, member, and Nebulosa bot telemetry cards |
| `/help` | Case-insensitive multilingual autocomplete (`es`, `en`, `ja`, `zh-CN`) across all modules |
| `/greeting` | `config` and `preview` (`dry_run` WYSIWYG) for welcome/goodbye animated WebP cards with raid-safe bounded queue & V2 text fallback |
| `/mod` | `warn`, `unwarn`, `mute`, `unmute`, `kick`, `ban`, `tempban`, `unban`, `lock`, `unlock`, and `logs` with configurable auto-escalation thresholds, bot guards, and background expiry reaper |
| `/ticket` | Category `panel`, 3-custom-field modal intake, `open`, `subticket` (max depth 2), `category-edit`, `claim`/`unclaim`/`transfer`, `note`, `/ticket timer`, 36h warning + 48h auto-close, orphan reconciliation, and gzipped self-contained HTML transcripts |
| `/economy` | `daily` (48h rolling grace window), `coins`, Moka-cached paginated `leaderboard`, and animated `/economy rank` cards + passive anti-spam XP role sync |
| `/fun` | `dice`, `8ball`, and `/fun banana` featuring custom SVG/WebP cosmic variants (`banana_01`–`banana_05`) plus the isolated 1% legendary `dorada.webp` pool |

---

## Quick Start & Pterodactyl Deployment

### Prerequisites

- **Rust toolchain:** MSRV `1.94` (`edition = "2024"` in `Cargo.toml`); CI and Docker build pin **`1.100.1`** in [`rust-toolchain.toml`](rust-toolchain.toml)
- **Native build dependencies:** `gcc`, `libc6-dev`, `pkg-config` (required by `takumi`'s `libwebp-sys` encoder)
- **Assets:** Included under [`Nebulosa-Assets`](Nebulosa-Assets/ASSETS_MANIFEST.md)

### 1. Configure & Verify Locally

```bash
cp .env.example .env
cp nebulosa.example.toml nebulosa.toml

# Guided setup wizard (or edit .env directly)
cargo run --bin nebulosa -- setup

# Verify config, database, fonts, and locale parity (add --live to probe Supabase & Discord REST)
cargo run --bin nebulosa -- doctor --strict --live

# Launch Nebulosa
cargo run --bin nebulosa -- run
```

### 2. Docker / Pterodactyl Container

See the full **[Pterodactyl Rust Egg & Docker Deployment Guide](docs/PTERODACTYL.md)**, or build and run locally with the included [`Dockerfile`](Dockerfile) configured for `/home/container` persistent storage:

```bash
docker build -t nebulosa-bot:latest .
docker run --rm --env-file .env \
  -v "$(pwd)/data:/home/container/data" \
  nebulosa-bot:latest
```

Required `.env` variables (see [`.env.example`](.env.example)):

- `DISCORD_TOKEN` — Discord Bot Token
- `DISCORD_APPLICATION_ID` — Discord Application Snowflake ID
- `DEV_GUILD_ID` — Optional guild ID for instant command tree sync during development
- `TURSO_DB_PATH` — Local database path (defaults to `./data/nebulosa.db`, `/home/container/data/nebulosa.db` in Docker/Pterodactyl)
- `SUPABASE_DATABASE_URL` — Optional Supavisor `:6543` transaction pooler URI for cloud mirroring & cold-start hydration
- `NEBULOSA_ASSETS_DIR` — Path to `Nebulosa-Assets`
- `NEBULOSA_CONFIG_PATH` — Path to `nebulosa.toml`

---

## Verification & Quality Gates

All crates forbid `unsafe_code`, deny `.unwrap()` / `.expect()` / `dbg!()` / `todo!()`, and run under `clippy::pedantic`:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p nebulosa-render --test render_cards audits_uncovered_characters -- --nocapture
```

## License

Licensed under the [GNU Affero General Public License v3.0 (AGPL-3.0-only)](LICENSE).
