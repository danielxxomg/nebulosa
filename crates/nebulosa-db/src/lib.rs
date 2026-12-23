//! Dual-database persistence adapter: local Turso primary + Supabase `sqlx` mirror.

mod dto;
mod migrations;
mod postgres_sync;
mod turso_repos;

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use nebulosa_app::{ClockPort, StoragePort, SystemClock};
use nebulosa_domain::GuildId;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use thiserror::Error;
use tokio::sync::{Mutex, Notify, watch};
use tokio::task::JoinHandle;
use turso::{Builder, Connection, Database};

pub use migrations::{POSTGRES_MIGRATION_0001, TURSO_MIGRATION_0001, TURSO_MIGRATION_0002};

/// Maximum Supabase Free Tier connection pool budget for the bot process.
pub const MAX_SUPABASE_CONNECTIONS: u32 = 5;

/// Default maximum `html_gzip` transcript payload size mirrored to Supabase (`1 MiB`).
pub const DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES: usize = 1_048_576;

/// Default maximum consecutive row-level failures before quarantining a poison outbox row.
pub const DEFAULT_MAX_OUTBOX_ATTEMPTS: u32 = 5;

const LOCAL_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const LIVE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Persistence adapter errors.
#[derive(Debug, Error)]
pub enum DbError {
    /// Local Turso database failure.
    #[error("turso error: {0}")]
    Turso(#[from] turso::Error),
    /// Remote Supabase Postgres failure.
    #[error("postgres error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// Outbox payload serialization failure.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    /// Local filesystem I/O error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Domain invariant validation failure.
    #[error(transparent)]
    Domain(#[from] nebulosa_domain::DomainError),
    /// Invalid persistence configuration.
    #[error("invalid db config: {0}")]
    InvalidConfig(String),
    /// Schema migration failure.
    #[error("migration error: {0}")]
    Migration(String),
    /// Corrupt or unexpected persisted column value.
    #[error("invalid persisted data: {0}")]
    InvalidData(String),
    /// Target entity did not exist for an update.
    #[error("entity not found: {0}")]
    NotFound(String),
}

/// Configuration for the Turso local primary and optional Supabase mirror.
#[derive(Debug, Clone)]
pub struct DbConfig {
    /// Filesystem path to the local Turso database file.
    pub turso_path: PathBuf,
    /// Optional Supabase Postgres URI (typically Supavisor `:6543`).
    pub supabase_url: Option<String>,
    /// Bounded Postgres pool size (`1..=5`).
    pub supabase_max_connections: u32,
    /// Maximum `html_gzip` transcript payload size mirrored to Supabase `BYTEA` (`0` = metadata only).
    pub transcript_sync_max_bytes: usize,
}

impl DbConfig {
    /// Validates Supavisor Free Tier connection bounds.
    ///
    /// # Errors
    ///
    /// Returns [`DbError::InvalidConfig`] when `supabase_max_connections` is
    /// `0` or exceeds [`MAX_SUPABASE_CONNECTIONS`].
    pub fn validate(&self) -> Result<(), DbError> {
        if self.supabase_max_connections == 0
            || self.supabase_max_connections > MAX_SUPABASE_CONNECTIONS
        {
            return Err(DbError::InvalidConfig(format!(
                "supabase_max_connections must be 1..={MAX_SUPABASE_CONNECTIONS}"
            )));
        }
        Ok(())
    }
}

/// Summary returned by a single outbox drain pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrainOutcome {
    /// Number of pending outbox records read from local Turso.
    pub fetched: usize,
    /// Number of records committed to Postgres and marked synced locally.
    pub synced: usize,
    /// Number of poison rows that hit a row-level error and were retried or quarantined.
    pub quarantined_or_failed: usize,
}

/// Summary returned by cold-start hydration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HydrationOutcome {
    /// Whether cold-start hydration restored from Supabase.
    pub hydrated: bool,
    /// Highest `sync_seq` watermark observed across hydrated tables.
    pub max_sync_seq: u64,
    /// Total rows inserted into local Turso during hydration.
    pub rows_restored: usize,
}

/// Configuration for the background async outbox drain and keepalive worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxWorkerConfig {
    /// Maximum outbox rows processed per Postgres transaction batch.
    pub batch_size: u32,
    /// Initial retry backoff delay after a failed Supabase drain.
    pub min_backoff: Duration,
    /// Maximum capped exponential backoff delay.
    pub max_backoff: Duration,
    /// Periodic fallback wake interval when no local notify fires.
    pub poll_interval: Duration,
    /// Keepalive `SELECT 1` cadence to keep Supabase Free Tier awake while active.
    pub keepalive_interval: Duration,
}

impl Default for OutboxWorkerConfig {
    fn default() -> Self {
        Self {
            batch_size: 100,
            min_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_mins(1),
            poll_interval: Duration::from_secs(5),
            keepalive_interval: Duration::from_hours(4),
        }
    }
}

/// Builds Supavisor `:6543`-safe `sqlx` connection options (`statement_cache_capacity(0)`).
///
/// # Errors
///
/// Returns [`DbError::Sqlx`] when `database_url` cannot be parsed.
pub fn build_pg_connect_options(database_url: &str) -> Result<PgConnectOptions, DbError> {
    let options = PgConnectOptions::from_str(database_url)?
        .statement_cache_capacity(0)
        .ssl_mode(PgSslMode::Require);
    Ok(options)
}

/// Builds a bounded Supavisor-safe [`PgPool`] (`max_connections <= 5`, `statement_cache_capacity(0)`).
///
/// # Errors
///
/// Returns [`DbError::InvalidConfig`] when `max_connections` is outside `1..=5`, or
/// [`DbError::Sqlx`] on parse failure.
pub fn build_pg_pool_lazy(database_url: &str, max_connections: u32) -> Result<PgPool, DbError> {
    if max_connections == 0 || max_connections > MAX_SUPABASE_CONNECTIONS {
        return Err(DbError::InvalidConfig(format!(
            "supabase_max_connections must be 1..={MAX_SUPABASE_CONNECTIONS}"
        )));
    }
    let opts = build_pg_connect_options(database_url)?;
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .connect_lazy_with(opts);
    Ok(pool)
}

/// Dual-database adapter facade implementing all `nebulosa_app` persistence ports.
#[derive(Clone)]
pub struct DualDbAdapter {
    config: DbConfig,
    db: Option<Database>,
    writer: Option<Arc<Mutex<Connection>>>,
    pg_pool: Option<PgPool>,
    outbox_notify: Arc<Notify>,
    clock: Arc<dyn ClockPort>,
}

impl std::fmt::Debug for DualDbAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DualDbAdapter")
            .field("turso_path", &self.config.turso_path)
            .field("has_pg_pool", &self.pg_pool.is_some())
            .finish_non_exhaustive()
    }
}

impl DualDbAdapter {
    /// Opens the local Turso database, configures `busy_timeout`, applies idempotent
    /// Turso migrations, and lazily configures the optional Supabase pool.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] when config validation, Turso open, or migration fails.
    pub async fn open(config: DbConfig) -> Result<Self, DbError> {
        Self::open_with_clock(config, Arc::new(SystemClock)).await
    }

    /// Opens an in-memory Turso database (`:memory:`) for tests or ephemeral usage.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] if opening or migrating `:memory:` fails.
    pub async fn open_in_memory() -> Result<Self, DbError> {
        Self::open(DbConfig {
            turso_path: PathBuf::from(":memory:"),
            supabase_url: None,
            supabase_max_connections: MAX_SUPABASE_CONNECTIONS,
            transcript_sync_max_bytes: DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        })
        .await
    }

    /// Opens [`DualDbAdapter`] with an injected deterministic [`ClockPort`].
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] when config validation, Turso open, or migration fails.
    pub async fn open_with_clock(
        config: DbConfig,
        clock: Arc<dyn ClockPort>,
    ) -> Result<Self, DbError> {
        config.validate()?;
        let pg_pool = match config.supabase_url.as_deref() {
            Some(url) => Some(build_pg_pool_lazy(url, config.supabase_max_connections)?),
            None => None,
        };

        if config.turso_path != Path::new(":memory:")
            && let Some(parent) = config.turso_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let path_str = config.turso_path.to_str().ok_or_else(|| {
            DbError::InvalidConfig("turso_path must be valid UTF-8 for turso::Builder".to_owned())
        })?;
        let db = Builder::new_local(path_str).build().await?;
        let mut writer_conn = db.connect()?;
        writer_conn.busy_timeout(LOCAL_BUSY_TIMEOUT)?;
        migrations::migrate_turso(&mut writer_conn, clock.now_epoch_ms()).await?;

        Ok(Self {
            config,
            db: Some(db),
            writer: Some(Arc::new(Mutex::new(writer_conn))),
            pg_pool,
            outbox_notify: Arc::new(Notify::new()),
            clock,
        })
    }

    /// Replaces the Postgres pool (useful in tests or custom pool lifetimes).
    #[must_use]
    pub fn with_pg_pool(mut self, pool: PgPool) -> Self {
        self.pg_pool = Some(pool);
        self
    }

    /// Replaces the clock implementation.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn ClockPort>) -> Self {
        self.clock = clock;
        self
    }

    /// Returns the configured local Turso path.
    #[must_use]
    pub fn turso_path(&self) -> &Path {
        &self.config.turso_path
    }

    /// Returns the optional Supabase Postgres pool.
    #[must_use]
    pub fn pg_pool(&self) -> Option<&PgPool> {
        self.pg_pool.as_ref()
    }

    /// Returns the shared [`Notify`] triggered after every local outbox commit.
    #[must_use]
    pub fn outbox_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.outbox_notify)
    }

    /// Runs local Turso schema migrations idempotently.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on Turso execution failure.
    pub async fn run_turso_migrations(&self) -> Result<(), DbError> {
        let writer_arc = self
            .writer
            .as_ref()
            .ok_or_else(|| DbError::InvalidConfig("turso writer not initialized".to_owned()))?;
        let mut conn = writer_arc.lock().await;
        migrations::migrate_turso(&mut conn, self.clock.now_epoch_ms()).await
    }

    /// Lists all applied Turso migration versions and names.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on query failure.
    pub async fn applied_turso_migrations(&self) -> Result<Vec<(i64, String)>, DbError> {
        let conn = self.read_conn()?;
        let mut rows = conn
            .query(
                "SELECT version, name FROM schema_migrations ORDER BY version ASC",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push((row.get::<i64>(0)?, row.get::<String>(1)?));
        }
        Ok(out)
    }

    /// Lists user tables present in the local Turso database.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on query failure.
    pub async fn list_turso_tables(&self) -> Result<Vec<String>, DbError> {
        let conn = self.read_conn()?;
        let mut rows = conn
            .query(
                "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name ASC",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push(row.get::<String>(0)?);
        }
        Ok(out)
    }

    /// Runs idempotent Postgres migrations against `pool`.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on SQL execution failure.
    pub async fn run_postgres_migrations(pool: &PgPool) -> Result<(), DbError> {
        migrations::migrate_postgres(pool, SystemClock.now_epoch_ms()).await
    }

    /// Checks whether `turso_path` requires cold-start hydration BEFORE opening Turso.
    ///
    /// # Errors
    ///
    /// Returns [`DbError::Io`] if metadata probing fails unexpectedly.
    pub fn should_hydrate_local_db(turso_path: &Path) -> Result<bool, DbError> {
        postgres_sync::should_hydrate_path(turso_path)
    }

    /// Hydrates a missing local Turso database from Supabase Postgres inside a
    /// `REPEATABLE READ` snapshot transaction before opening local storage.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] if pre-open checks, Postgres snapshot fetch, or local write fails.
    pub async fn hydrate_from_supabase_if_missing(
        config: &DbConfig,
    ) -> Result<HydrationOutcome, DbError> {
        config.validate()?;
        let pool = match config.supabase_url.as_deref() {
            Some(url) => Some(build_pg_pool_lazy(url, config.supabase_max_connections)?),
            None => None,
        };
        Self::hydrate_from_supabase_if_missing_with_pool(config, pool.as_ref(), 500).await
    }

    /// Hydrates a missing local Turso database using a caller-provided [`PgPool`] and page size.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on pre-open, Postgres, or local Turso write failure.
    pub async fn hydrate_from_supabase_if_missing_with_pool(
        config: &DbConfig,
        pg_pool: Option<&PgPool>,
        page_size: u32,
    ) -> Result<HydrationOutcome, DbError> {
        postgres_sync::hydrate_if_missing_with_pool(config, pg_pool, page_size).await
    }

    /// Drains up to `batch_limit` pending local outbox rows to Supabase Postgres using
    /// per-row transactions so poison rows quarantine without blocking healthy rows.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on connectivity/transient errors (backing off without burning attempts).
    pub async fn drain_outbox_once(&self, batch_limit: u32) -> Result<DrainOutcome, DbError> {
        postgres_sync::drain_once(self, batch_limit).await
    }

    /// Returns the number of local outbox rows quarantined after exceeding max retry attempts.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on query failure.
    pub async fn quarantined_outbox_count(&self) -> Result<u64, DbError> {
        self.count_quarantined_outbox().await
    }

    /// Purges up to `limit` inactive (`active = 0`) infractions older than `cutoff_epoch_ms`
    /// locally via CTE delete and emits outbox delete tombstones for Postgres.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on Turso execution failure.
    pub async fn purge_expired_infractions(
        &self,
        cutoff_epoch_ms: i64,
        limit: u32,
    ) -> Result<u64, DbError> {
        self.purge_expired_infractions_local(cutoff_epoch_ms, limit)
            .await
    }

    /// Purges up to `limit` audit log rows older than `cutoff_epoch_ms` locally via CTE delete
    /// and emits outbox delete tombstones for Postgres.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on Turso execution failure.
    pub async fn purge_expired_audit_logs(
        &self,
        cutoff_epoch_ms: i64,
        limit: u32,
    ) -> Result<u64, DbError> {
        self.purge_expired_audit_logs_local(cutoff_epoch_ms, limit)
            .await
    }

    /// Spawns the background outbox drain + exponential backoff + keepalive worker.
    #[must_use]
    pub fn spawn_outbox_worker(
        &self,
        config: OutboxWorkerConfig,
        shutdown: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        postgres_sync::spawn_worker(self.clone(), config, shutdown)
    }

    /// Executes a CTE-scoped expired transcript purge against Supabase Postgres.
    ///
    /// # Errors
    ///
    /// Returns [`DbError`] on Postgres failure.
    pub async fn purge_expired_postgres_transcripts(
        pool: &PgPool,
        guild_id: GuildId,
        cutoff_epoch_ms: i64,
        limit: u32,
    ) -> Result<u64, DbError> {
        postgres_sync::purge_expired_postgres(pool, guild_id, cutoff_epoch_ms, limit).await
    }

    /// Returns the CTE-scoped retention delete SQL used for Postgres.
    #[must_use]
    pub const fn postgres_transcript_retention_sql() -> &'static str {
        postgres_sync::POSTGRES_TRANSCRIPT_RETENTION_SQL
    }

    /// Returns the CTE-scoped retention delete SQL used for local Turso.
    #[must_use]
    pub const fn turso_transcript_retention_sql() -> &'static str {
        postgres_sync::TURSO_TRANSCRIPT_RETENTION_SQL
    }

    /// Computes bounded exponential backoff duration for failed outbox drains.
    #[must_use]
    pub fn compute_backoff_delay(
        attempt: u32,
        min_backoff: Duration,
        max_backoff: Duration,
    ) -> Duration {
        postgres_sync::compute_backoff(attempt, min_backoff, max_backoff)
    }
}

impl StoragePort for DualDbAdapter {
    fn backend_name(&self) -> &'static str {
        "turso-local+supabase-outbox"
    }
}

/// Runs a bounded (`<= 5s`) live `SELECT 1` connectivity probe against Supabase Postgres
/// using Supavisor-safe options (`statement_cache_capacity(0)`, `max_connections = 1`).
///
/// # Errors
///
/// Returns [`DbError`] when URI parsing fails, the probe times out, or Postgres rejects the query.
/// Returned error messages mask the URI and embedded password.
pub async fn probe_supabase_connection(database_url: &str) -> Result<(), DbError> {
    let pool = build_pg_pool_lazy(database_url, 1)
        .map_err(|err| DbError::InvalidConfig(sanitize_pg_error(&err.to_string(), database_url)))?;
    let query_fut = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&pool);
    let outcome = tokio::time::timeout(LIVE_PROBE_TIMEOUT, query_fut).await;
    let _ = tokio::time::timeout(Duration::from_millis(200), pool.close()).await;
    match outcome {
        Ok(Ok(1)) => Ok(()),
        Ok(Ok(other)) => Err(DbError::InvalidData(format!(
            "unexpected SELECT 1 result from Postgres: {other}"
        ))),
        Ok(Err(err)) => Err(DbError::InvalidData(sanitize_pg_error(
            &err.to_string(),
            database_url,
        ))),
        Err(_) => Err(DbError::InvalidData(
            "Supabase Postgres probe timed out after 5s".to_owned(),
        )),
    }
}

fn sanitize_pg_error(raw_err: &str, database_url: &str) -> String {
    let mut sanitized = raw_err.replace(database_url, "[REDACTED_URL]");
    if let Some((_, rest)) = database_url.trim().split_once("://") {
        let authority = rest.find('/').map_or(rest, |idx| &rest[..idx]);
        if let Some((userinfo, _)) = authority.rsplit_once('@')
            && let Some((_, password)) = userinfo.split_once(':')
            && !password.is_empty()
        {
            sanitized = sanitized.replace(password, "***");
        }
    }
    sanitized
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    #[tokio::test]
    async fn probe_supabase_connection_masks_password_on_error() {
        let bad_url = "postgresql://postgres:super_secret_pg_pw_999@127.0.0.1:1/postgres";
        let err = probe_supabase_connection(bad_url)
            .await
            .err()
            .map_or_else(String::new, |e| e.to_string());
        assert_ne!(err, "");
        assert!(!err.contains("super_secret_pg_pw_999"));

        let invalid_url = "not-a-valid-postgres-url:super_secret_pg_pw_999";
        let parse_err = probe_supabase_connection(invalid_url)
            .await
            .err()
            .map_or_else(String::new, |e| e.to_string());
        assert_ne!(parse_err, "");
        assert!(!parse_err.contains("super_secret_pg_pw_999"));
    }
}
