//! Dual-database persistence adapter: local Turso primary + Supabase `sqlx` mirror.

use std::path::PathBuf;
use std::str::FromStr;

use nebulosa_app::StoragePort;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use thiserror::Error;

/// Maximum Supabase Free Tier connection pool budget for the bot process.
pub const MAX_SUPABASE_CONNECTIONS: u32 = 5;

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
    /// Invalid persistence configuration.
    #[error("invalid db config: {0}")]
    InvalidConfig(String),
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

/// Dual-database adapter facade implementing [`StoragePort`].
#[derive(Debug, Clone)]
pub struct DualDbAdapter {
    config: DbConfig,
}

impl DualDbAdapter {
    /// Creates a validated [`DualDbAdapter`] configuration handle.
    ///
    /// # Errors
    ///
    /// Returns [`DbError::InvalidConfig`] when configuration constraints fail.
    pub fn new(config: DbConfig) -> Result<Self, DbError> {
        config.validate()?;
        Ok(Self { config })
    }

    /// Returns the configured local Turso path.
    #[must_use]
    pub fn turso_path(&self) -> &std::path::Path {
        &self.config.turso_path
    }
}

impl StoragePort for DualDbAdapter {
    fn backend_name(&self) -> &'static str {
        "turso-local+supabase-outbox"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_turso_opens_and_supavisor_bounds_hold() -> Result<(), DbError> {
        let cfg = DbConfig {
            turso_path: PathBuf::from(":memory:"),
            supabase_url: None,
            supabase_max_connections: 5,
        };
        let adapter = DualDbAdapter::new(cfg)?;
        assert_eq!(adapter.backend_name(), "turso-local+supabase-outbox");

        let bad_cfg = DbConfig {
            turso_path: PathBuf::from(":memory:"),
            supabase_url: None,
            supabase_max_connections: 6,
        };
        assert!(DualDbAdapter::new(bad_cfg).is_err());

        let db = turso::Builder::new_local(":memory:").build().await?;
        let conn = db.connect()?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS smoke (id INTEGER PRIMARY KEY)",
            (),
        )
        .await?;
        let mut rows = conn.query("SELECT 1", ()).await?;
        assert!(rows.next().await?.is_some());

        let opts = build_pg_connect_options("postgresql://postgres:pw@localhost:6543/postgres")?;
        assert_eq!(opts.get_port(), 6543);
        Ok(())
    }
}
