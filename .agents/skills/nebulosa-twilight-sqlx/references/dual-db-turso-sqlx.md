# Dual-DB Architecture: `turso 0.8.4` + `sqlx 0.9.1` (Supabase Free Tier)

Verified against `turso 0.8.4` (`tursodatabase/turso` `v0.8.4`), `COMPAT.md`, `sqlx 0.9.1`, and Supabase Free Tier limits.

## 1. Core Topology: Local-Primary + Transactional Outbox

`turso` has **no** Postgres replication protocol (`turso --features sync` talks only to Turso Cloud / `sqld`). Keep local Turso authoritative (`<1 ms` reads/writes, `0` Supabase read egress, full survival through Supabase 7-day inactivity pauses) and mirror asynchronously to Supabase Postgres:

```text
Domain Use Case ─▶ Turso Tx (Immediate/Concurrent)
                      ├─ Domain mutation (tables)
                      └─ INSERT INTO sync_outbox (seq, entity, entity_id, op, payload_json)
                            │ (tokio::sync::Notify + backoff)
                            ▼
                   Async Mirror Worker (sqlx PgPool -> Supavisor :6543)
                      └─ Idempotent UPSERT ... WHERE EXCLUDED.sync_seq > target.sync_seq
```

## 2. `turso 0.8.4` Setup & Concurrency

### Cargo Allocator Gotcha

`turso 0.8.4` sets `default = ["mimalloc", "fts", "simd"]` and declares `#[global_allocator] static GLOBAL: mimalloc::MiMalloc` whenever the `mimalloc` feature is enabled. Disable defaults explicitly:

```toml
turso = { version = "0.8.4", default-features = false, features = ["fts", "simd"] }
```

### Local Open & Transactions (`turso::transaction::TransactionBehavior`)

```rust
use turso::{Builder, Error, transaction::TransactionBehavior};

let db = Builder::new_local("/home/container/data/nebulosa.db")
    .build()
    .await?;
let mut conn = db.connect()?;
conn.busy_timeout(std::time::Duration::from_secs(5))?;

// Default WAL mode: serialize write transactions cleanly with Immediate
let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).await?;
tx.execute(
    "INSERT INTO sync_outbox (entity_type, entity_id, op, payload_json) VALUES (?1, ?2, ?3, ?4)",
    ("guild_config", guild_id_str, "upsert", payload_json),
).await?;
tx.commit().await?;
```

- `TransactionBehavior` variants: `Deferred`, `Immediate`, `Exclusive`, `Concurrent`.
- **MVCC (`TransactionBehavior::Concurrent`):** Requires `conn.execute("PRAGMA journal_mode = 'mvcc';", ()).await?` (note: MVCC is still experimental in `0.8.x`; when active, wrap `BEGIN CONCURRENT` blocks in a retry loop handling `Error::Busy(_)` and `Error::BusySnapshot(_)`).
- Use `conn.unchecked_transaction().await?` only when `&mut Connection` cannot be taken; prefer `&mut Connection` via a dedicated writer handle/pool or actor so nested transactions are prevented at compile time.

### Turso `COMPAT.md` Boundaries

Do **not** rely on unsupported SQLite features in `turso 0.8.4`:
- **Single-process access only:** Never open the same `.db` file from two OS processes simultaneously.
- **Unsupported DDL/SQL:** `WITHOUT ROWID`, `VACUUM`, `agg() FILTER (WHERE ...)`, `lag`/`lead`/`percent_rank`/custom window frames, `SELECT ... FOR UPDATE SKIP LOCKED`, legacy SQLite `FTS3/4/5` (use Turso FTS if enabled), and `PRAGMA data_version` / `mmap_size` / `defer_foreign_keys`.
- **Cross-dialect types:** Store Discord `u64` snowflakes consistently (signed `BIGINT`/`INTEGER` bitcast or `TEXT`) and timestamps as UTC epoch milliseconds (`BIGINT`/`INTEGER`) so SQLite and Postgres adapters share exact semantics without `TIMESTAMPTZ` coercion surprises.

## 3. `sqlx 0.9.1` + Supabase Free Tier (`:6543` Supavisor)

### Verified Free Tier Quotas & Connection Endpoints

- **Limits:** `500 MB` Postgres DB, `5 GB` uncached + `5 GB` cached egress/month, `1 GB` Storage, `7 days` inactivity auto-pause, `60` direct Postgres connections (IPv6-only on free tier), `200` Supavisor pooler clients / `15` default backend connections per role.
- **Endpoint choice:** Use **Supavisor Transaction Pooler (`:6543`)** for IPv4 compatibility and short-lived outbox bursts. Direct `:5432` is IPv6-only on Free Tier; Supavisor `:5432` Session mode holds one backend slot per pooled connection (use only if `LISTEN/NOTIFY` is required).

### Mandatory `PgConnectOptions` & `PgPoolOptions`

`sqlx` defaults `statement_cache_capacity` to `100`, which breaks Supavisor `:6543` transaction pooling (`prepared statement does not exist`). Set `0` and cap connections `<= 5`:

```rust
use std::str::FromStr;
use std::time::Duration;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{Connection, PgConnection};

let opts = PgConnectOptions::from_str(&database_url)?
    .statement_cache_capacity(0)
    .ssl_mode(PgSslMode::Require);

let pg_pool = PgPoolOptions::new()
    .max_connections(5)
    .acquire_timeout(Duration::from_secs(10))
    .connect_with(opts)
    .await?;
```

### `sqlx` Transactions (`Connection::transaction` vs `begin().await`)

`Connection::transaction` takes an async closure returning `BoxFuture`, whereas `pool.begin().await` / `conn.begin().await` returns a `Transaction` guard:

```rust
// Option A: Pool/connection begin + commit
let mut tx = pg_pool.begin().await?;
sqlx::query("DELETE FROM sync_checkpoint WHERE id = $1")
    .bind(1_i64)
    .execute(&mut *tx)
    .await?;
tx.commit().await?;

// Option B: Connection::transaction callback
async fn run_with_conn(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    conn.transaction(|tx| {
        Box::pin(async move {
            sqlx::query("SELECT 1").execute(&mut **tx).await?;
            Ok::<_, sqlx::Error>(())
        })
    })
    .await
}
```

*(Note: `sqlx`'s `sqlite` feature binds `libsqlite3-sys`, NOT `turso`. Keep `turso` and `sqlx` behind separate repository trait implementations in `nebulosa-db`.)*

## 4. Idempotent Upserts, Outbox Drain, Retention & Cold-Start Hydration

### Idempotent Outbox Upsert

Every local `sync_outbox` row carries a strictly monotonic `seq` (`INTEGER PRIMARY KEY AUTOINCREMENT`). Target tables in Supabase store `sync_seq BIGINT NOT NULL`:

```sql
INSERT INTO guild_configs (guild_id, locale, config_json, sync_seq, updated_at_ms)
VALUES ($1, $2, $3, $4, $5)
ON CONFLICT (guild_id) DO UPDATE
SET
    locale = EXCLUDED.locale,
    config_json = EXCLUDED.config_json,
    sync_seq = EXCLUDED.sync_seq,
    updated_at_ms = EXCLUDED.updated_at_ms
WHERE EXCLUDED.sync_seq > guild_configs.sync_seq;
```

- Retrying a batch after network drops or Supabase unpause never overwrites newer state (`WHERE EXCLUDED.sync_seq > target.sync_seq`).
- Mark local outbox rows `synced_at_ms` (or delete acknowledged batches) only after Postgres `tx.commit().await` succeeds.
- Keep a lightweight periodic keepalive (`SELECT 1` once every few hours while online) so Supabase Free Tier stays warm during normal bot operation, and degrade gracefully with exponential backoff when offline/paused.

### CTE-Scoped Retention Cleanup

Never issue unscoped deletes after checking for expired rows. Scope deletions inside a single CTE so unexpired transcripts/logs cannot be deleted accidentally:

```sql
WITH expired AS (
    SELECT id FROM ticket_transcripts
    WHERE created_at_ms < $1
    ORDER BY created_at_ms ASC
    LIMIT 500
)
DELETE FROM ticket_transcripts
WHERE id IN (SELECT id FROM expired);
```

### Cold-Start Hydration

On container boot (e.g., fresh Pterodactyl volume where `nebulosa.db` does not exist yet):
1. Check filesystem existence **before** opening `Builder::new_local` (which creates an empty file).
2. If missing and `DATABASE_URL` is configured, connect `pg_pool`, fetch snapshot tables in deterministic pages inside a `REPEATABLE READ` Postgres read transaction, insert into local Turso inside one `Immediate` transaction, and set `sync_outbox` / cursor watermark (`MAX(sync_seq)`).
3. Start Discord gateway shards **only after** hydration and local migrations succeed.
