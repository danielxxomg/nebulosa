//! Idempotent schema migrations for local Turso and remote Supabase Postgres.

use sqlx::PgPool;
use turso::{Connection, transaction::TransactionBehavior};

use crate::DbError;

/// Embedded Turso initial migration SQL.
pub const TURSO_MIGRATION_0001: &str = include_str!("../migrations/turso/0001_initial.sql");

/// Embedded Turso outbox quarantine migration SQL.
pub const TURSO_MIGRATION_0002: &str =
    include_str!("../migrations/turso/0002_outbox_quarantine.sql");

/// Embedded Postgres initial migration SQL.
pub const POSTGRES_MIGRATION_0001: &str = include_str!("../migrations/postgres/0001_initial.sql");

const MIGRATION_V1_NAME: &str = "0001_initial";
const MIGRATION_V2_NAME: &str = "0002_outbox_quarantine";
const PG_MIGRATION_LOCK_KEY: i64 = 74_839_201;

pub(crate) async fn migrate_turso(conn: &mut Connection, now_epoch_ms: i64) -> Result<(), DbError> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at_epoch_ms INTEGER NOT NULL
        )",
        (),
    )
    .await?;

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;

    apply_turso_migration_if_missing(
        &tx,
        1,
        MIGRATION_V1_NAME,
        TURSO_MIGRATION_0001,
        now_epoch_ms,
    )
    .await?;
    apply_turso_migration_if_missing(
        &tx,
        2,
        MIGRATION_V2_NAME,
        TURSO_MIGRATION_0002,
        now_epoch_ms,
    )
    .await?;

    tx.commit().await?;
    Ok(())
}

async fn apply_turso_migration_if_missing(
    tx: &turso::transaction::Transaction<'_>,
    version: i64,
    name: &str,
    sql: &str,
    now_epoch_ms: i64,
) -> Result<(), DbError> {
    let mut rows = tx
        .query(
            "SELECT version FROM schema_migrations WHERE version = ?1",
            (version,),
        )
        .await?;
    let already_applied = rows.next().await?.is_some();
    while rows.next().await?.is_some() {}
    drop(rows);

    if !already_applied {
        for stmt in split_sql_statements(sql) {
            tx.execute(&stmt, ()).await?;
        }
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_epoch_ms) VALUES (?1, ?2, ?3)",
            (version, name, now_epoch_ms),
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn migrate_postgres(pool: &PgPool, now_epoch_ms: i64) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(PG_MIGRATION_LOCK_KEY)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version BIGINT PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at_epoch_ms BIGINT NOT NULL
        )",
    )
    .execute(&mut *tx)
    .await?;

    let already_applied: Option<i64> =
        sqlx::query_scalar("SELECT version FROM schema_migrations WHERE version = $1")
            .bind(1_i64)
            .fetch_optional(&mut *tx)
            .await?;

    if already_applied.is_none() {
        sqlx::raw_sql(POSTGRES_MIGRATION_0001)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO schema_migrations (version, name, applied_at_epoch_ms) \
             VALUES ($1, $2, $3) ON CONFLICT (version) DO NOTHING",
        )
        .bind(1_i64)
        .bind(MIGRATION_V1_NAME)
        .bind(now_epoch_ms)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

fn split_sql_statements(sql: &str) -> Vec<String> {
    let stripped: String = sql
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");

    stripped
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}
