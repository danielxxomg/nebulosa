//! Supabase Postgres async outbox drain, keepalive worker, hydration, and CTE retention.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nebulosa_app::{ClockPort, OutboxRepo, SystemClock};
use nebulosa_domain::{GuildId, OutboxEntity, OutboxOp, OutboxRecord};
use sqlx::{PgPool, Postgres, Row as PgRow, Transaction as PgTransaction};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use turso::transaction::{Transaction, TransactionBehavior};
use turso::{Builder, Value, params_from_iter};

use crate::dto::{
    DeleteEntityOutboxPayload, GuildConfigOutboxPayload, InfractionOutboxPayload,
    MemberEconomyOutboxPayload, TicketCategoryOutboxPayload, TicketNoteOutboxPayload,
    TicketOutboxPayload, TranscriptMetadataOutboxPayload, i64_to_u32, i64_to_u64, u64_to_i64,
};
use crate::migrations::migrate_turso;
use crate::{
    DEFAULT_MAX_OUTBOX_ATTEMPTS, DbConfig, DbError, DrainOutcome, DualDbAdapter, HydrationOutcome,
    OutboxWorkerConfig,
};

pub(crate) const POSTGRES_TRANSCRIPT_RETENTION_SQL: &str = "\
WITH expired AS (\
    SELECT id FROM ticket_transcripts \
    WHERE guild_id = $1 AND created_at_epoch_ms < $2 \
    ORDER BY created_at_epoch_ms ASC, id ASC \
    LIMIT $3\
) \
DELETE FROM ticket_transcripts \
WHERE guild_id = $1 AND id IN (SELECT id FROM expired)";

pub(crate) const TURSO_TRANSCRIPT_RETENTION_SQL: &str = "\
WITH expired AS (\
    SELECT id FROM ticket_transcripts \
    WHERE guild_id = ?1 AND created_at_epoch_ms < ?2 \
    ORDER BY created_at_epoch_ms ASC, id ASC \
    LIMIT ?3\
) \
DELETE FROM ticket_transcripts \
WHERE guild_id = ?1 AND id IN (SELECT id FROM expired)";

pub(crate) fn compute_backoff(
    attempt: u32,
    min_backoff: Duration,
    max_backoff: Duration,
) -> Duration {
    let shift = attempt.min(16);
    let factor = 1_u32.checked_shl(shift).unwrap_or(u32::MAX);
    min_backoff.saturating_mul(factor).min(max_backoff)
}

pub(crate) fn should_hydrate_path(turso_path: &Path) -> Result<bool, DbError> {
    if turso_path == Path::new(":memory:") {
        return Ok(false);
    }
    Ok(!turso_path.try_exists()?)
}

pub(crate) async fn drain_once(
    adapter: &DualDbAdapter,
    batch_limit: u32,
) -> Result<DrainOutcome, DbError> {
    let Some(pg_pool) = adapter.pg_pool() else {
        return Ok(DrainOutcome::default());
    };
    if batch_limit == 0 {
        return Ok(DrainOutcome::default());
    }

    let pending = adapter
        .fetch_pending(batch_limit)
        .await
        .map_err(|err| DbError::InvalidData(err.to_string()))?;
    if pending.is_empty() {
        return Ok(DrainOutcome::default());
    }

    let fetched = pending.len();
    let mut synced = 0usize;
    let mut quarantined_or_failed = 0usize;
    let mut failed_entities: HashSet<(GuildId, &str, &str)> = HashSet::new();

    // Isolate each outbox row in its own transaction so one poison row never
    // rolls back healthy rows or causes head-of-line blocking forever.
    for record in &pending {
        let now_ms = adapter.clock.now_epoch_ms();
        let Some(seq) = record.seq else {
            tracing::error!(
                entity = record.entity.as_str(),
                "pending outbox record missing seq"
            );
            quarantined_or_failed += 1;
            continue;
        };

        let entity_key = (
            record.guild_id,
            record.entity.as_str(),
            record.entity_id.as_str(),
        );
        if failed_entities.contains(&entity_key) {
            // Preserve per-entity ordering so a newer delete cannot leapfrog an
            // earlier failed upsert for the same record.
            quarantined_or_failed += 1;
            continue;
        }

        let mut pg_tx = pg_pool.begin().await?;
        match apply_outbox_record_pg(adapter, &mut pg_tx, record, seq).await {
            Ok(()) => {
                pg_tx.commit().await?;
                adapter
                    .mark_synced(&[seq], now_ms)
                    .await
                    .map_err(|err| DbError::InvalidData(err.to_string()))?;
                synced += 1;
            }
            Err(err) => {
                let _ = pg_tx.rollback().await;
                if is_row_poison_error(&err) {
                    failed_entities.insert(entity_key);
                    let newly_quarantined = adapter
                        .record_outbox_failure(
                            seq,
                            &err.to_string(),
                            DEFAULT_MAX_OUTBOX_ATTEMPTS,
                            now_ms,
                        )
                        .await?;
                    if newly_quarantined {
                        tracing::error!(
                            seq,
                            guild_id = %record.guild_id,
                            entity = record.entity.as_str(),
                            error = %err,
                            max_attempts = DEFAULT_MAX_OUTBOX_ATTEMPTS,
                            "quarantined poison outbox row after max retries"
                        );
                    } else {
                        tracing::warn!(
                            seq,
                            guild_id = %record.guild_id,
                            entity = record.entity.as_str(),
                            error = %err,
                            "isolated failing outbox row; continuing batch"
                        );
                    }
                    quarantined_or_failed += 1;
                } else {
                    return Err(err);
                }
            }
        }
    }

    Ok(DrainOutcome {
        fetched,
        synced,
        quarantined_or_failed,
    })
}

pub(crate) fn is_row_poison_error(err: &DbError) -> bool {
    match err {
        DbError::Json(_) | DbError::InvalidData(_) | DbError::Domain(_) => true,
        // Class 42 (syntax/insufficient_privilege/undefined_table) is operational and
        // must trigger backoff rather than quarantining valid records.
        DbError::Sqlx(sqlx::Error::Database(db_err)) => db_err
            .code()
            .is_some_and(|code| code.starts_with("22") || code.starts_with("23")),
        DbError::Turso(_)
        | DbError::Sqlx(_)
        | DbError::Io(_)
        | DbError::InvalidConfig(_)
        | DbError::Migration(_)
        | DbError::NotFound(_) => false,
    }
}

pub(crate) fn select_transcript_blob_for_sync(
    guild_id: GuildId,
    storage_key: &str,
    local_blob: Option<Vec<u8>>,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    if max_bytes == 0 {
        return None;
    }
    match local_blob {
        Some(bytes) if bytes.len() <= max_bytes => Some(bytes),
        Some(bytes) => {
            tracing::warn!(
                %guild_id,
                storage_key,
                byte_len = bytes.len(),
                max_bytes,
                "transcript html_gzip exceeds transcript_sync_max_bytes; mirroring metadata only"
            );
            None
        }
        None => None,
    }
}

async fn apply_outbox_record_pg(
    adapter: &DualDbAdapter,
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    seq: u64,
) -> Result<(), DbError> {
    let sync_seq = u64_to_i64(seq, "sync_outbox.seq")?;
    match record.entity {
        OutboxEntity::GuildConfig => apply_guild_config_pg(tx, record, sync_seq).await,
        OutboxEntity::TicketCategory => apply_ticket_category_pg(tx, record, sync_seq).await,
        OutboxEntity::Ticket => apply_ticket_pg(tx, record, sync_seq).await,
        OutboxEntity::TicketNote => apply_ticket_note_pg(tx, record, sync_seq).await,
        OutboxEntity::Infraction => apply_infraction_pg(tx, record, sync_seq).await,
        OutboxEntity::MemberEconomy => apply_member_economy_pg(tx, record, sync_seq).await,
        OutboxEntity::TranscriptMetadata => {
            apply_transcript_pg(adapter, tx, record, sync_seq).await
        }
        OutboxEntity::AuditLog => apply_audit_log_pg(tx, record, sync_seq).await,
    }
}

async fn apply_guild_config_pg(
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    match record.op {
        OutboxOp::Upsert => {
            let p: GuildConfigOutboxPayload = serde_json::from_str(&record.payload_json)?;
            sqlx::query(
                "INSERT INTO guild_configs (guild_id, locale, config_json, sync_seq, updated_at_epoch_ms) \
                 VALUES ($1, $2, $3::jsonb, $4, $5) \
                 ON CONFLICT (guild_id) DO UPDATE SET \
                     locale = EXCLUDED.locale, \
                     config_json = EXCLUDED.config_json, \
                     sync_seq = EXCLUDED.sync_seq, \
                     updated_at_epoch_ms = EXCLUDED.updated_at_epoch_ms \
                 WHERE EXCLUDED.sync_seq > guild_configs.sync_seq",
            )
            .bind(p.guild_id)
            .bind(p.locale)
            .bind(p.config_json)
            .bind(sync_seq)
            .bind(p.updated_at_epoch_ms)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let d: DeleteEntityOutboxPayload = serde_json::from_str(&record.payload_json)?;
            sqlx::query("DELETE FROM guild_configs WHERE guild_id = $1 AND sync_seq < $2")
                .bind(d.guild_id)
                .bind(sync_seq)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

async fn apply_ticket_category_pg(
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    match record.op {
        OutboxOp::Upsert => {
            let p: TicketCategoryOutboxPayload = serde_json::from_str(&record.payload_json)?;
            sqlx::query(
                "INSERT INTO ticket_categories \
                 (id, guild_id, name, emoji, description, position, custom_fields_json, sync_seq, updated_at_epoch_ms) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, $9) \
                 ON CONFLICT (guild_id, id) DO UPDATE SET \
                     name = EXCLUDED.name, \
                     emoji = EXCLUDED.emoji, \
                     description = EXCLUDED.description, \
                     position = EXCLUDED.position, \
                     custom_fields_json = EXCLUDED.custom_fields_json, \
                     sync_seq = EXCLUDED.sync_seq, \
                     updated_at_epoch_ms = EXCLUDED.updated_at_epoch_ms \
                 WHERE EXCLUDED.sync_seq > ticket_categories.sync_seq",
            )
            .bind(p.id)
            .bind(p.guild_id)
            .bind(p.name)
            .bind(p.emoji)
            .bind(p.description)
            .bind(p.position)
            .bind(p.custom_fields_json)
            .bind(sync_seq)
            .bind(p.updated_at_epoch_ms)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let d: DeleteEntityOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let id = d
                .id
                .ok_or_else(|| DbError::InvalidData("missing category id in delete".to_owned()))?;
            sqlx::query(
                "DELETE FROM ticket_categories WHERE guild_id = $1 AND id = $2 AND sync_seq < $3",
            )
            .bind(d.guild_id)
            .bind(id)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn apply_ticket_pg(
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    match record.op {
        OutboxOp::Upsert => {
            let p: TicketOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let depth_i16 = i16::try_from(p.depth)
                .map_err(|_| DbError::InvalidData("ticket depth out of i16 range".to_owned()))?;
            sqlx::query(
                "INSERT INTO tickets (
                    id, guild_id, category_id, channel_id, author_id, sequence_number,
                    status, claimed_by, parent_ticket_id, depth, subject,
                    opened_at_epoch_ms, last_activity_epoch_ms, closed_at_epoch_ms,
                    scheduled_close_by, scheduled_close_at_epoch_ms, scheduled_close_reason,
                    sync_seq, updated_at_epoch_ms
                 ) VALUES (
                    $1, $2, $3, $4, $5, $6,
                    $7, $8, $9, $10, $11,
                    $12, $13, $14,
                    $15, $16, $17,
                    $18, $19
                 )
                 ON CONFLICT (guild_id, id) DO UPDATE SET
                    category_id = EXCLUDED.category_id,
                    channel_id = EXCLUDED.channel_id,
                    author_id = EXCLUDED.author_id,
                    sequence_number = EXCLUDED.sequence_number,
                    status = EXCLUDED.status,
                    claimed_by = EXCLUDED.claimed_by,
                    parent_ticket_id = EXCLUDED.parent_ticket_id,
                    depth = EXCLUDED.depth,
                    subject = EXCLUDED.subject,
                    opened_at_epoch_ms = EXCLUDED.opened_at_epoch_ms,
                    last_activity_epoch_ms = EXCLUDED.last_activity_epoch_ms,
                    closed_at_epoch_ms = EXCLUDED.closed_at_epoch_ms,
                    scheduled_close_by = EXCLUDED.scheduled_close_by,
                    scheduled_close_at_epoch_ms = EXCLUDED.scheduled_close_at_epoch_ms,
                    scheduled_close_reason = EXCLUDED.scheduled_close_reason,
                    sync_seq = EXCLUDED.sync_seq,
                    updated_at_epoch_ms = EXCLUDED.updated_at_epoch_ms
                 WHERE EXCLUDED.sync_seq > tickets.sync_seq",
            )
            .bind(p.id)
            .bind(p.guild_id)
            .bind(p.category_id)
            .bind(p.channel_id)
            .bind(p.author_id)
            .bind(p.sequence_number)
            .bind(p.status)
            .bind(p.claimed_by)
            .bind(p.parent_ticket_id)
            .bind(depth_i16)
            .bind(p.subject)
            .bind(p.opened_at_epoch_ms)
            .bind(p.last_activity_epoch_ms)
            .bind(p.closed_at_epoch_ms)
            .bind(p.scheduled_close_by)
            .bind(p.scheduled_close_at_epoch_ms)
            .bind(p.scheduled_close_reason)
            .bind(sync_seq)
            .bind(p.updated_at_epoch_ms)
            .execute(&mut **tx)
            .await?;

            sqlx::query(
                "INSERT INTO ticket_sequences (guild_id, last_seq, sync_seq, updated_at_epoch_ms) \
                 VALUES ($1, $2, $3, $4) \
                 ON CONFLICT (guild_id) DO UPDATE SET \
                     last_seq = GREATEST(ticket_sequences.last_seq, EXCLUDED.last_seq), \
                     sync_seq = GREATEST(ticket_sequences.sync_seq, EXCLUDED.sync_seq), \
                     updated_at_epoch_ms = EXCLUDED.updated_at_epoch_ms",
            )
            .bind(p.guild_id)
            .bind(p.sequence_number)
            .bind(sync_seq)
            .bind(p.updated_at_epoch_ms)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let d: DeleteEntityOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let id =
                d.id.ok_or_else(|| DbError::InvalidData("missing ticket id in delete".to_owned()))?;
            sqlx::query("DELETE FROM tickets WHERE guild_id = $1 AND id = $2 AND sync_seq < $3")
                .bind(d.guild_id)
                .bind(id)
                .bind(sync_seq)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

async fn apply_ticket_note_pg(
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    match record.op {
        OutboxOp::Upsert => {
            let p: TicketNoteOutboxPayload = serde_json::from_str(&record.payload_json)?;
            sqlx::query(
                "INSERT INTO ticket_notes \
                 (id, ticket_id, guild_id, author_id, content, created_at_epoch_ms, sync_seq) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (guild_id, ticket_id, id) DO UPDATE SET \
                     author_id = EXCLUDED.author_id, \
                     content = EXCLUDED.content, \
                     created_at_epoch_ms = EXCLUDED.created_at_epoch_ms, \
                     sync_seq = EXCLUDED.sync_seq \
                 WHERE EXCLUDED.sync_seq > ticket_notes.sync_seq",
            )
            .bind(p.id)
            .bind(p.ticket_id)
            .bind(p.guild_id)
            .bind(p.author_id)
            .bind(p.content)
            .bind(p.created_at_epoch_ms)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let d: DeleteEntityOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let id =
                d.id.ok_or_else(|| DbError::InvalidData("missing note id in delete".to_owned()))?;
            let ticket_id = d.ticket_id.ok_or_else(|| {
                DbError::InvalidData("missing ticket_id in note delete".to_owned())
            })?;
            sqlx::query(
                "DELETE FROM ticket_notes \
                 WHERE guild_id = $1 AND ticket_id = $2 AND id = $3 AND sync_seq < $4",
            )
            .bind(d.guild_id)
            .bind(ticket_id)
            .bind(id)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn apply_infraction_pg(
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    match record.op {
        OutboxOp::Upsert => {
            let p: InfractionOutboxPayload = serde_json::from_str(&record.payload_json)?;
            sqlx::query(
                "INSERT INTO infractions (
                    id, guild_id, target_user_id, moderator_id, kind, reason, active,
                    duration_secs, expires_at_epoch_ms, created_at_epoch_ms,
                    revoked_at_epoch_ms, revoked_by, sync_seq, updated_at_epoch_ms
                 ) VALUES (
                    $1, $2, $3, $4, $5, $6, $7,
                    $8, $9, $10,
                    $11, $12, $13, $14
                 )
                 ON CONFLICT (guild_id, id) DO UPDATE SET
                    target_user_id = EXCLUDED.target_user_id,
                    moderator_id = EXCLUDED.moderator_id,
                    kind = EXCLUDED.kind,
                    reason = EXCLUDED.reason,
                    active = EXCLUDED.active,
                    duration_secs = EXCLUDED.duration_secs,
                    expires_at_epoch_ms = EXCLUDED.expires_at_epoch_ms,
                    created_at_epoch_ms = EXCLUDED.created_at_epoch_ms,
                    revoked_at_epoch_ms = EXCLUDED.revoked_at_epoch_ms,
                    revoked_by = EXCLUDED.revoked_by,
                    sync_seq = EXCLUDED.sync_seq,
                    updated_at_epoch_ms = EXCLUDED.updated_at_epoch_ms
                 WHERE EXCLUDED.sync_seq > infractions.sync_seq",
            )
            .bind(p.id)
            .bind(p.guild_id)
            .bind(p.target_user_id)
            .bind(p.moderator_id)
            .bind(p.kind)
            .bind(p.reason)
            .bind(p.active)
            .bind(p.duration_secs)
            .bind(p.expires_at_epoch_ms)
            .bind(p.created_at_epoch_ms)
            .bind(p.revoked_at_epoch_ms)
            .bind(p.revoked_by)
            .bind(sync_seq)
            .bind(p.updated_at_epoch_ms)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let d: DeleteEntityOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let id = d.id.ok_or_else(|| {
                DbError::InvalidData("missing infraction id in delete".to_owned())
            })?;
            sqlx::query(
                "DELETE FROM infractions WHERE guild_id = $1 AND id = $2 AND sync_seq < $3",
            )
            .bind(d.guild_id)
            .bind(id)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn apply_member_economy_pg(
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    match record.op {
        OutboxOp::Upsert => {
            let p: MemberEconomyOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let _ = i64_to_u32(p.level, "member_economy.level")?;
            let _ = i64_to_u32(p.daily_streak, "member_economy.daily_streak")?;
            sqlx::query(
                "INSERT INTO member_economy (
                    guild_id, user_id, coins, xp, level, daily_streak,
                    last_daily_claim_epoch_ms, last_xp_epoch_ms, updated_at_epoch_ms, sync_seq
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                 ON CONFLICT (guild_id, user_id) DO UPDATE SET
                    coins = EXCLUDED.coins,
                    xp = EXCLUDED.xp,
                    level = EXCLUDED.level,
                    daily_streak = EXCLUDED.daily_streak,
                    last_daily_claim_epoch_ms = EXCLUDED.last_daily_claim_epoch_ms,
                    last_xp_epoch_ms = EXCLUDED.last_xp_epoch_ms,
                    updated_at_epoch_ms = EXCLUDED.updated_at_epoch_ms,
                    sync_seq = EXCLUDED.sync_seq
                 WHERE EXCLUDED.sync_seq > member_economy.sync_seq",
            )
            .bind(p.guild_id)
            .bind(p.user_id)
            .bind(p.coins)
            .bind(p.xp)
            .bind(p.level)
            .bind(p.daily_streak)
            .bind(p.last_daily_claim_epoch_ms)
            .bind(p.last_xp_epoch_ms)
            .bind(p.updated_at_epoch_ms)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let d: DeleteEntityOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let uid = d
                .user_id
                .ok_or_else(|| DbError::InvalidData("missing user_id in delete".to_owned()))?;
            sqlx::query(
                "DELETE FROM member_economy WHERE guild_id = $1 AND user_id = $2 AND sync_seq < $3",
            )
            .bind(d.guild_id)
            .bind(uid)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn apply_transcript_pg(
    adapter: &DualDbAdapter,
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    match record.op {
        OutboxOp::Upsert => {
            let p: TranscriptMetadataOutboxPayload = serde_json::from_str(&record.payload_json)?;
            // Option B: read html_gzip directly from local Turso during drain so blobs
            // are never duplicated inside sync_outbox, honoring transcript_sync_max_bytes.
            let local_blob = adapter
                .load_local_transcript_blob(record.guild_id, &p.storage_key)
                .await?;
            let html_gzip = select_transcript_blob_for_sync(
                record.guild_id,
                &p.storage_key,
                local_blob,
                adapter.config.transcript_sync_max_bytes,
            );
            sqlx::query(
                "INSERT INTO ticket_transcripts \
                 (guild_id, ticket_id, storage_key, html_gzip, byte_len, created_at_epoch_ms, sync_seq) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (storage_key) DO UPDATE SET \
                     guild_id = EXCLUDED.guild_id, \
                     ticket_id = EXCLUDED.ticket_id, \
                     html_gzip = EXCLUDED.html_gzip, \
                     byte_len = EXCLUDED.byte_len, \
                     created_at_epoch_ms = EXCLUDED.created_at_epoch_ms, \
                     sync_seq = EXCLUDED.sync_seq \
                 WHERE EXCLUDED.sync_seq > ticket_transcripts.sync_seq",
            )
            .bind(p.guild_id)
            .bind(p.ticket_id)
            .bind(p.storage_key)
            .bind(html_gzip)
            .bind(p.byte_len)
            .bind(p.created_at_epoch_ms)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let d: DeleteEntityOutboxPayload = serde_json::from_str(&record.payload_json)?;
            let key = d.storage_key.unwrap_or_else(|| record.entity_id.clone());
            sqlx::query(
                "DELETE FROM ticket_transcripts \
                 WHERE guild_id = $1 AND storage_key = $2 AND sync_seq < $3",
            )
            .bind(d.guild_id)
            .bind(key)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn apply_audit_log_pg(
    tx: &mut PgTransaction<'_, Postgres>,
    record: &OutboxRecord,
    sync_seq: i64,
) -> Result<(), DbError> {
    let json_val: serde_json::Value = serde_json::from_str(&record.payload_json)?;
    match record.op {
        OutboxOp::Upsert => {
            let id = json_val
                .get("id")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(sync_seq);
            let created_ms = json_val
                .get("created_at_epoch_ms")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(record.created_at_epoch_ms);
            sqlx::query(
                "INSERT INTO audit_logs (id, guild_id, payload_json, created_at_epoch_ms, sync_seq) \
                 VALUES ($1, $2, $3::jsonb, $4, $5) \
                 ON CONFLICT (guild_id, id) DO UPDATE SET \
                     payload_json = EXCLUDED.payload_json, \
                     created_at_epoch_ms = EXCLUDED.created_at_epoch_ms, \
                     sync_seq = EXCLUDED.sync_seq \
                 WHERE EXCLUDED.sync_seq > audit_logs.sync_seq",
            )
            .bind(id)
            .bind(record.guild_id.to_db_i64())
            .bind(&record.payload_json)
            .bind(created_ms)
            .bind(sync_seq)
            .execute(&mut **tx)
            .await?;
        }
        OutboxOp::Delete => {
            let id = json_val
                .get("id")
                .and_then(serde_json::Value::as_i64)
                .ok_or_else(|| DbError::InvalidData("missing audit_log id in delete".to_owned()))?;
            sqlx::query("DELETE FROM audit_logs WHERE guild_id = $1 AND id = $2 AND sync_seq < $3")
                .bind(record.guild_id.to_db_i64())
                .bind(id)
                .bind(sync_seq)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

pub(crate) fn spawn_worker(
    adapter: DualDbAdapter,
    config: OutboxWorkerConfig,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let notify = adapter.outbox_notifier();
        let mut consecutive_failures: u32 = 0;
        let mut keepalive_tick = tokio::time::interval(config.keepalive_interval);
        keepalive_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut poll_tick = tokio::time::interval(config.poll_interval);
        poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            if *shutdown.borrow() {
                break;
            }

            if adapter.pg_pool().is_some() {
                loop {
                    if *shutdown.borrow() {
                        return;
                    }
                    match adapter.drain_outbox_once(config.batch_size).await {
                        Ok(outcome) => {
                            consecutive_failures = 0;
                            if outcome.fetched < config.batch_size as usize {
                                break;
                            }
                        }
                        Err(err) => {
                            let delay = compute_backoff(
                                consecutive_failures,
                                config.min_backoff,
                                config.max_backoff,
                            );
                            consecutive_failures = consecutive_failures.saturating_add(1);
                            tracing::warn!(
                                error = %err,
                                attempt = consecutive_failures,
                                backoff_ms = delay.as_millis(),
                                "outbox drain failed; retaining local queue and backing off"
                            );
                            tokio::select! {
                                () = tokio::time::sleep(delay) => {}
                                _ = shutdown.changed() => {
                                    if *shutdown.borrow() {
                                        return;
                                    }
                                }
                            }
                            break;
                        }
                    }
                }
            }

            tokio::select! {
                () = notify.notified() => {}
                _ = poll_tick.tick() => {}
                _ = keepalive_tick.tick() => {
                    if let Some(pg_pool) = adapter.pg_pool()
                        && let Err(err) = sqlx::query("SELECT 1").execute(pg_pool).await
                    {
                        tracing::warn!(error = %err, "supabase keepalive ping failed");
                    }
                }
                res = shutdown.changed() => {
                    if res.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    })
}

pub(crate) async fn purge_expired_postgres(
    pool: &PgPool,
    guild_id: GuildId,
    cutoff_epoch_ms: i64,
    limit: u32,
) -> Result<u64, DbError> {
    if limit == 0 {
        return Ok(0);
    }
    let res = sqlx::query(POSTGRES_TRANSCRIPT_RETENTION_SQL)
        .bind(guild_id.to_db_i64())
        .bind(cutoff_epoch_ms)
        .bind(i64::from(limit))
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

struct SnapshotGuildConfigRow {
    guild_id: i64,
    locale: String,
    config_json: String,
    sync_seq: i64,
    updated_at_epoch_ms: i64,
}

struct SnapshotTicketSequenceRow {
    guild_id: i64,
    last_seq: i64,
    sync_seq: i64,
    updated_at_epoch_ms: i64,
}

struct SnapshotCategoryRow {
    id: i64,
    guild_id: i64,
    name: String,
    emoji: Option<String>,
    description: Option<String>,
    position: i32,
    custom_fields_json: String,
    sync_seq: i64,
    updated_at_epoch_ms: i64,
}

struct SnapshotTicketRow {
    id: i64,
    guild_id: i64,
    category_id: i64,
    channel_id: Option<i64>,
    author_id: i64,
    sequence_number: i64,
    status: String,
    claimed_by: Option<i64>,
    parent_ticket_id: Option<i64>,
    depth: i16,
    subject: String,
    opened_at_epoch_ms: i64,
    last_activity_epoch_ms: i64,
    closed_at_epoch_ms: Option<i64>,
    scheduled_close_by: Option<i64>,
    scheduled_close_at_epoch_ms: Option<i64>,
    scheduled_close_reason: Option<String>,
    sync_seq: i64,
    updated_at_epoch_ms: i64,
}

struct SnapshotNoteRow {
    id: i64,
    ticket_id: i64,
    guild_id: i64,
    author_id: i64,
    content: String,
    created_at_epoch_ms: i64,
    sync_seq: i64,
}

struct SnapshotInfractionRow {
    id: i64,
    guild_id: i64,
    target_user_id: i64,
    moderator_id: i64,
    kind: String,
    reason: String,
    active: bool,
    duration_secs: Option<i64>,
    expires_at_epoch_ms: Option<i64>,
    created_at_epoch_ms: i64,
    revoked_at_epoch_ms: Option<i64>,
    revoked_by: Option<i64>,
    sync_seq: i64,
    updated_at_epoch_ms: i64,
}

struct SnapshotEconomyRow {
    guild_id: i64,
    user_id: i64,
    coins: i64,
    xp: i64,
    level: i64,
    daily_streak: i64,
    last_daily_claim_epoch_ms: Option<i64>,
    last_xp_epoch_ms: Option<i64>,
    updated_at_epoch_ms: i64,
    sync_seq: i64,
}

struct SnapshotTranscriptRow {
    guild_id: i64,
    ticket_id: i64,
    storage_key: String,
    html_gzip: Option<Vec<u8>>,
    byte_len: i64,
    created_at_epoch_ms: i64,
    sync_seq: i64,
}

struct SnapshotAuditLogRow {
    id: i64,
    guild_id: i64,
    payload_json: String,
    created_at_epoch_ms: i64,
    sync_seq: i64,
}

struct SnapshotData {
    guild_configs: Vec<SnapshotGuildConfigRow>,
    ticket_sequences: Vec<SnapshotTicketSequenceRow>,
    ticket_categories: Vec<SnapshotCategoryRow>,
    tickets: Vec<SnapshotTicketRow>,
    ticket_notes: Vec<SnapshotNoteRow>,
    infractions: Vec<SnapshotInfractionRow>,
    member_economy: Vec<SnapshotEconomyRow>,
    ticket_transcripts: Vec<SnapshotTranscriptRow>,
    audit_logs: Vec<SnapshotAuditLogRow>,
    max_sync_seq: i64,
}

impl SnapshotData {
    fn total_rows(&self) -> usize {
        self.guild_configs.len()
            + self.ticket_sequences.len()
            + self.ticket_categories.len()
            + self.tickets.len()
            + self.ticket_notes.len()
            + self.infractions.len()
            + self.member_economy.len()
            + self.ticket_transcripts.len()
            + self.audit_logs.len()
    }
}

pub(crate) async fn hydrate_if_missing_with_pool(
    config: &DbConfig,
    pg_pool: Option<&PgPool>,
    page_size: u32,
) -> Result<HydrationOutcome, DbError> {
    config.validate()?;
    if !should_hydrate_path(&config.turso_path)? {
        return Ok(HydrationOutcome::default());
    }
    let Some(pool) = pg_pool else {
        return Ok(HydrationOutcome::default());
    };

    let page_len = page_size.max(1);

    // Fetch deterministic snapshot pages inside a REPEATABLE READ read-only transaction
    // BEFORE opening or creating the local Turso file.
    let mut pg_tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *pg_tx)
        .await?;

    let snapshot = fetch_postgres_snapshot(&mut pg_tx, page_len).await?;
    pg_tx.commit().await?;

    let now_ms = SystemClock.now_epoch_ms();
    let rows_restored = snapshot.total_rows();
    let max_sync_seq = snapshot.max_sync_seq;

    if let Err(err) = hydrate_local_turso_file(&config.turso_path, snapshot, now_ms).await {
        cleanup_partial_turso_files(&config.turso_path);
        return Err(err);
    }

    Ok(HydrationOutcome {
        hydrated: true,
        max_sync_seq: if max_sync_seq > 0 {
            i64_to_u64(max_sync_seq, "max_sync_seq")?
        } else {
            0
        },
        rows_restored,
    })
}

async fn hydrate_local_turso_file(
    turso_path: &Path,
    snapshot: SnapshotData,
    now_ms: i64,
) -> Result<(), DbError> {
    if let Some(parent) = turso_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let path_str = turso_path.to_str().ok_or_else(|| {
        DbError::InvalidConfig("turso_path must be valid UTF-8 for turso::Builder".to_owned())
    })?;
    let db = Builder::new_local(path_str).build().await?;
    let mut conn = db.connect()?;
    conn.busy_timeout(Duration::from_secs(5))?;

    migrate_turso(&mut conn, now_ms).await?;

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    write_snapshot_into_turso(&tx, snapshot, now_ms).await?;
    tx.commit().await?;
    Ok(())
}

fn cleanup_partial_turso_files(turso_path: &Path) {
    let _ = std::fs::remove_file(turso_path);
    let wal_path = PathBuf::from(format!("{}-wal", turso_path.display()));
    let shm_path = PathBuf::from(format!("{}-shm", turso_path.display()));
    let _ = std::fs::remove_file(wal_path);
    let _ = std::fs::remove_file(shm_path);
}

async fn write_snapshot_into_turso(
    tx: &Transaction<'_>,
    snapshot: SnapshotData,
    now_ms: i64,
) -> Result<(), DbError> {
    let max_sync_seq = snapshot.max_sync_seq;
    write_config_and_ticket_snapshot(
        tx,
        snapshot.guild_configs,
        snapshot.ticket_sequences,
        snapshot.ticket_categories,
        snapshot.tickets,
        snapshot.ticket_notes,
    )
    .await?;
    write_mod_economy_transcript_snapshot(
        tx,
        snapshot.infractions,
        snapshot.member_economy,
        snapshot.ticket_transcripts,
        snapshot.audit_logs,
    )
    .await?;

    // Advance sync_outbox AUTOINCREMENT watermark past max_sync_seq so future local mutations
    // satisfy `WHERE EXCLUDED.sync_seq > target.sync_seq` in Supabase Postgres.
    if max_sync_seq > 0 {
        tx.execute(
            "INSERT INTO sync_outbox \
             (seq, guild_id, entity_type, entity_id, op, payload_json, created_at_epoch_ms, synced_at_epoch_ms) \
             VALUES (?1, 1, 'guild_config', '__hydration_watermark__', 'upsert', '{}', ?2, ?2)",
            (max_sync_seq, now_ms),
        )
        .await?;
        tx.execute("DELETE FROM sync_outbox WHERE seq = ?1", (max_sync_seq,))
            .await?;
    }
    Ok(())
}

async fn write_config_and_ticket_snapshot(
    tx: &Transaction<'_>,
    guild_configs: Vec<SnapshotGuildConfigRow>,
    ticket_sequences: Vec<SnapshotTicketSequenceRow>,
    ticket_categories: Vec<SnapshotCategoryRow>,
    tickets: Vec<SnapshotTicketRow>,
    ticket_notes: Vec<SnapshotNoteRow>,
) -> Result<(), DbError> {
    for row in guild_configs {
        tx.execute(
            "INSERT INTO guild_configs (guild_id, locale, config_json, sync_seq, updated_at_epoch_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                row.guild_id,
                row.locale,
                row.config_json,
                row.sync_seq,
                row.updated_at_epoch_ms,
            ),
        )
        .await?;
    }
    for row in ticket_sequences {
        tx.execute(
            "INSERT INTO ticket_sequences (guild_id, last_seq, sync_seq, updated_at_epoch_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            (
                row.guild_id,
                row.last_seq,
                row.sync_seq,
                row.updated_at_epoch_ms,
            ),
        )
        .await?;
    }
    for row in ticket_categories {
        tx.execute(
            "INSERT INTO ticket_categories \
             (id, guild_id, name, emoji, description, position, custom_fields_json, sync_seq, updated_at_epoch_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params_from_iter([
                Value::Integer(row.id),
                Value::Integer(row.guild_id),
                Value::Text(row.name),
                Value::from(row.emoji),
                Value::from(row.description),
                Value::Integer(i64::from(row.position)),
                Value::Text(row.custom_fields_json),
                Value::Integer(row.sync_seq),
                Value::Integer(row.updated_at_epoch_ms),
            ]),
        )
        .await?;
    }
    for row in tickets {
        tx.execute(
            "INSERT INTO tickets (
                id, guild_id, category_id, channel_id, author_id, sequence_number,
                status, claimed_by, parent_ticket_id, depth, subject,
                opened_at_epoch_ms, last_activity_epoch_ms, closed_at_epoch_ms,
                scheduled_close_by, scheduled_close_at_epoch_ms, scheduled_close_reason,
                sync_seq, updated_at_epoch_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params_from_iter([
                Value::Integer(row.id),
                Value::Integer(row.guild_id),
                Value::Integer(row.category_id),
                Value::from(row.channel_id),
                Value::Integer(row.author_id),
                Value::Integer(row.sequence_number),
                Value::Text(row.status),
                Value::from(row.claimed_by),
                Value::from(row.parent_ticket_id),
                Value::Integer(i64::from(row.depth)),
                Value::Text(row.subject),
                Value::Integer(row.opened_at_epoch_ms),
                Value::Integer(row.last_activity_epoch_ms),
                Value::from(row.closed_at_epoch_ms),
                Value::from(row.scheduled_close_by),
                Value::from(row.scheduled_close_at_epoch_ms),
                Value::from(row.scheduled_close_reason),
                Value::Integer(row.sync_seq),
                Value::Integer(row.updated_at_epoch_ms),
            ]),
        )
        .await?;
    }
    for row in ticket_notes {
        tx.execute(
            "INSERT INTO ticket_notes \
             (id, ticket_id, guild_id, author_id, content, created_at_epoch_ms, sync_seq) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (
                row.id,
                row.ticket_id,
                row.guild_id,
                row.author_id,
                row.content,
                row.created_at_epoch_ms,
                row.sync_seq,
            ),
        )
        .await?;
    }
    Ok(())
}

async fn write_mod_economy_transcript_snapshot(
    tx: &Transaction<'_>,
    infractions: Vec<SnapshotInfractionRow>,
    member_economy: Vec<SnapshotEconomyRow>,
    ticket_transcripts: Vec<SnapshotTranscriptRow>,
    audit_logs: Vec<SnapshotAuditLogRow>,
) -> Result<(), DbError> {
    for row in infractions {
        tx.execute(
            "INSERT INTO infractions (
                id, guild_id, target_user_id, moderator_id, kind, reason, active,
                duration_secs, expires_at_epoch_ms, created_at_epoch_ms,
                revoked_at_epoch_ms, revoked_by, sync_seq, updated_at_epoch_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params_from_iter([
                Value::Integer(row.id),
                Value::Integer(row.guild_id),
                Value::Integer(row.target_user_id),
                Value::Integer(row.moderator_id),
                Value::Text(row.kind),
                Value::Text(row.reason),
                Value::Integer(i64::from(row.active)),
                Value::from(row.duration_secs),
                Value::from(row.expires_at_epoch_ms),
                Value::Integer(row.created_at_epoch_ms),
                Value::from(row.revoked_at_epoch_ms),
                Value::from(row.revoked_by),
                Value::Integer(row.sync_seq),
                Value::Integer(row.updated_at_epoch_ms),
            ]),
        )
        .await?;
    }
    for row in member_economy {
        let _ = i64_to_u32(row.level, "member_economy.level")?;
        let _ = i64_to_u32(row.daily_streak, "member_economy.daily_streak")?;
        tx.execute(
            "INSERT INTO member_economy (
                guild_id, user_id, coins, xp, level, daily_streak,
                last_daily_claim_epoch_ms, last_xp_epoch_ms, updated_at_epoch_ms, sync_seq
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params_from_iter([
                Value::Integer(row.guild_id),
                Value::Integer(row.user_id),
                Value::Integer(row.coins),
                Value::Integer(row.xp),
                Value::Integer(row.level),
                Value::Integer(row.daily_streak),
                Value::from(row.last_daily_claim_epoch_ms),
                Value::from(row.last_xp_epoch_ms),
                Value::Integer(row.updated_at_epoch_ms),
                Value::Integer(row.sync_seq),
            ]),
        )
        .await?;
    }
    for row in ticket_transcripts {
        tx.execute(
            "INSERT INTO ticket_transcripts \
             (guild_id, ticket_id, storage_key, html_gzip, byte_len, created_at_epoch_ms, sync_seq) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params_from_iter([
                Value::Integer(row.guild_id),
                Value::Integer(row.ticket_id),
                Value::Text(row.storage_key),
                Value::from(row.html_gzip),
                Value::Integer(row.byte_len),
                Value::Integer(row.created_at_epoch_ms),
                Value::Integer(row.sync_seq),
            ]),
        )
        .await?;
    }
    for row in audit_logs {
        tx.execute(
            "INSERT INTO audit_logs \
             (id, guild_id, payload_json, created_at_epoch_ms, sync_seq) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                row.id,
                row.guild_id,
                row.payload_json,
                row.created_at_epoch_ms,
                row.sync_seq,
            ),
        )
        .await?;
    }
    Ok(())
}

async fn fetch_paged<T, F>(
    tx: &mut PgTransaction<'_, Postgres>,
    sql: &'static str,
    page_len: u32,
    max_sync_seq: &mut i64,
    mut map_row: F,
) -> Result<Vec<T>, DbError>
where
    F: FnMut(&sqlx::postgres::PgRow) -> Result<(T, i64), DbError>,
{
    let page_limit = i64::from(page_len);
    let page_usize = page_len as usize;
    let mut out = Vec::new();
    let mut offset = 0_i64;

    loop {
        let rows = sqlx::query(sql)
            .bind(page_limit)
            .bind(offset)
            .fetch_all(&mut **tx)
            .await?;
        let count = rows.len();
        for row in &rows {
            let (item, seq) = map_row(row)?;
            *max_sync_seq = (*max_sync_seq).max(seq);
            out.push(item);
        }
        if count < page_usize {
            break;
        }
        offset += page_limit;
    }
    Ok(out)
}

async fn fetch_postgres_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
) -> Result<SnapshotData, DbError> {
    let mut max_sync_seq = 0_i64;
    let guild_configs = fetch_guild_configs_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let ticket_sequences = fetch_ticket_sequences_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let ticket_categories =
        fetch_ticket_categories_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let tickets = fetch_tickets_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let ticket_notes = fetch_ticket_notes_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let infractions = fetch_infractions_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let member_economy = fetch_member_economy_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let ticket_transcripts =
        fetch_ticket_transcripts_snapshot(tx, page_len, &mut max_sync_seq).await?;
    let audit_logs = fetch_audit_logs_snapshot(tx, page_len, &mut max_sync_seq).await?;

    Ok(SnapshotData {
        guild_configs,
        ticket_sequences,
        ticket_categories,
        tickets,
        ticket_notes,
        infractions,
        member_economy,
        ticket_transcripts,
        audit_logs,
        max_sync_seq,
    })
}

async fn fetch_guild_configs_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotGuildConfigRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT guild_id, locale, config_json::TEXT, sync_seq, updated_at_epoch_ms \
         FROM guild_configs ORDER BY guild_id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(3)?;
            Ok((
                SnapshotGuildConfigRow {
                    guild_id: r.try_get(0)?,
                    locale: r.try_get(1)?,
                    config_json: r.try_get(2)?,
                    sync_seq: seq,
                    updated_at_epoch_ms: r.try_get(4)?,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_ticket_sequences_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotTicketSequenceRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT guild_id, last_seq, sync_seq, updated_at_epoch_ms \
         FROM ticket_sequences ORDER BY guild_id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(2)?;
            Ok((
                SnapshotTicketSequenceRow {
                    guild_id: r.try_get(0)?,
                    last_seq: r.try_get(1)?,
                    sync_seq: seq,
                    updated_at_epoch_ms: r.try_get(3)?,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_ticket_categories_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotCategoryRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT id, guild_id, name, emoji, description, position, custom_fields_json::TEXT, sync_seq, updated_at_epoch_ms \
         FROM ticket_categories ORDER BY guild_id ASC, id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(7)?;
            Ok((
                SnapshotCategoryRow {
                    id: r.try_get(0)?,
                    guild_id: r.try_get(1)?,
                    name: r.try_get(2)?,
                    emoji: r.try_get(3)?,
                    description: r.try_get(4)?,
                    position: r.try_get(5)?,
                    custom_fields_json: r.try_get(6)?,
                    sync_seq: seq,
                    updated_at_epoch_ms: r.try_get(8)?,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_tickets_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotTicketRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT id, guild_id, category_id, channel_id, author_id, sequence_number, \
         status, claimed_by, parent_ticket_id, depth, subject, opened_at_epoch_ms, \
         last_activity_epoch_ms, closed_at_epoch_ms, scheduled_close_by, \
         scheduled_close_at_epoch_ms, scheduled_close_reason, sync_seq, updated_at_epoch_ms \
         FROM tickets ORDER BY guild_id ASC, id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(17)?;
            Ok((
                SnapshotTicketRow {
                    id: r.try_get(0)?,
                    guild_id: r.try_get(1)?,
                    category_id: r.try_get(2)?,
                    channel_id: r.try_get(3)?,
                    author_id: r.try_get(4)?,
                    sequence_number: r.try_get(5)?,
                    status: r.try_get(6)?,
                    claimed_by: r.try_get(7)?,
                    parent_ticket_id: r.try_get(8)?,
                    depth: r.try_get(9)?,
                    subject: r.try_get(10)?,
                    opened_at_epoch_ms: r.try_get(11)?,
                    last_activity_epoch_ms: r.try_get(12)?,
                    closed_at_epoch_ms: r.try_get(13)?,
                    scheduled_close_by: r.try_get(14)?,
                    scheduled_close_at_epoch_ms: r.try_get(15)?,
                    scheduled_close_reason: r.try_get(16)?,
                    sync_seq: seq,
                    updated_at_epoch_ms: r.try_get(18)?,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_ticket_notes_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotNoteRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT id, ticket_id, guild_id, author_id, content, created_at_epoch_ms, sync_seq \
         FROM ticket_notes ORDER BY guild_id ASC, ticket_id ASC, id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(6)?;
            Ok((
                SnapshotNoteRow {
                    id: r.try_get(0)?,
                    ticket_id: r.try_get(1)?,
                    guild_id: r.try_get(2)?,
                    author_id: r.try_get(3)?,
                    content: r.try_get(4)?,
                    created_at_epoch_ms: r.try_get(5)?,
                    sync_seq: seq,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_infractions_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotInfractionRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT id, guild_id, target_user_id, moderator_id, kind, reason, active, \
         duration_secs, expires_at_epoch_ms, created_at_epoch_ms, revoked_at_epoch_ms, \
         revoked_by, sync_seq, updated_at_epoch_ms \
         FROM infractions ORDER BY guild_id ASC, id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(12)?;
            Ok((
                SnapshotInfractionRow {
                    id: r.try_get(0)?,
                    guild_id: r.try_get(1)?,
                    target_user_id: r.try_get(2)?,
                    moderator_id: r.try_get(3)?,
                    kind: r.try_get(4)?,
                    reason: r.try_get(5)?,
                    active: r.try_get(6)?,
                    duration_secs: r.try_get(7)?,
                    expires_at_epoch_ms: r.try_get(8)?,
                    created_at_epoch_ms: r.try_get(9)?,
                    revoked_at_epoch_ms: r.try_get(10)?,
                    revoked_by: r.try_get(11)?,
                    sync_seq: seq,
                    updated_at_epoch_ms: r.try_get(13)?,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_member_economy_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotEconomyRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT guild_id, user_id, coins, xp, level, daily_streak, \
         last_daily_claim_epoch_ms, last_xp_epoch_ms, updated_at_epoch_ms, sync_seq \
         FROM member_economy ORDER BY guild_id ASC, user_id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(9)?;
            Ok((
                SnapshotEconomyRow {
                    guild_id: r.try_get(0)?,
                    user_id: r.try_get(1)?,
                    coins: r.try_get(2)?,
                    xp: r.try_get(3)?,
                    level: r.try_get(4)?,
                    daily_streak: r.try_get(5)?,
                    last_daily_claim_epoch_ms: r.try_get(6)?,
                    last_xp_epoch_ms: r.try_get(7)?,
                    updated_at_epoch_ms: r.try_get(8)?,
                    sync_seq: seq,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_ticket_transcripts_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotTranscriptRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT guild_id, ticket_id, storage_key, html_gzip, byte_len, created_at_epoch_ms, sync_seq \
         FROM ticket_transcripts ORDER BY id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(6)?;
            Ok((
                SnapshotTranscriptRow {
                    guild_id: r.try_get(0)?,
                    ticket_id: r.try_get(1)?,
                    storage_key: r.try_get(2)?,
                    html_gzip: r.try_get(3)?,
                    byte_len: r.try_get(4)?,
                    created_at_epoch_ms: r.try_get(5)?,
                    sync_seq: seq,
                },
                seq,
            ))
        },
    )
    .await
}

async fn fetch_audit_logs_snapshot(
    tx: &mut PgTransaction<'_, Postgres>,
    page_len: u32,
    max_sync_seq: &mut i64,
) -> Result<Vec<SnapshotAuditLogRow>, DbError> {
    fetch_paged(
        tx,
        "SELECT id, guild_id, payload_json::TEXT, created_at_epoch_ms, sync_seq \
         FROM audit_logs ORDER BY guild_id ASC, id ASC LIMIT $1 OFFSET $2",
        page_len,
        max_sync_seq,
        |r| {
            let seq = r.try_get(4)?;
            Ok((
                SnapshotAuditLogRow {
                    id: r.try_get(0)?,
                    guild_id: r.try_get(1)?,
                    payload_json: r.try_get(2)?,
                    created_at_epoch_ms: r.try_get(3)?,
                    sync_seq: seq,
                },
                seq,
            ))
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use nebulosa_app::OutboxRepo;
    use nebulosa_domain::{GuildConfig, GuildId, Locale};

    use super::*;
    use crate::DualDbAdapter;

    #[tokio::test]
    async fn snapshot_hydration_advances_outbox_sequence_past_max_sync_seq_including_audit_logs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "nebulosa_hydrate_seq_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir)?;
        let db_path = dir.join("hydrated.db");
        let path_str = db_path
            .to_str()
            .ok_or_else(|| DbError::InvalidConfig("non-utf8 temp path".to_owned()))?;

        {
            let db = Builder::new_local(path_str).build().await?;
            let mut conn = db.connect()?;
            migrate_turso(&mut conn, 1_000).await?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let snapshot = SnapshotData {
                guild_configs: vec![SnapshotGuildConfigRow {
                    guild_id: 77,
                    locale: "ja".to_owned(),
                    config_json: serde_json::to_string(&crate::dto::GuildConfigJsonDto::from(
                        &GuildConfig::new(GuildId::new(77)?),
                    ))?,
                    sync_seq: 420,
                    updated_at_epoch_ms: 1_000,
                }],
                ticket_sequences: Vec::new(),
                ticket_categories: Vec::new(),
                tickets: Vec::new(),
                ticket_notes: Vec::new(),
                infractions: Vec::new(),
                member_economy: vec![SnapshotEconomyRow {
                    guild_id: 77,
                    user_id: 99,
                    coins: 123,
                    xp: 456,
                    level: i64::from(u32::MAX),
                    daily_streak: i64::from(u32::MAX),
                    last_daily_claim_epoch_ms: None,
                    last_xp_epoch_ms: None,
                    updated_at_epoch_ms: 1_000,
                    sync_seq: 421,
                }],
                ticket_transcripts: Vec::new(),
                audit_logs: vec![SnapshotAuditLogRow {
                    id: 10,
                    guild_id: 77,
                    payload_json: r#"{"action":"ban"}"#.to_owned(),
                    created_at_epoch_ms: 1_500,
                    sync_seq: 850,
                }],
                max_sync_seq: 850,
            };
            write_snapshot_into_turso(&tx, snapshot, 2_000).await?;
            tx.commit().await?;
        }

        let adapter = DualDbAdapter::open(DbConfig {
            turso_path: db_path,
            supabase_url: None,
            supabase_max_connections: 5,
            transcript_sync_max_bytes: crate::DEFAULT_TRANSCRIPT_SYNC_MAX_BYTES,
        })
        .await?;
        assert_eq!(
            adapter.fetch_pending(10).await?,
            Vec::<nebulosa_domain::OutboxRecord>::new()
        );

        let econ = nebulosa_app::EconomyRepo::get_member_economy(
            &adapter,
            GuildId::new(77)?,
            nebulosa_domain::UserId::new(99)?,
        )
        .await?
        .ok_or("missing hydrated economy row")?;
        assert_eq!(econ.level, u32::MAX);
        assert_eq!(econ.daily_streak, u32::MAX);

        let mut cfg = GuildConfig::new(GuildId::new(77)?);
        cfg.locale = Locale::En;
        nebulosa_app::GuildConfigRepo::upsert_guild_config(&adapter, &cfg).await?;

        let pending = adapter.fetch_pending(10).await?;
        assert_eq!(pending.len(), 1);
        assert!(
            pending[0].seq.unwrap_or(0) > 850,
            "expected outbox seq > 850 after audit_logs hydration watermark, got {:?}",
            pending[0].seq
        );

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[tokio::test]
    async fn failed_local_hydration_cleans_up_partial_db_file()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "nebulosa_hydrate_cleanup_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let db_path = dir.join("partial.db");
        let bad_snapshot = SnapshotData {
            guild_configs: Vec::new(),
            ticket_sequences: Vec::new(),
            ticket_categories: Vec::new(),
            tickets: Vec::new(),
            ticket_notes: Vec::new(),
            infractions: Vec::new(),
            member_economy: vec![SnapshotEconomyRow {
                guild_id: 1,
                user_id: 2,
                coins: 0,
                xp: 0,
                level: -1, // triggers i64_to_u32 failure mid-transaction
                daily_streak: 0,
                last_daily_claim_epoch_ms: None,
                last_xp_epoch_ms: None,
                updated_at_epoch_ms: 1_000,
                sync_seq: 1,
            }],
            ticket_transcripts: Vec::new(),
            audit_logs: Vec::new(),
            max_sync_seq: 1,
        };

        let res = hydrate_local_turso_file(&db_path, bad_snapshot, 2_000).await;
        assert!(res.is_err());
        cleanup_partial_turso_files(&db_path);
        assert!(
            !db_path.exists(),
            "partial .db file must be removed so hydration retries cleanly"
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn poison_error_classifier_and_transcript_blob_cap_behave_safely() -> Result<(), DbError> {
        let json_err = serde_json::from_str::<serde_json::Value>("{bad")
            .err()
            .ok_or_else(|| DbError::InvalidData("expected json parse error".to_owned()))?;
        assert!(is_row_poison_error(&DbError::Json(json_err)));
        assert!(is_row_poison_error(&DbError::InvalidData(
            "bad payload".to_owned()
        )));
        assert!(!is_row_poison_error(&DbError::Sqlx(
            sqlx::Error::PoolTimedOut
        )));
        assert!(!is_row_poison_error(&DbError::InvalidConfig(
            "bad".to_owned()
        )));

        let gid = GuildId::new(10)?;
        let small = Some(vec![1_u8, 2, 3, 4]);
        assert_eq!(
            select_transcript_blob_for_sync(gid, "transcripts/10/1/1", small.clone(), 4),
            small
        );
        assert_eq!(
            select_transcript_blob_for_sync(gid, "transcripts/10/1/1", small.clone(), 3),
            None
        );
        assert_eq!(
            select_transcript_blob_for_sync(gid, "transcripts/10/1/1", Some(Vec::new()), 0),
            None
        );
        assert_eq!(
            select_transcript_blob_for_sync(gid, "transcripts/10/1/1", small, 0),
            None
        );
        assert_eq!(
            select_transcript_blob_for_sync(gid, "transcripts/10/1/1", None, 1024),
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn outbox_quarantine_isolates_poison_row_after_max_attempts()
    -> Result<(), Box<dyn std::error::Error>> {
        let adapter = DualDbAdapter::open_in_memory().await?;
        let gid = GuildId::new(700)?;
        let poison = OutboxRecord::new(
            gid,
            OutboxEntity::AuditLog,
            "poison-1",
            OutboxOp::Upsert,
            "{not-valid-json",
            1_000,
        )?;
        let healthy = OutboxRecord::new(
            gid,
            OutboxEntity::AuditLog,
            "healthy-1",
            OutboxOp::Upsert,
            r#"{"id":2}"#,
            1_001,
        )?;
        let poison_seq = adapter.enqueue(&poison).await?;
        let healthy_seq = adapter.enqueue(&healthy).await?;

        for attempt in 1..DEFAULT_MAX_OUTBOX_ATTEMPTS {
            let quarantined = adapter
                .record_outbox_failure(
                    poison_seq,
                    "json parse failed",
                    DEFAULT_MAX_OUTBOX_ATTEMPTS,
                    1_000 + i64::from(attempt),
                )
                .await?;
            assert!(!quarantined);
            assert_eq!(adapter.fetch_pending(10).await?.len(), 2);
        }

        let quarantined = adapter
            .record_outbox_failure(
                poison_seq,
                "json parse failed",
                DEFAULT_MAX_OUTBOX_ATTEMPTS,
                2_000,
            )
            .await?;
        assert!(quarantined);
        assert_eq!(adapter.quarantined_outbox_count().await?, 1);

        let remaining = adapter.fetch_pending(10).await?;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].seq, Some(healthy_seq));
        Ok(())
    }
}
