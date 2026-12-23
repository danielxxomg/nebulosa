# Deploying Nebulosa on Pterodactyl

Nebulosa (`danielxxomg/nebulosa`) is packaged as a single native Rust binary (`nebulosa`) designed to run cleanly inside a Pterodactyl Rust Egg or container split under `/home/container`.

## 1. Container & Rust Egg Setup

### Option A: Official `Dockerfile` Image
The repository [`Dockerfile`](../Dockerfile) uses a two-stage build:
- **Builder (`rust:1.100.1-slim-bookworm`):** Installs `gcc`, `libc6-dev`, `pkg-config`, and `ca-certificates` (required to compile `libwebp-sys` for `takumi` animated WebP rendering) and compiles `cargo build --release --locked --bin nebulosa` (workspace MSRV is `1.94`; CI and Docker pin `1.100.1`).
- **Runtime (`debian:bookworm-slim`):** Installs `ca-certificates` and `tzdata`, creates the non-root `container` user with home `/home/container`, copies the binary to `/usr/local/bin/nebulosa`, copies the required runtime subset of `Nebulosa-Assets` (6 fonts + 7 images) to `/home/container/Nebulosa-Assets`, and starts with:
  ```text
  ENTRYPOINT ["nebulosa"]
  CMD ["run"]
  ```

### Option B: Generic Pterodactyl Rust Egg
If you build inside a generic Rust Egg instead of using the Docker image:
1. Ensure `gcc`, `libc6-dev`, and `pkg-config` are present in the build environment before running `cargo build --release --locked --bin nebulosa`.
2. Place the compiled binary (or install it on `PATH`), `Nebulosa-Assets/`, `nebulosa.toml`, and optional `.env` in `/home/container`.
3. Set the Egg startup command to:
   ```bash
   nebulosa run
   ```
   Or, to fail fast on broken credentials/connectivity before entering the Gateway loop:
   ```bash
   nebulosa doctor --strict --live && nebulosa run
   ```

## 2. Persistent Storage & `/home/container` Auto-Detection

When `/home/container` exists, Nebulosa automatically resolves its default paths to the Pterodactyl layout:

| Path Key | Pterodactyl Default | Purpose |
|---|---|---|
| `TURSO_DB_PATH` | `/home/container/data/nebulosa.db` | Authoritative local Turso primary database (`<1 ms` reads/writes) |
| `NEBULOSA_ASSETS_DIR` | `/home/container/Nebulosa-Assets` | Fonts (`Inter`, `NotoSansJP`, `NotoSansSC`, `Twemoji.Mozilla.ttf`) and card images |
| `NEBULOSA_CONFIG_PATH` | `/home/container/nebulosa.toml` | Runtime TOML configuration |
| `.env` | `/home/container/.env` | Optional file-based secrets (`0600` permissions when written by `nebulosa setup`) |

**Mount Requirement:** Ensure `/home/container/data` is backed by persistent Pterodactyl storage so `/home/container/data/nebulosa.db` survives container restarts.

**Cold-Start Hydration:** If `/home/container/data/nebulosa.db` does not exist on disk at startup and `SUPABASE_DATABASE_URL` is configured, `nebulosa run` automatically restores the local database from Supabase inside a `REPEATABLE READ` snapshot transaction before opening Turso or starting Discord shards. Ticket transcript `html_gzip` blobs are mirrored from local Turso during outbox drain (never duplicated inside `sync_outbox`) up to `transcript_sync_max_bytes`. Inactive infractions and audit logs are purged per TOML `[retention_days].{infractions,audit_logs}`, while ticket transcripts follow per-guild `/config retention transcript_days:`.

## 3. Environment Variables & `nebulosa.toml`

Process environment variables (set in Pterodactyl's **Startup / Variables** tab) always take precedence over `.env`.

### Required & Optional Environment Variables
```env
DISCORD_TOKEN=your-bot-token
DISCORD_APPLICATION_ID=123456789012345678
# Optional: set only for instant guild-scoped slash command sync during testing
# DEV_GUILD_ID=123456789012345678

TURSO_DB_PATH=/home/container/data/nebulosa.db
NEBULOSA_ASSETS_DIR=/home/container/Nebulosa-Assets
NEBULOSA_CONFIG_PATH=/home/container/nebulosa.toml
RUST_LOG=info,nebulosa=debug

# Optional cloud mirror (use Supavisor Transaction Pooler on port :6543)
SUPABASE_DATABASE_URL=postgresql://postgres.<ref>:<password>@aws-0-<region>.pooler.supabase.com:6543/postgres?sslmode=require
```

### Recommended `nebulosa.toml`
```toml
[runtime]
default_locale = "es" # es | en | ja | zh-CN

[database]
supabase_max_connections = 5 # Must stay 1..=5 for Supabase Free Tier
outbox_batch_size = 100
keepalive_interval_secs = 14400
transcript_sync_max_bytes = 1048576 # Mirror Turso html_gzip to Supabase BYTEA up to 1 MiB (0/over cap keeps metadata only)

[render]
max_concurrent_renders = 2 # Use 1 or 2 on tight Pterodactyl RAM splits
animation_fps = 24

[retention_days]
transcripts = 90
infractions = 365
audit_logs = 90
```

**Supavisor `:6543` Invariant:** Always use Supabase's **Transaction Pooler** (`:6543`) with `?sslmode=require`. Nebulosa automatically sets `statement_cache_capacity(0)` and clamps `supabase_max_connections` to `1..=5` to avoid exhausting Free Tier backend slots.

**Discord Gateway Intents:** In the Discord Developer Portal, enable **Server Members Intent** (`GUILD_MEMBERS`) alongside default guild, moderation, message, and voice state intents. Privileged **Message Content Intent** is **not** required.

## 4. Startup Preflight & Live Diagnostics

Use `nebulosa doctor` before or during container startup:

- **Offline config & asset check:**
  ```bash
  nebulosa doctor --strict
  ```
- **Full live connectivity check (Turso + Supabase `SELECT 1` + Discord REST `/users/@me`):**
  ```bash
  nebulosa doctor --strict --live
  ```
- **Runtime preflight dry-run:**
  ```bash
  nebulosa run --check-only
  ```

All diagnostics mask `DISCORD_TOKEN` (`abc***xyz`) and `SUPABASE_DATABASE_URL` (`postgresql://user:***@host:port/db`), and every live probe is bounded to a 5-second timeout.

## 5. Graceful `SIGTERM` Shutdown

When you click **Stop** or **Restart** in Pterodactyl, the daemon sends `SIGTERM` to the container process. `nebulosa run` handles both `SIGTERM` and `SIGINT` (`Ctrl-C`) by:
1. Broadcasting shutdown across internal tasks via a `tokio::sync::watch` channel.
2. Closing active Discord Gateway shards cleanly (draining close frames).
3. Allowing the background Supabase outbox worker to exit without leaving partial transactions.

Configure your Pterodactyl Egg **Stop Command** to `^C` or standard signal termination (`SIGTERM`) so the container shuts down cleanly without forceful `SIGKILL`.

## 6. Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| Build fails compiling `libwebp-sys` | Missing C compiler or headers (`cc` / `pkg-config`) | Install `gcc libc6-dev pkg-config` in the build container |
| `Supabase Postgres URI` warns about `:5432` | Direct/Session `:5432` URI used instead of Supavisor `:6543` | Copy the **Transaction Pooler** URI (`:6543?sslmode=require`) from Supabase Connect |
| `Nebulosa-Assets` check fails | `NEBULOSA_ASSETS_DIR` missing or incomplete | Verify `/home/container/Nebulosa-Assets` contains `assets/fonts/` and `assets/images/` |
| High memory spikes during join raids | Too many concurrent animated WebP renders | Set `max_concurrent_renders = 1` in `nebulosa.toml`; overflow requests degrade to static PNG |
| `nebulosa doctor --strict` exits non-zero | Missing/placeholder `DISCORD_TOKEN`, invalid `DISCORD_APPLICATION_ID`, or `:5432` warning | Provide real credentials in Pterodactyl variables or `.env` and switch to `:6543` |
| Missing member join/leave events | `Server Members Intent` disabled in Discord Developer Portal | Enable `GUILD_MEMBERS` under Bot -> Privileged Gateway Intents |
