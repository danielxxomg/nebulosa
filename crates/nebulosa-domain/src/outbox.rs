//! Transactional outbox domain records for local Turso -> Supabase sync.

use crate::{DomainError, GuildId};

/// Logical domain aggregate persisted in `sync_outbox`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutboxEntity {
    /// Guild configuration aggregate.
    GuildConfig,
    /// Support ticket aggregate.
    Ticket,
    /// Ticket category and custom field definitions.
    TicketCategory,
    /// Internal ticket staff note.
    TicketNote,
    /// Moderation infraction record.
    Infraction,
    /// Member economy & XP balance.
    MemberEconomy,
    /// Self-contained compressed HTML transcript metadata.
    TranscriptMetadata,
    /// Structured guild audit log record.
    AuditLog,
}

impl OutboxEntity {
    /// Canonical storage table/entity tag.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GuildConfig => "guild_config",
            Self::Ticket => "ticket",
            Self::TicketCategory => "ticket_category",
            Self::TicketNote => "ticket_note",
            Self::Infraction => "infraction",
            Self::MemberEconomy => "member_economy",
            Self::TranscriptMetadata => "transcript_metadata",
            Self::AuditLog => "audit_log",
        }
    }
}

/// Outbox mutation operation mirrored idempotently to Postgres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutboxOp {
    /// Insert or update row with `WHERE EXCLUDED.sync_seq > target.sync_seq`.
    Upsert,
    /// Tombstone / delete row.
    Delete,
}

impl OutboxOp {
    /// Canonical operation tag.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upsert => "upsert",
            Self::Delete => "delete",
        }
    }
}

/// Outbox record captured atomically within the same local Turso transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxRecord {
    /// Monotonic local sequence assigned by `Turso` (`None` prior to insert).
    pub seq: Option<u64>,
    /// Guild tenant identifier.
    pub guild_id: GuildId,
    /// Domain entity type.
    pub entity: OutboxEntity,
    /// Stable entity primary identifier string.
    pub entity_id: String,
    /// Idempotent mirror operation.
    pub op: OutboxOp,
    /// Serialized payload JSON.
    pub payload_json: String,
    /// Enqueue timestamp (UTC epoch ms).
    pub created_at_epoch_ms: i64,
    /// Sync acknowledgment timestamp (UTC epoch ms), if drained to Supabase.
    pub synced_at_epoch_ms: Option<i64>,
}

impl OutboxRecord {
    /// Creates a new unsynced [`OutboxRecord`] validating non-empty entity ID and JSON payload.
    ///
    /// # Errors
    ///
    /// Returns [`DomainError::Validation`] if `entity_id` or `payload_json` is empty.
    pub fn new(
        guild_id: GuildId,
        entity: OutboxEntity,
        entity_id: impl Into<String>,
        op: OutboxOp,
        payload_json: impl Into<String>,
        created_at_epoch_ms: i64,
    ) -> Result<Self, DomainError> {
        let entity_id = entity_id.into().trim().to_owned();
        if entity_id.is_empty() {
            return Err(DomainError::Validation(
                "outbox entity_id cannot be empty".to_owned(),
            ));
        }
        let payload_json = payload_json.into().trim().to_owned();
        if payload_json.is_empty() {
            return Err(DomainError::Validation(
                "outbox payload_json cannot be empty".to_owned(),
            ));
        }
        Ok(Self {
            seq: None,
            guild_id,
            entity,
            entity_id,
            op,
            payload_json,
            created_at_epoch_ms,
            synced_at_epoch_ms: None,
        })
    }

    /// Marks this outbox record as mirrored at `synced_at_epoch_ms`.
    pub const fn mark_synced(&mut self, synced_at_epoch_ms: i64) {
        self.synced_at_epoch_ms = Some(synced_at_epoch_ms);
    }

    /// Returns `true` when this outbox record has been acknowledged by Postgres.
    #[must_use]
    pub const fn is_synced(&self) -> bool {
        self.synced_at_epoch_ms.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbox_record_validates_fields_and_tracks_sync_state() -> Result<(), DomainError> {
        let gid = GuildId::new(1)?;
        assert!(
            OutboxRecord::new(gid, OutboxEntity::Ticket, "", OutboxOp::Upsert, "{}", 100).is_err()
        );
        assert!(
            OutboxRecord::new(gid, OutboxEntity::Ticket, "t1", OutboxOp::Upsert, " ", 100).is_err()
        );

        let mut rec = OutboxRecord::new(
            gid,
            OutboxEntity::GuildConfig,
            "1",
            OutboxOp::Upsert,
            r#"{"locale":"es"}"#,
            1_000,
        )?;
        assert!(!rec.is_synced());
        assert_eq!(rec.entity.as_str(), "guild_config");
        assert_eq!(rec.op.as_str(), "upsert");
        rec.mark_synced(2_000);
        assert!(rec.is_synced());
        assert_eq!(rec.synced_at_epoch_ms, Some(2_000));
        Ok(())
    }
}
