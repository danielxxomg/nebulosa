//! Local Turso implementations for the 6 domain/storage repository ports.

use std::fmt::Write as _;

use nebulosa_app::{
    AppError, AuditLogEntry, AuditLogRepo, BoxFuture, EconomyRepo, GuildConfigRepo, ModerationRepo,
    OutboxRepo, TicketRepo, TranscriptStore,
};
use nebulosa_domain::{
    CategoryId, ChannelId, GuildConfig, GuildId, Infraction, InfractionId, InfractionKind,
    LeaderboardEntry, LeaderboardSort, Locale, MemberEconomy, OutboxEntity, OutboxOp, OutboxRecord,
    Ticket, TicketCategory, TicketId, TicketNote, UserId, sort_leaderboard,
};
use turso::transaction::{Transaction, TransactionBehavior};
use turso::{Connection, IntoParams, Row, Value, params_from_iter};

use crate::dto::{
    AuditLogPayloadDto, DeleteEntityOutboxPayload, GuildConfigJsonDto, GuildConfigOutboxPayload,
    InfractionOutboxPayload, MemberEconomyOutboxPayload, TicketCategoryOutboxPayload,
    TicketNoteOutboxPayload, TicketOutboxPayload, TranscriptMetadataOutboxPayload,
    build_ticket_category_domain, encode_custom_fields_json, i64_to_u64, infraction_kind_as_str,
    parse_outbox_entity, parse_outbox_op, u64_to_i64,
};
use crate::postgres_sync::TURSO_TRANSCRIPT_RETENTION_SQL;
use crate::{DbError, DualDbAdapter};

pub(crate) fn db_err_to_app(err: DbError) -> AppError {
    match err {
        DbError::Domain(domain_err) => AppError::Domain(domain_err),
        other => AppError::Storage(other.to_string()),
    }
}

async fn query_opt_row(
    conn: &Connection,
    sql: &str,
    params: impl IntoParams,
) -> Result<Option<Row>, DbError> {
    let mut rows = conn.query(sql, params).await?;
    let first = rows.next().await?;
    while rows.next().await?.is_some() {}
    Ok(first)
}

async fn query_all_rows(
    conn: &Connection,
    sql: &str,
    params: impl IntoParams,
) -> Result<Vec<Row>, DbError> {
    let mut rows = conn.query(sql, params).await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(row);
    }
    Ok(out)
}

pub(crate) async fn insert_outbox_tx(
    tx: &Transaction<'_>,
    record: &OutboxRecord,
) -> Result<u64, DbError> {
    tx.execute(
        "INSERT INTO sync_outbox \
         (guild_id, entity_type, entity_id, op, payload_json, created_at_epoch_ms, synced_at_epoch_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            record.guild_id.to_db_i64(),
            record.entity.as_str(),
            record.entity_id.as_str(),
            record.op.as_str(),
            record.payload_json.as_str(),
            record.created_at_epoch_ms,
            record.synced_at_epoch_ms,
        ),
    )
    .await?;
    let seq_i64 = tx.last_insert_rowid();
    if seq_i64 <= 0 {
        return Err(DbError::InvalidData(format!(
            "unexpected non-positive sync_outbox seq: {seq_i64}"
        )));
    }
    i64_to_u64(seq_i64, "sync_outbox.seq")
}

fn row_to_leaderboard_entry(row: &Row) -> Result<LeaderboardEntry, DbError> {
    let uid = UserId::from_db_i64(row.get::<i64>(0)?)?;
    let score = i64_to_u64(row.get::<i64>(1)?, "leaderboard.score")?;
    let level = crate::dto::i64_to_u32(row.get::<i64>(2)?, "leaderboard.level")?;
    let updated_at_epoch_ms = row.get::<i64>(3)?;
    Ok(LeaderboardEntry {
        user_id: uid,
        score,
        level,
        updated_at_epoch_ms,
        rank: None,
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

fn row_to_ticket(row: &Row) -> Result<Ticket, DbError> {
    let payload = TicketOutboxPayload {
        id: row.get::<i64>(0)?,
        guild_id: row.get::<i64>(1)?,
        category_id: row.get::<i64>(2)?,
        channel_id: row.get::<Option<i64>>(3)?,
        author_id: row.get::<i64>(4)?,
        sequence_number: row.get::<i64>(5)?,
        status: row.get::<String>(6)?,
        claimed_by: row.get::<Option<i64>>(7)?,
        parent_ticket_id: row.get::<Option<i64>>(8)?,
        depth: row.get::<i64>(9)?,
        subject: row.get::<String>(10)?,
        opened_at_epoch_ms: row.get::<i64>(11)?,
        last_activity_epoch_ms: row.get::<i64>(12)?,
        closed_at_epoch_ms: row.get::<Option<i64>>(13)?,
        scheduled_close_by: row.get::<Option<i64>>(14)?,
        scheduled_close_at_epoch_ms: row.get::<Option<i64>>(15)?,
        scheduled_close_reason: row.get::<Option<String>>(16)?,
        updated_at_epoch_ms: row.get::<i64>(17)?,
    };
    payload.into_domain()
}

fn row_to_infraction(row: &Row) -> Result<Infraction, DbError> {
    let active_int = row.get::<i64>(6)?;
    let payload = InfractionOutboxPayload {
        id: row.get::<i64>(0)?,
        guild_id: row.get::<i64>(1)?,
        target_user_id: row.get::<i64>(2)?,
        moderator_id: row.get::<i64>(3)?,
        kind: row.get::<String>(4)?,
        reason: row.get::<String>(5)?,
        active: active_int != 0,
        duration_secs: row.get::<Option<i64>>(7)?,
        expires_at_epoch_ms: row.get::<Option<i64>>(8)?,
        created_at_epoch_ms: row.get::<i64>(9)?,
        revoked_at_epoch_ms: row.get::<Option<i64>>(10)?,
        revoked_by: row.get::<Option<i64>>(11)?,
        updated_at_epoch_ms: row.get::<i64>(12)?,
    };
    payload.into_domain()
}

fn row_to_member_economy(row: &Row) -> Result<MemberEconomy, DbError> {
    let payload = MemberEconomyOutboxPayload {
        guild_id: row.get::<i64>(0)?,
        user_id: row.get::<i64>(1)?,
        coins: row.get::<i64>(2)?,
        xp: row.get::<i64>(3)?,
        level: row.get::<i64>(4)?,
        daily_streak: row.get::<i64>(5)?,
        last_daily_claim_epoch_ms: row.get::<Option<i64>>(6)?,
        last_xp_epoch_ms: row.get::<Option<i64>>(7)?,
        updated_at_epoch_ms: row.get::<i64>(8)?,
    };
    payload.into_domain()
}

impl DualDbAdapter {
    async fn run_immediate_tx_db<F, T>(&self, notify_outbox: bool, work: F) -> Result<T, DbError>
    where
        F: for<'tx> FnOnce(
            &'tx Transaction<'tx>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<T, DbError>> + Send + 'tx>,
        >,
    {
        let writer_arc = self.writer.as_ref().ok_or_else(|| {
            DbError::InvalidConfig("turso writer connection not initialized".to_owned())
        })?;
        let out = {
            let mut conn = writer_arc.lock().await;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let res = work(&tx).await;
            match res {
                Ok(val) => {
                    tx.commit().await?;
                    Ok(val)
                }
                Err(err) => {
                    let _ = tx.rollback().await;
                    Err(err)
                }
            }
        }?;

        if notify_outbox {
            self.outbox_notify.notify_one();
        }
        Ok(out)
    }

    async fn run_immediate_tx<F, T>(&self, notify_outbox: bool, work: F) -> Result<T, AppError>
    where
        F: for<'tx> FnOnce(
            &'tx Transaction<'tx>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<T, DbError>> + Send + 'tx>,
        >,
    {
        self.run_immediate_tx_db(notify_outbox, work)
            .await
            .map_err(db_err_to_app)
    }

    pub(crate) async fn load_local_transcript_blob(
        &self,
        guild_id: GuildId,
        storage_key: &str,
    ) -> Result<Option<Vec<u8>>, DbError> {
        let conn = self.read_conn()?;
        let row = query_opt_row(
            &conn,
            "SELECT html_gzip FROM ticket_transcripts \
             WHERE guild_id = ?1 AND storage_key = ?2",
            (guild_id.to_db_i64(), storage_key),
        )
        .await?;
        match row {
            Some(row) => Ok(row.get::<Option<Vec<u8>>>(0)?),
            None => Ok(None),
        }
    }

    /// Increments retry count for a failing outbox row and quarantines it once
    /// `attempts >= max_attempts`. Returns `true` if newly quarantined.
    pub(crate) async fn record_outbox_failure(
        &self,
        seq: u64,
        err_msg: &str,
        max_attempts: u32,
        now_ms: i64,
    ) -> Result<bool, DbError> {
        let seq_i64 = u64_to_i64(seq, "sync_outbox.seq")?;
        let threshold = i64::from(max_attempts.max(1));
        let truncated_err = truncate_chars(err_msg, 500);

        self.run_immediate_tx_db(false, move |tx| {
            Box::pin(async move {
                let row = query_opt_row(
                    tx,
                    "SELECT attempts FROM sync_outbox WHERE seq = ?1 AND synced_at_epoch_ms IS NULL",
                    (seq_i64,),
                )
                .await?;
                let Some(row) = row else {
                    return Ok(false);
                };
                let next_attempts = row.get::<i64>(0)?.saturating_add(1);
                let should_quarantine = next_attempts >= threshold;
                if should_quarantine {
                    tx.execute(
                        "UPDATE sync_outbox \
                         SET attempts = ?1, last_error = ?2, quarantined_at_epoch_ms = ?3 \
                         WHERE seq = ?4",
                        (next_attempts, truncated_err.as_str(), now_ms, seq_i64),
                    )
                    .await?;
                } else {
                    tx.execute(
                        "UPDATE sync_outbox SET attempts = ?1, last_error = ?2 WHERE seq = ?3",
                        (next_attempts, truncated_err.as_str(), seq_i64),
                    )
                    .await?;
                }
                Ok(should_quarantine)
            })
        })
        .await
    }

    pub(crate) async fn count_quarantined_outbox(&self) -> Result<u64, DbError> {
        let conn = self.read_conn()?;
        let row = query_opt_row(
            &conn,
            "SELECT COUNT(*) FROM sync_outbox WHERE quarantined_at_epoch_ms IS NOT NULL",
            (),
        )
        .await?;
        let count_i64 = match row {
            Some(r) => r.get::<i64>(0)?,
            None => 0,
        };
        i64_to_u64(count_i64, "sync_outbox.quarantined_count")
    }

    pub(crate) async fn purge_expired_infractions_local(
        &self,
        cutoff_epoch_ms: i64,
        limit: u32,
    ) -> Result<u64, DbError> {
        if limit == 0 {
            return Ok(0);
        }
        let now_ms = self.clock.now_epoch_ms();
        let deleted = self
            .run_immediate_tx_db(false, move |tx| {
                Box::pin(async move {
                    let rows = query_all_rows(
                        tx,
                        "SELECT guild_id, id FROM infractions \
                         WHERE active = 0 AND created_at_epoch_ms < ?1 \
                         ORDER BY created_at_epoch_ms ASC, guild_id ASC, id ASC LIMIT ?2",
                        (cutoff_epoch_ms, i64::from(limit)),
                    )
                    .await?;
                    if rows.is_empty() {
                        return Ok(0_u64);
                    }
                    let mut victims = Vec::with_capacity(rows.len());
                    for row in rows {
                        victims.push((row.get::<i64>(0)?, row.get::<i64>(1)?));
                    }

                    let mut changed = 0_u64;
                    for (gid_i64, inf_i64) in victims {
                        let affected = tx
                            .execute(
                                "DELETE FROM infractions \
                                 WHERE guild_id = ?1 AND id = ?2 AND active = 0",
                                (gid_i64, inf_i64),
                            )
                            .await?;
                        if affected == 0 {
                            continue;
                        }
                        changed = changed.saturating_add(affected);
                        let gid = GuildId::from_db_i64(gid_i64)?;
                        let inf_id = InfractionId::from_db_i64(inf_i64)?;
                        let payload_json = serde_json::to_string(&DeleteEntityOutboxPayload {
                            guild_id: gid_i64,
                            id: Some(inf_i64),
                            ticket_id: None,
                            user_id: None,
                            storage_key: None,
                        })?;
                        let outbox = OutboxRecord::new(
                            gid,
                            OutboxEntity::Infraction,
                            inf_id.get().to_string(),
                            OutboxOp::Delete,
                            payload_json,
                            now_ms,
                        )?;
                        let _ = insert_outbox_tx(tx, &outbox).await?;
                    }
                    Ok(changed)
                })
            })
            .await?;

        if deleted > 0 {
            self.outbox_notify.notify_one();
        }
        Ok(deleted)
    }

    pub(crate) async fn purge_expired_audit_logs_local(
        &self,
        cutoff_epoch_ms: i64,
        limit: u32,
    ) -> Result<u64, DbError> {
        if limit == 0 {
            return Ok(0);
        }
        let now_ms = self.clock.now_epoch_ms();
        let deleted = self
            .run_immediate_tx_db(false, move |tx| {
                Box::pin(async move {
                    let rows = query_all_rows(
                        tx,
                        "SELECT guild_id, id FROM audit_logs \
                         WHERE created_at_epoch_ms < ?1 \
                         ORDER BY created_at_epoch_ms ASC, guild_id ASC, id ASC LIMIT ?2",
                        (cutoff_epoch_ms, i64::from(limit)),
                    )
                    .await?;
                    if rows.is_empty() {
                        return Ok(0_u64);
                    }
                    let mut victims = Vec::with_capacity(rows.len());
                    for row in rows {
                        victims.push((row.get::<i64>(0)?, row.get::<i64>(1)?));
                    }

                    let mut changed = 0_u64;
                    for (gid_i64, audit_i64) in victims {
                        let affected = tx
                            .execute(
                                "DELETE FROM audit_logs WHERE guild_id = ?1 AND id = ?2",
                                (gid_i64, audit_i64),
                            )
                            .await?;
                        if affected == 0 {
                            continue;
                        }
                        changed = changed.saturating_add(affected);
                        let gid = GuildId::from_db_i64(gid_i64)?;
                        let payload_json = serde_json::to_string(&DeleteEntityOutboxPayload {
                            guild_id: gid_i64,
                            id: Some(audit_i64),
                            ticket_id: None,
                            user_id: None,
                            storage_key: None,
                        })?;
                        let outbox = OutboxRecord::new(
                            gid,
                            OutboxEntity::AuditLog,
                            audit_i64.cast_unsigned().to_string(),
                            OutboxOp::Delete,
                            payload_json,
                            now_ms,
                        )?;
                        let _ = insert_outbox_tx(tx, &outbox).await?;
                    }
                    Ok(changed)
                })
            })
            .await?;

        if deleted > 0 {
            self.outbox_notify.notify_one();
        }
        Ok(deleted)
    }

    pub(crate) fn read_conn(&self) -> Result<Connection, DbError> {
        let db = self
            .db
            .as_ref()
            .ok_or_else(|| DbError::InvalidConfig("turso database not initialized".to_owned()))?;
        let conn = db.connect()?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(conn)
    }
}

impl GuildConfigRepo for DualDbAdapter {
    fn get_guild_config(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Option<GuildConfig>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let row = query_opt_row(
                &conn,
                "SELECT locale, config_json FROM guild_configs WHERE guild_id = ?1",
                (guild_id.to_db_i64(),),
            )
            .await
            .map_err(db_err_to_app)?;

            let Some(row) = row else {
                return Ok(None);
            };
            let locale_tag = row
                .get::<String>(0)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let config_json = row
                .get::<String>(1)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let locale = Locale::from_discord_tag(&locale_tag)?;
            let dto: GuildConfigJsonDto = serde_json::from_str(&config_json)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let cfg = dto.into_domain(guild_id, locale).map_err(db_err_to_app)?;
            Ok(Some(cfg))
        })
    }

    fn upsert_guild_config<'a>(
        &'a self,
        config: &'a GuildConfig,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            config.validate()?;
            let now_ms = self.clock.now_epoch_ms();
            let config_json = serde_json::to_string(&GuildConfigJsonDto::from(config))
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox_payload = serde_json::to_string(&GuildConfigOutboxPayload {
                guild_id: config.guild_id.to_db_i64(),
                locale: config.locale.as_tag().to_owned(),
                config_json: config_json.clone(),
                updated_at_epoch_ms: now_ms,
            })
            .map_err(DbError::from)
            .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                config.guild_id,
                OutboxEntity::GuildConfig,
                config.guild_id.get().to_string(),
                OutboxOp::Upsert,
                outbox_payload,
                now_ms,
            )?;

            let gid_i64 = config.guild_id.to_db_i64();
            let locale_tag = config.locale.as_tag().to_owned();

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO guild_configs \
                         (guild_id, locale, config_json, sync_seq, updated_at_epoch_ms) \
                         VALUES (?1, ?2, ?3, 0, ?4) \
                         ON CONFLICT (guild_id) DO UPDATE SET \
                             locale = excluded.locale, \
                             config_json = excluded.config_json, \
                             updated_at_epoch_ms = excluded.updated_at_epoch_ms",
                        (gid_i64, locale_tag, config_json, now_ms),
                    )
                    .await?;
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE guild_configs SET sync_seq = ?1 WHERE guild_id = ?2",
                        (u64_to_i64(seq, "sync_seq")?, gid_i64),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }
}

impl TicketRepo for DualDbAdapter {
    fn create_ticket<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let payload =
                TicketOutboxPayload::from_domain(ticket, now_ms).map_err(db_err_to_app)?;
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                ticket.guild_id,
                OutboxEntity::Ticket,
                ticket.id.get().to_string(),
                OutboxOp::Upsert,
                payload_json,
                now_ms,
            )?;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO tickets (
                            id, guild_id, category_id, channel_id, author_id, sequence_number,
                            status, claimed_by, parent_ticket_id, depth, subject,
                            opened_at_epoch_ms, last_activity_epoch_ms, closed_at_epoch_ms,
                            scheduled_close_by, scheduled_close_at_epoch_ms, scheduled_close_reason,
                            sync_seq, updated_at_epoch_ms
                         ) VALUES (
                            ?1, ?2, ?3, ?4, ?5, ?6,
                            ?7, ?8, ?9, ?10, ?11,
                            ?12, ?13, ?14,
                            ?15, ?16, ?17,
                            0, ?18
                         )",
                        params_from_iter([
                            Value::Integer(payload.id),
                            Value::Integer(payload.guild_id),
                            Value::Integer(payload.category_id),
                            Value::from(payload.channel_id),
                            Value::Integer(payload.author_id),
                            Value::Integer(payload.sequence_number),
                            Value::Text(payload.status),
                            Value::from(payload.claimed_by),
                            Value::from(payload.parent_ticket_id),
                            Value::Integer(payload.depth),
                            Value::Text(payload.subject),
                            Value::Integer(payload.opened_at_epoch_ms),
                            Value::Integer(payload.last_activity_epoch_ms),
                            Value::from(payload.closed_at_epoch_ms),
                            Value::from(payload.scheduled_close_by),
                            Value::from(payload.scheduled_close_at_epoch_ms),
                            Value::from(payload.scheduled_close_reason),
                            Value::Integer(now_ms),
                        ]),
                    )
                    .await?;
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE tickets SET sync_seq = ?1 WHERE guild_id = ?2 AND id = ?3",
                        (u64_to_i64(seq, "sync_seq")?, payload.guild_id, payload.id),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn get_ticket(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let row = query_opt_row(
                &conn,
                "SELECT id, guild_id, category_id, channel_id, author_id, sequence_number, \
                 status, claimed_by, parent_ticket_id, depth, subject, opened_at_epoch_ms, \
                 last_activity_epoch_ms, closed_at_epoch_ms, scheduled_close_by, \
                 scheduled_close_at_epoch_ms, scheduled_close_reason, updated_at_epoch_ms \
                 FROM tickets WHERE guild_id = ?1 AND id = ?2",
                (guild_id.to_db_i64(), ticket_id.to_db_i64()),
            )
            .await
            .map_err(db_err_to_app)?;
            row.as_ref()
                .map(row_to_ticket)
                .transpose()
                .map_err(db_err_to_app)
        })
    }

    fn get_ticket_by_channel(
        &self,
        guild_id: GuildId,
        channel_id: ChannelId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let row = query_opt_row(
                &conn,
                "SELECT id, guild_id, category_id, channel_id, author_id, sequence_number, \
                 status, claimed_by, parent_ticket_id, depth, subject, opened_at_epoch_ms, \
                 last_activity_epoch_ms, closed_at_epoch_ms, scheduled_close_by, \
                 scheduled_close_at_epoch_ms, scheduled_close_reason, updated_at_epoch_ms \
                 FROM tickets WHERE guild_id = ?1 AND channel_id = ?2 \
                 ORDER BY id DESC LIMIT 1",
                (guild_id.to_db_i64(), channel_id.to_db_i64()),
            )
            .await
            .map_err(db_err_to_app)?;
            row.as_ref()
                .map(row_to_ticket)
                .transpose()
                .map_err(db_err_to_app)
        })
    }

    fn find_active_by_author_and_category(
        &self,
        guild_id: GuildId,
        author_id: UserId,
        category_id: CategoryId,
    ) -> BoxFuture<'_, Result<Option<Ticket>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let row = query_opt_row(
                &conn,
                "SELECT id, guild_id, category_id, channel_id, author_id, sequence_number, \
                 status, claimed_by, parent_ticket_id, depth, subject, opened_at_epoch_ms, \
                 last_activity_epoch_ms, closed_at_epoch_ms, scheduled_close_by, \
                 scheduled_close_at_epoch_ms, scheduled_close_reason, updated_at_epoch_ms \
                 FROM tickets \
                 WHERE guild_id = ?1 AND author_id = ?2 AND category_id = ?3 \
                 AND status IN ('open', 'claimed') \
                 ORDER BY opened_at_epoch_ms DESC, id DESC LIMIT 1",
                (
                    guild_id.to_db_i64(),
                    author_id.to_db_i64(),
                    category_id.to_db_i64(),
                ),
            )
            .await
            .map_err(db_err_to_app)?;
            row.as_ref()
                .map(row_to_ticket)
                .transpose()
                .map_err(db_err_to_app)
        })
    }

    fn next_sequence(&self, guild_id: GuildId) -> BoxFuture<'_, Result<u64, AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let gid_i64 = guild_id.to_db_i64();

            self.run_immediate_tx(false, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO ticket_sequences (guild_id, last_seq, sync_seq, updated_at_epoch_ms) \
                         VALUES (?1, 1, 0, ?2) \
                         ON CONFLICT (guild_id) DO UPDATE SET \
                             last_seq = ticket_sequences.last_seq + 1, \
                             updated_at_epoch_ms = excluded.updated_at_epoch_ms",
                        (gid_i64, now_ms),
                    )
                    .await?;
                    let row = query_opt_row(
                        tx,
                        "SELECT last_seq FROM ticket_sequences WHERE guild_id = ?1",
                        (gid_i64,),
                    )
                    .await?
                    .ok_or_else(|| {
                        DbError::NotFound(format!("ticket sequence row missing for guild {guild_id}"))
                    })?;
                    let seq_i64 = row.get::<i64>(0)?;
                    i64_to_u64(seq_i64, "ticket_sequences.last_seq")
                })
            })
            .await
        })
    }

    fn update_ticket<'a>(&'a self, ticket: &'a Ticket) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let payload =
                TicketOutboxPayload::from_domain(ticket, now_ms).map_err(db_err_to_app)?;
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                ticket.guild_id,
                OutboxEntity::Ticket,
                ticket.id.get().to_string(),
                OutboxOp::Upsert,
                payload_json,
                now_ms,
            )?;

            let ticket_id_display = ticket.id;
            let guild_id_display = ticket.guild_id;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    let changed = tx
                        .execute(
                            "UPDATE tickets SET \
                                category_id = ?1, channel_id = ?2, author_id = ?3, \
                                sequence_number = ?4, status = ?5, claimed_by = ?6, \
                                parent_ticket_id = ?7, depth = ?8, subject = ?9, \
                                opened_at_epoch_ms = ?10, last_activity_epoch_ms = ?11, \
                                closed_at_epoch_ms = ?12, scheduled_close_by = ?13, \
                                scheduled_close_at_epoch_ms = ?14, scheduled_close_reason = ?15, \
                                updated_at_epoch_ms = ?16 \
                             WHERE guild_id = ?17 AND id = ?18",
                            params_from_iter([
                                Value::Integer(payload.category_id),
                                Value::from(payload.channel_id),
                                Value::Integer(payload.author_id),
                                Value::Integer(payload.sequence_number),
                                Value::Text(payload.status),
                                Value::from(payload.claimed_by),
                                Value::from(payload.parent_ticket_id),
                                Value::Integer(payload.depth),
                                Value::Text(payload.subject),
                                Value::Integer(payload.opened_at_epoch_ms),
                                Value::Integer(payload.last_activity_epoch_ms),
                                Value::from(payload.closed_at_epoch_ms),
                                Value::from(payload.scheduled_close_by),
                                Value::from(payload.scheduled_close_at_epoch_ms),
                                Value::from(payload.scheduled_close_reason),
                                Value::Integer(now_ms),
                                Value::Integer(payload.guild_id),
                                Value::Integer(payload.id),
                            ]),
                        )
                        .await?;
                    if changed == 0 {
                        return Err(DbError::NotFound(format!(
                            "ticket {ticket_id_display} not found in guild {guild_id_display}"
                        )));
                    }
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE tickets SET sync_seq = ?1 WHERE guild_id = ?2 AND id = ?3",
                        (u64_to_i64(seq, "sync_seq")?, payload.guild_id, payload.id),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn list_active_tickets(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Vec<Ticket>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let rows = query_all_rows(
                &conn,
                "SELECT id, guild_id, category_id, channel_id, author_id, sequence_number, \
                 status, claimed_by, parent_ticket_id, depth, subject, opened_at_epoch_ms, \
                 last_activity_epoch_ms, closed_at_epoch_ms, scheduled_close_by, \
                 scheduled_close_at_epoch_ms, scheduled_close_reason, updated_at_epoch_ms \
                 FROM tickets \
                 WHERE guild_id = ?1 AND status IN ('open', 'claimed') \
                 ORDER BY opened_at_epoch_ms ASC, id ASC",
                (guild_id.to_db_i64(),),
            )
            .await
            .map_err(db_err_to_app)?;

            rows.iter()
                .map(row_to_ticket)
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err_to_app)
        })
    }

    fn list_categories(
        &self,
        guild_id: GuildId,
    ) -> BoxFuture<'_, Result<Vec<TicketCategory>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let rows = query_all_rows(
                &conn,
                "SELECT id, guild_id, name, emoji, description, position, custom_fields_json \
                 FROM ticket_categories WHERE guild_id = ?1 \
                 ORDER BY position ASC, id ASC",
                (guild_id.to_db_i64(),),
            )
            .await
            .map_err(db_err_to_app)?;

            let mut categories = Vec::with_capacity(rows.len());
            for row in rows {
                let cat = build_ticket_category_domain(
                    row.get::<i64>(0)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    row.get::<i64>(1)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    row.get::<String>(2)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    row.get::<Option<String>>(3)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    row.get::<Option<String>>(4)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    row.get::<i64>(5)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    &row.get::<String>(6)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                )
                .map_err(db_err_to_app)?;
                categories.push(cat);
            }
            Ok(categories)
        })
    }

    fn upsert_category<'a>(
        &'a self,
        category: &'a TicketCategory,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let custom_fields_json =
                encode_custom_fields_json(&category.custom_fields).map_err(db_err_to_app)?;
            let payload = TicketCategoryOutboxPayload {
                id: category.id.to_db_i64(),
                guild_id: category.guild_id.to_db_i64(),
                name: category.name.clone(),
                emoji: category.emoji.clone(),
                description: category.description.clone(),
                position: category.position,
                custom_fields_json: custom_fields_json.clone(),
                updated_at_epoch_ms: now_ms,
            };
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                category.guild_id,
                OutboxEntity::TicketCategory,
                category.id.get().to_string(),
                OutboxOp::Upsert,
                payload_json,
                now_ms,
            )?;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO ticket_categories \
                         (id, guild_id, name, emoji, description, position, custom_fields_json, sync_seq, updated_at_epoch_ms) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8) \
                         ON CONFLICT (guild_id, id) DO UPDATE SET \
                             name = excluded.name, \
                             emoji = excluded.emoji, \
                             description = excluded.description, \
                             position = excluded.position, \
                             custom_fields_json = excluded.custom_fields_json, \
                             updated_at_epoch_ms = excluded.updated_at_epoch_ms",
                        params_from_iter([
                            Value::Integer(payload.id),
                            Value::Integer(payload.guild_id),
                            Value::Text(payload.name),
                            Value::from(payload.emoji),
                            Value::from(payload.description),
                            Value::Integer(i64::from(payload.position)),
                            Value::Text(custom_fields_json),
                            Value::Integer(now_ms),
                        ]),
                    )
                    .await?;
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE ticket_categories SET sync_seq = ?1 WHERE guild_id = ?2 AND id = ?3",
                        (u64_to_i64(seq, "sync_seq")?, payload.guild_id, payload.id),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn delete_category(
        &self,
        guild_id: GuildId,
        category_id: CategoryId,
    ) -> BoxFuture<'_, Result<bool, AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let gid_i64 = guild_id.to_db_i64();
            let cid_i64 = category_id.to_db_i64();
            let payload_json = serde_json::to_string(&DeleteEntityOutboxPayload {
                guild_id: gid_i64,
                id: Some(cid_i64),
                ticket_id: None,
                user_id: None,
                storage_key: None,
            })
            .map_err(DbError::from)
            .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                guild_id,
                OutboxEntity::TicketCategory,
                category_id.get().to_string(),
                OutboxOp::Delete,
                payload_json,
                now_ms,
            )?;

            let deleted = self
                .run_immediate_tx(false, move |tx| {
                    Box::pin(async move {
                        let changed = tx
                            .execute(
                                "DELETE FROM ticket_categories WHERE guild_id = ?1 AND id = ?2",
                                (gid_i64, cid_i64),
                            )
                            .await?;
                        if changed == 0 {
                            return Ok(false);
                        }
                        let _ = insert_outbox_tx(tx, &outbox).await?;
                        Ok(true)
                    })
                })
                .await?;
            if deleted {
                self.outbox_notify.notify_one();
            }
            Ok(deleted)
        })
    }

    fn add_note<'a>(&'a self, note: &'a TicketNote) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let payload = TicketNoteOutboxPayload::from_domain(note).map_err(db_err_to_app)?;
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                note.guild_id,
                OutboxEntity::TicketNote,
                format!("{}:{}", note.ticket_id.get(), note.id),
                OutboxOp::Upsert,
                payload_json,
                now_ms,
            )?;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO ticket_notes \
                         (id, ticket_id, guild_id, author_id, content, created_at_epoch_ms, sync_seq) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
                        (
                            payload.id,
                            payload.ticket_id,
                            payload.guild_id,
                            payload.author_id,
                            payload.content,
                            payload.created_at_epoch_ms,
                        ),
                    )
                    .await?;
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE ticket_notes SET sync_seq = ?1 \
                         WHERE guild_id = ?2 AND ticket_id = ?3 AND id = ?4",
                        (
                            u64_to_i64(seq, "sync_seq")?,
                            payload.guild_id,
                            payload.ticket_id,
                            payload.id,
                        ),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn list_notes(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
    ) -> BoxFuture<'_, Result<Vec<TicketNote>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let rows = query_all_rows(
                &conn,
                "SELECT id, ticket_id, guild_id, author_id, content, created_at_epoch_ms \
                 FROM ticket_notes \
                 WHERE guild_id = ?1 AND ticket_id = ?2 \
                 ORDER BY created_at_epoch_ms ASC, id ASC",
                (guild_id.to_db_i64(), ticket_id.to_db_i64()),
            )
            .await
            .map_err(db_err_to_app)?;

            let mut notes = Vec::with_capacity(rows.len());
            for row in rows {
                let payload = TicketNoteOutboxPayload {
                    id: row
                        .get::<i64>(0)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    ticket_id: row
                        .get::<i64>(1)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    guild_id: row
                        .get::<i64>(2)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    author_id: row
                        .get::<i64>(3)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    content: row
                        .get::<String>(4)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    created_at_epoch_ms: row
                        .get::<i64>(5)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                };
                notes.push(payload.into_domain().map_err(db_err_to_app)?);
            }
            Ok(notes)
        })
    }

    fn delete_note(
        &self,
        guild_id: GuildId,
        ticket_id: TicketId,
        note_id: u64,
        actor_id: UserId,
    ) -> BoxFuture<'_, Result<bool, AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let gid_i64 = guild_id.to_db_i64();
            let tid_i64 = ticket_id.to_db_i64();
            let nid_i64 = u64_to_i64(note_id, "ticket_note.id").map_err(db_err_to_app)?;
            let actor_i64 = actor_id.to_db_i64();
            let payload_json = serde_json::to_string(&DeleteEntityOutboxPayload {
                guild_id: gid_i64,
                id: Some(nid_i64),
                ticket_id: Some(tid_i64),
                user_id: None,
                storage_key: None,
            })
            .map_err(DbError::from)
            .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                guild_id,
                OutboxEntity::TicketNote,
                format!("{}:{}", ticket_id.get(), note_id),
                OutboxOp::Delete,
                payload_json,
                now_ms,
            )?;

            let deleted = self
                .run_immediate_tx(false, move |tx| {
                    Box::pin(async move {
                        let changed = tx
                            .execute(
                                "DELETE FROM ticket_notes \
                                 WHERE guild_id = ?1 AND ticket_id = ?2 AND id = ?3 AND author_id = ?4",
                                (gid_i64, tid_i64, nid_i64, actor_i64),
                            )
                            .await?;
                        if changed == 0 {
                            return Ok(false);
                        }
                        let _ = insert_outbox_tx(tx, &outbox).await?;
                        Ok(true)
                    })
                })
                .await?;
            if deleted {
                self.outbox_notify.notify_one();
            }
            Ok(deleted)
        })
    }
}

impl ModerationRepo for DualDbAdapter {
    fn record_infraction<'a>(
        &'a self,
        infraction: &'a Infraction,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let payload =
                InfractionOutboxPayload::from_domain(infraction, now_ms).map_err(db_err_to_app)?;
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                infraction.guild_id,
                OutboxEntity::Infraction,
                infraction.id.get().to_string(),
                OutboxOp::Upsert,
                payload_json,
                now_ms,
            )?;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO infractions (
                            id, guild_id, target_user_id, moderator_id, kind, reason, active,
                            duration_secs, expires_at_epoch_ms, created_at_epoch_ms,
                            revoked_at_epoch_ms, revoked_by, sync_seq, updated_at_epoch_ms
                         ) VALUES (
                            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                            ?8, ?9, ?10,
                            ?11, ?12, 0, ?13
                         )",
                        params_from_iter([
                            Value::Integer(payload.id),
                            Value::Integer(payload.guild_id),
                            Value::Integer(payload.target_user_id),
                            Value::Integer(payload.moderator_id),
                            Value::Text(payload.kind),
                            Value::Text(payload.reason),
                            Value::Integer(i64::from(payload.active)),
                            Value::from(payload.duration_secs),
                            Value::from(payload.expires_at_epoch_ms),
                            Value::Integer(payload.created_at_epoch_ms),
                            Value::from(payload.revoked_at_epoch_ms),
                            Value::from(payload.revoked_by),
                            Value::Integer(now_ms),
                        ]),
                    )
                    .await?;
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE infractions SET sync_seq = ?1 WHERE guild_id = ?2 AND id = ?3",
                        (u64_to_i64(seq, "sync_seq")?, payload.guild_id, payload.id),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn get_infraction(
        &self,
        guild_id: GuildId,
        infraction_id: InfractionId,
    ) -> BoxFuture<'_, Result<Option<Infraction>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let row = query_opt_row(
                &conn,
                "SELECT id, guild_id, target_user_id, moderator_id, kind, reason, active, \
                 duration_secs, expires_at_epoch_ms, created_at_epoch_ms, revoked_at_epoch_ms, \
                 revoked_by, updated_at_epoch_ms \
                 FROM infractions WHERE guild_id = ?1 AND id = ?2",
                (guild_id.to_db_i64(), infraction_id.to_db_i64()),
            )
            .await
            .map_err(db_err_to_app)?;
            row.as_ref()
                .map(row_to_infraction)
                .transpose()
                .map_err(db_err_to_app)
        })
    }

    fn list_infractions(
        &self,
        guild_id: GuildId,
        target_user_id: Option<UserId>,
        kind: Option<InfractionKind>,
        after_epoch_ms: Option<i64>,
    ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let mut sql = String::from(
                "SELECT id, guild_id, target_user_id, moderator_id, kind, reason, active, \
                 duration_secs, expires_at_epoch_ms, created_at_epoch_ms, revoked_at_epoch_ms, \
                 revoked_by, updated_at_epoch_ms \
                 FROM infractions WHERE guild_id = ?1",
            );
            let mut params = vec![Value::Integer(guild_id.to_db_i64())];

            if let Some(uid) = target_user_id {
                let idx = params.len() + 1;
                let _ = write!(sql, " AND target_user_id = ?{idx}");
                params.push(Value::Integer(uid.to_db_i64()));
            }
            if let Some(k) = kind {
                let idx = params.len() + 1;
                let _ = write!(sql, " AND kind = ?{idx}");
                params.push(Value::Text(infraction_kind_as_str(k).to_owned()));
            }
            if let Some(after) = after_epoch_ms {
                let idx = params.len() + 1;
                let _ = write!(sql, " AND created_at_epoch_ms > ?{idx}");
                params.push(Value::Integer(after));
            }
            sql.push_str(" ORDER BY created_at_epoch_ms DESC, id DESC");

            let rows = query_all_rows(&conn, &sql, params_from_iter(params))
                .await
                .map_err(db_err_to_app)?;
            rows.iter()
                .map(row_to_infraction)
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err_to_app)
        })
    }

    fn update_infraction<'a>(
        &'a self,
        infraction: &'a Infraction,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let payload =
                InfractionOutboxPayload::from_domain(infraction, now_ms).map_err(db_err_to_app)?;
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                infraction.guild_id,
                OutboxEntity::Infraction,
                infraction.id.get().to_string(),
                OutboxOp::Upsert,
                payload_json,
                now_ms,
            )?;

            let inf_id_display = infraction.id;
            let gid_display = infraction.guild_id;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    let changed = tx
                        .execute(
                            "UPDATE infractions SET \
                                target_user_id = ?1, moderator_id = ?2, kind = ?3, reason = ?4, \
                                active = ?5, duration_secs = ?6, expires_at_epoch_ms = ?7, \
                                created_at_epoch_ms = ?8, revoked_at_epoch_ms = ?9, revoked_by = ?10, \
                                updated_at_epoch_ms = ?11 \
                             WHERE guild_id = ?12 AND id = ?13",
                            params_from_iter([
                                Value::Integer(payload.target_user_id),
                                Value::Integer(payload.moderator_id),
                                Value::Text(payload.kind),
                                Value::Text(payload.reason),
                                Value::Integer(i64::from(payload.active)),
                                Value::from(payload.duration_secs),
                                Value::from(payload.expires_at_epoch_ms),
                                Value::Integer(payload.created_at_epoch_ms),
                                Value::from(payload.revoked_at_epoch_ms),
                                Value::from(payload.revoked_by),
                                Value::Integer(now_ms),
                                Value::Integer(payload.guild_id),
                                Value::Integer(payload.id),
                            ]),
                        )
                        .await?;
                    if changed == 0 {
                        return Err(DbError::NotFound(format!(
                            "infraction {inf_id_display} not found in guild {gid_display}"
                        )));
                    }
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE infractions SET sync_seq = ?1 WHERE guild_id = ?2 AND id = ?3",
                        (u64_to_i64(seq, "sync_seq")?, payload.guild_id, payload.id),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn list_expired_active(
        &self,
        now_ms: i64,
        limit: u32,
    ) -> BoxFuture<'_, Result<Vec<Infraction>, AppError>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let rows = query_all_rows(
                &conn,
                "SELECT id, guild_id, target_user_id, moderator_id, kind, reason, active, \
                 duration_secs, expires_at_epoch_ms, created_at_epoch_ms, revoked_at_epoch_ms, \
                 revoked_by, updated_at_epoch_ms \
                 FROM infractions \
                 WHERE active = 1 AND expires_at_epoch_ms IS NOT NULL AND expires_at_epoch_ms <= ?1 \
                 ORDER BY expires_at_epoch_ms ASC, guild_id ASC, id ASC LIMIT ?2",
                (now_ms, i64::from(limit)),
            )
            .await
            .map_err(db_err_to_app)?;

            rows.iter()
                .map(row_to_infraction)
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err_to_app)
        })
    }
}

impl EconomyRepo for DualDbAdapter {
    fn get_member_economy(
        &self,
        guild_id: GuildId,
        user_id: UserId,
    ) -> BoxFuture<'_, Result<Option<MemberEconomy>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let row = query_opt_row(
                &conn,
                "SELECT guild_id, user_id, coins, xp, level, daily_streak, \
                 last_daily_claim_epoch_ms, last_xp_epoch_ms, updated_at_epoch_ms \
                 FROM member_economy WHERE guild_id = ?1 AND user_id = ?2",
                (guild_id.to_db_i64(), user_id.to_db_i64()),
            )
            .await
            .map_err(db_err_to_app)?;
            row.as_ref()
                .map(row_to_member_economy)
                .transpose()
                .map_err(db_err_to_app)
        })
    }

    fn upsert_member_economy<'a>(
        &'a self,
        member: &'a MemberEconomy,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let payload = MemberEconomyOutboxPayload::from_domain(member).map_err(db_err_to_app)?;
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                member.guild_id,
                OutboxEntity::MemberEconomy,
                format!("{}:{}", member.guild_id.get(), member.user_id.get()),
                OutboxOp::Upsert,
                payload_json,
                now_ms,
            )?;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO member_economy (
                            guild_id, user_id, coins, xp, level, daily_streak,
                            last_daily_claim_epoch_ms, last_xp_epoch_ms, updated_at_epoch_ms, sync_seq
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0) \
                         ON CONFLICT (guild_id, user_id) DO UPDATE SET \
                             coins = excluded.coins, \
                             xp = excluded.xp, \
                             level = excluded.level, \
                             daily_streak = excluded.daily_streak, \
                             last_daily_claim_epoch_ms = excluded.last_daily_claim_epoch_ms, \
                             last_xp_epoch_ms = excluded.last_xp_epoch_ms, \
                             updated_at_epoch_ms = excluded.updated_at_epoch_ms",
                        params_from_iter([
                            Value::Integer(payload.guild_id),
                            Value::Integer(payload.user_id),
                            Value::Integer(payload.coins),
                            Value::Integer(payload.xp),
                            Value::Integer(payload.level),
                            Value::Integer(payload.daily_streak),
                            Value::from(payload.last_daily_claim_epoch_ms),
                            Value::from(payload.last_xp_epoch_ms),
                            Value::Integer(payload.updated_at_epoch_ms),
                        ]),
                    )
                    .await?;
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE member_economy SET sync_seq = ?1 WHERE guild_id = ?2 AND user_id = ?3",
                        (u64_to_i64(seq, "sync_seq")?, payload.guild_id, payload.user_id),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn list_leaderboard(
        &self,
        guild_id: GuildId,
        sort: LeaderboardSort,
        limit: u32,
        offset: u32,
    ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let sql = match sort {
                LeaderboardSort::Xp => {
                    "SELECT user_id, xp, level, updated_at_epoch_ms \
                     FROM member_economy WHERE guild_id = ?1 \
                     ORDER BY xp DESC, updated_at_epoch_ms ASC, (user_id >= 0) DESC, user_id ASC \
                     LIMIT ?2 OFFSET ?3"
                }
                LeaderboardSort::Coins => {
                    "SELECT user_id, coins, level, updated_at_epoch_ms \
                     FROM member_economy WHERE guild_id = ?1 \
                     ORDER BY coins DESC, updated_at_epoch_ms ASC, (user_id >= 0) DESC, user_id ASC \
                     LIMIT ?2 OFFSET ?3"
                }
            };
            let rows = query_all_rows(
                &conn,
                sql,
                (guild_id.to_db_i64(), i64::from(limit), i64::from(offset)),
            )
            .await
            .map_err(db_err_to_app)?;

            let mut entries = Vec::with_capacity(rows.len());
            for (idx, row) in rows.iter().enumerate() {
                let mut entry = row_to_leaderboard_entry(row).map_err(db_err_to_app)?;
                entry.rank = if entry.score == 0 {
                    None
                } else {
                    let pos = usize::try_from(offset)
                        .unwrap_or(usize::MAX)
                        .saturating_add(idx)
                        .saturating_add(1);
                    u32::try_from(pos).ok()
                };
                entries.push(entry);
            }
            Ok(entries)
        })
    }

    fn list_all_member_scores(
        &self,
        guild_id: GuildId,
        sort: LeaderboardSort,
    ) -> BoxFuture<'_, Result<Vec<LeaderboardEntry>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let sql = match sort {
                LeaderboardSort::Xp => {
                    "SELECT user_id, xp, level, updated_at_epoch_ms \
                     FROM member_economy WHERE guild_id = ?1 \
                     ORDER BY xp DESC, updated_at_epoch_ms ASC, (user_id >= 0) DESC, user_id ASC"
                }
                LeaderboardSort::Coins => {
                    "SELECT user_id, coins, level, updated_at_epoch_ms \
                     FROM member_economy WHERE guild_id = ?1 \
                     ORDER BY coins DESC, updated_at_epoch_ms ASC, (user_id >= 0) DESC, user_id ASC"
                }
            };
            let rows = query_all_rows(&conn, sql, (guild_id.to_db_i64(),))
                .await
                .map_err(db_err_to_app)?;

            let mut entries = Vec::with_capacity(rows.len());
            for row in &rows {
                entries.push(row_to_leaderboard_entry(row).map_err(db_err_to_app)?);
            }

            sort_leaderboard(&mut entries);
            Ok(entries)
        })
    }
}

impl OutboxRepo for DualDbAdapter {
    fn enqueue<'a>(&'a self, record: &'a OutboxRecord) -> BoxFuture<'a, Result<u64, AppError>> {
        Box::pin(async move {
            let rec = record.clone();
            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move { insert_outbox_tx(tx, &rec).await })
            })
            .await
        })
    }

    fn fetch_pending(&self, limit: u32) -> BoxFuture<'_, Result<Vec<OutboxRecord>, AppError>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let rows = query_all_rows(
                &conn,
                "SELECT seq, guild_id, entity_type, entity_id, op, payload_json, \
                 created_at_epoch_ms, synced_at_epoch_ms \
                 FROM sync_outbox \
                 WHERE synced_at_epoch_ms IS NULL AND quarantined_at_epoch_ms IS NULL \
                 ORDER BY seq ASC LIMIT ?1",
                (i64::from(limit),),
            )
            .await
            .map_err(db_err_to_app)?;

            let mut records = Vec::with_capacity(rows.len());
            for row in rows {
                let seq = i64_to_u64(
                    row.get::<i64>(0)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                    "sync_outbox.seq",
                )
                .map_err(db_err_to_app)?;
                let guild_id = GuildId::from_db_i64(
                    row.get::<i64>(1)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                )?;
                let entity = parse_outbox_entity(
                    &row.get::<String>(2)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                )
                .map_err(db_err_to_app)?;
                let entity_id = row
                    .get::<String>(3)
                    .map_err(DbError::from)
                    .map_err(db_err_to_app)?;
                let op = parse_outbox_op(
                    &row.get::<String>(4)
                        .map_err(DbError::from)
                        .map_err(db_err_to_app)?,
                )
                .map_err(db_err_to_app)?;
                let payload_json = row
                    .get::<String>(5)
                    .map_err(DbError::from)
                    .map_err(db_err_to_app)?;
                let created_at_epoch_ms = row
                    .get::<i64>(6)
                    .map_err(DbError::from)
                    .map_err(db_err_to_app)?;
                let synced_at_epoch_ms = row
                    .get::<Option<i64>>(7)
                    .map_err(DbError::from)
                    .map_err(db_err_to_app)?;

                records.push(OutboxRecord {
                    seq: Some(seq),
                    guild_id,
                    entity,
                    entity_id,
                    op,
                    payload_json,
                    created_at_epoch_ms,
                    synced_at_epoch_ms,
                });
            }
            Ok(records)
        })
    }

    fn mark_synced<'a>(
        &'a self,
        seqs: &'a [u64],
        synced_at_epoch_ms: i64,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            if seqs.is_empty() {
                return Ok(());
            }
            let seqs_i64 = seqs
                .iter()
                .map(|&s| u64_to_i64(s, "sync_outbox.seq"))
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err_to_app)?;

            self.run_immediate_tx(false, move |tx| {
                Box::pin(async move {
                    for chunk in seqs_i64.chunks(200) {
                        let placeholders: String = (0..chunk.len())
                            .map(|idx| format!("?{}", idx + 2))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let sql = format!(
                            "UPDATE sync_outbox SET synced_at_epoch_ms = ?1 \
                             WHERE synced_at_epoch_ms IS NULL AND seq IN ({placeholders})"
                        );
                        let mut params = Vec::with_capacity(chunk.len() + 1);
                        params.push(Value::Integer(synced_at_epoch_ms));
                        for &seq in chunk {
                            params.push(Value::Integer(seq));
                        }
                        tx.execute(&sql, params_from_iter(params)).await?;
                    }
                    Ok(())
                })
            })
            .await
        })
    }
}

impl TranscriptStore for DualDbAdapter {
    fn save_compressed_html<'a>(
        &'a self,
        guild_id: GuildId,
        ticket_id: TicketId,
        html_gzip: &'a [u8],
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let byte_len = u64_to_i64(html_gzip.len() as u64, "ticket_transcripts.byte_len")
                .map_err(db_err_to_app)?;
            let gid_i64 = guild_id.to_db_i64();
            let tid_i64 = ticket_id.to_db_i64();
            let blob = html_gzip.to_vec();
            let placeholder = OutboxRecord::new(
                guild_id,
                OutboxEntity::TranscriptMetadata,
                "pending",
                OutboxOp::Upsert,
                "{}",
                now_ms,
            )?;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    // Allocate monotonic sync_outbox.seq first so storage_key stays
                    // strictly above any hydrated sync_seq watermark across rebuilds.
                    let seq = insert_outbox_tx(tx, &placeholder).await?;
                    let seq_i64 = u64_to_i64(seq, "sync_seq")?;
                    let storage_key =
                        format!("transcripts/{}/{}/{seq}", guild_id.get(), ticket_id.get());

                    let payload_json = serde_json::to_string(&TranscriptMetadataOutboxPayload {
                        guild_id: gid_i64,
                        ticket_id: tid_i64,
                        storage_key: storage_key.clone(),
                        byte_len,
                        created_at_epoch_ms: now_ms,
                    })?;
                    // Validate final OutboxRecord bounds before persisting.
                    let _final_outbox = OutboxRecord::new(
                        guild_id,
                        OutboxEntity::TranscriptMetadata,
                        storage_key.clone(),
                        OutboxOp::Upsert,
                        payload_json.clone(),
                        now_ms,
                    )?;

                    tx.execute(
                        "INSERT INTO ticket_transcripts \
                         (guild_id, ticket_id, storage_key, html_gzip, byte_len, created_at_epoch_ms, sync_seq) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        (
                            gid_i64,
                            tid_i64,
                            storage_key.as_str(),
                            blob,
                            byte_len,
                            now_ms,
                            seq_i64,
                        ),
                    )
                    .await?;
                    tx.execute(
                        "UPDATE sync_outbox SET entity_id = ?1, payload_json = ?2 WHERE seq = ?3",
                        (storage_key.as_str(), payload_json.as_str(), seq_i64),
                    )
                    .await?;
                    Ok(storage_key)
                })
            })
            .await
        })
    }

    fn load_compressed_html<'a>(
        &'a self,
        guild_id: GuildId,
        storage_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AppError>> {
        Box::pin(async move {
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let row = query_opt_row(
                &conn,
                "SELECT html_gzip FROM ticket_transcripts \
                 WHERE guild_id = ?1 AND storage_key = ?2",
                (guild_id.to_db_i64(), storage_key),
            )
            .await
            .map_err(db_err_to_app)?;

            match row {
                Some(row) => row
                    .get::<Option<Vec<u8>>>(0)
                    .map_err(DbError::from)
                    .map_err(db_err_to_app),
                None => Ok(None),
            }
        })
    }

    fn purge_expired(
        &self,
        guild_id: GuildId,
        cutoff_epoch_ms: i64,
        limit: u32,
    ) -> BoxFuture<'_, Result<u64, AppError>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(0);
            }
            let now_ms = self.clock.now_epoch_ms();
            let gid_i64 = guild_id.to_db_i64();

            let deleted_count = self
                .run_immediate_tx(false, move |tx| {
                    Box::pin(async move {
                        let rows = query_all_rows(
                            tx,
                            "SELECT storage_key FROM ticket_transcripts \
                             WHERE guild_id = ?1 AND created_at_epoch_ms < ?2 \
                             ORDER BY created_at_epoch_ms ASC, id ASC LIMIT ?3",
                            (gid_i64, cutoff_epoch_ms, i64::from(limit)),
                        )
                        .await?;
                        if rows.is_empty() {
                            return Ok(0_u64);
                        }
                        let mut keys = Vec::with_capacity(rows.len());
                        for row in rows {
                            keys.push(row.get::<String>(0)?);
                        }

                        let deleted = tx
                            .execute(
                                TURSO_TRANSCRIPT_RETENTION_SQL,
                                (gid_i64, cutoff_epoch_ms, i64::from(limit)),
                            )
                            .await?;

                        for storage_key in keys {
                            let payload_json = serde_json::to_string(&DeleteEntityOutboxPayload {
                                guild_id: gid_i64,
                                id: None,
                                ticket_id: None,
                                user_id: None,
                                storage_key: Some(storage_key.clone()),
                            })?;
                            let outbox = OutboxRecord::new(
                                guild_id,
                                OutboxEntity::TranscriptMetadata,
                                storage_key,
                                OutboxOp::Delete,
                                payload_json,
                                now_ms,
                            )?;
                            let _ = insert_outbox_tx(tx, &outbox).await?;
                        }
                        Ok(deleted)
                    })
                })
                .await?;

            if deleted_count > 0 {
                self.outbox_notify.notify_one();
            }
            Ok(deleted_count)
        })
    }
}

impl AuditLogRepo for DualDbAdapter {
    fn record_audit_log<'a>(
        &'a self,
        entry: &'a AuditLogEntry,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let now_ms = self.clock.now_epoch_ms();
            let payload = AuditLogPayloadDto::from_domain(entry).map_err(db_err_to_app)?;
            let payload_json = serde_json::to_string(&payload)
                .map_err(DbError::from)
                .map_err(db_err_to_app)?;
            let outbox = OutboxRecord::new(
                entry.guild_id,
                OutboxEntity::AuditLog,
                entry.id.to_string(),
                OutboxOp::Upsert,
                payload_json.clone(),
                now_ms,
            )?;

            self.run_immediate_tx(true, move |tx| {
                Box::pin(async move {
                    tx.execute(
                        "INSERT INTO audit_logs (id, guild_id, payload_json, created_at_epoch_ms, sync_seq) \
                         VALUES (?1, ?2, ?3, ?4, 0) \
                         ON CONFLICT (guild_id, id) DO UPDATE SET \
                             payload_json = excluded.payload_json, \
                             created_at_epoch_ms = excluded.created_at_epoch_ms",
                        (
                            payload.id,
                            payload.guild_id,
                            payload_json.as_str(),
                            payload.created_at_epoch_ms,
                        ),
                    )
                    .await?;
                    let seq = insert_outbox_tx(tx, &outbox).await?;
                    tx.execute(
                        "UPDATE audit_logs SET sync_seq = ?1 WHERE guild_id = ?2 AND id = ?3",
                        (u64_to_i64(seq, "sync_seq")?, payload.guild_id, payload.id),
                    )
                    .await?;
                    Ok(())
                })
            })
            .await
        })
    }

    fn list_audit_logs(
        &self,
        guild_id: GuildId,
        limit: u32,
    ) -> BoxFuture<'_, Result<Vec<AuditLogEntry>, AppError>> {
        Box::pin(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let conn = self.read_conn().map_err(db_err_to_app)?;
            let rows = query_all_rows(
                &conn,
                "SELECT payload_json FROM audit_logs \
                 WHERE guild_id = ?1 \
                 ORDER BY created_at_epoch_ms DESC, id DESC LIMIT ?2",
                (guild_id.to_db_i64(), i64::from(limit)),
            )
            .await
            .map_err(db_err_to_app)?;

            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let raw = row
                    .get::<String>(0)
                    .map_err(DbError::from)
                    .map_err(db_err_to_app)?;
                let dto: AuditLogPayloadDto = serde_json::from_str(&raw)
                    .map_err(DbError::from)
                    .map_err(db_err_to_app)?;
                out.push(dto.into_domain().map_err(db_err_to_app)?);
            }
            Ok(out)
        })
    }
}
