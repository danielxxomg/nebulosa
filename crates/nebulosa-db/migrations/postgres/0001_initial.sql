-- Supabase PostgreSQL (Supavisor :6543 compatible) initial schema.
-- All Discord snowflakes use bitcast signed BIGINT (to_db_i64 / from_db_i64).
-- All timestamps use UTC epoch milliseconds (BIGINT).
-- Target tables store sync_seq BIGINT for idempotent outbox upserts:
--   WHERE EXCLUDED.sync_seq > target.sync_seq.

CREATE TABLE IF NOT EXISTS schema_migrations (
    version BIGINT PRIMARY KEY,
    name TEXT NOT NULL,
    applied_at_epoch_ms BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS guild_configs (
    guild_id BIGINT PRIMARY KEY,
    locale TEXT NOT NULL,
    config_json JSONB NOT NULL,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    updated_at_epoch_ms BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS ticket_sequences (
    guild_id BIGINT PRIMARY KEY,
    last_seq BIGINT NOT NULL,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    updated_at_epoch_ms BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS ticket_categories (
    id BIGINT NOT NULL,
    guild_id BIGINT NOT NULL,
    name TEXT NOT NULL,
    emoji TEXT,
    description TEXT,
    position INTEGER NOT NULL,
    custom_fields_json JSONB NOT NULL,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    updated_at_epoch_ms BIGINT NOT NULL,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_ticket_categories_guild_pos
    ON ticket_categories (guild_id, position ASC, id ASC);

CREATE TABLE IF NOT EXISTS tickets (
    id BIGINT NOT NULL,
    guild_id BIGINT NOT NULL,
    category_id BIGINT NOT NULL,
    channel_id BIGINT,
    author_id BIGINT NOT NULL,
    sequence_number BIGINT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'claimed', 'closed')),
    claimed_by BIGINT,
    parent_ticket_id BIGINT,
    depth SMALLINT NOT NULL,
    subject TEXT NOT NULL,
    opened_at_epoch_ms BIGINT NOT NULL,
    last_activity_epoch_ms BIGINT NOT NULL,
    closed_at_epoch_ms BIGINT,
    scheduled_close_by BIGINT,
    scheduled_close_at_epoch_ms BIGINT,
    scheduled_close_reason TEXT,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    updated_at_epoch_ms BIGINT NOT NULL,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_tickets_guild_channel
    ON tickets (guild_id, channel_id)
    WHERE channel_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_tickets_guild_active
    ON tickets (guild_id, opened_at_epoch_ms ASC, id ASC)
    WHERE status IN ('open', 'claimed');

CREATE INDEX IF NOT EXISTS idx_tickets_guild_author_cat_active
    ON tickets (guild_id, author_id, category_id)
    WHERE status IN ('open', 'claimed');

CREATE TABLE IF NOT EXISTS ticket_notes (
    id BIGINT NOT NULL,
    ticket_id BIGINT NOT NULL,
    guild_id BIGINT NOT NULL,
    author_id BIGINT NOT NULL,
    content TEXT NOT NULL,
    created_at_epoch_ms BIGINT NOT NULL,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, ticket_id, id)
);

CREATE INDEX IF NOT EXISTS idx_ticket_notes_guild_ticket
    ON ticket_notes (guild_id, ticket_id, created_at_epoch_ms ASC, id ASC);

CREATE TABLE IF NOT EXISTS infractions (
    id BIGINT NOT NULL,
    guild_id BIGINT NOT NULL,
    target_user_id BIGINT NOT NULL,
    moderator_id BIGINT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('warn', 'mute', 'kick', 'ban', 'tempban')),
    reason TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    duration_secs BIGINT,
    expires_at_epoch_ms BIGINT,
    created_at_epoch_ms BIGINT NOT NULL,
    revoked_at_epoch_ms BIGINT,
    revoked_by BIGINT,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    updated_at_epoch_ms BIGINT NOT NULL,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_infractions_guild_target_created
    ON infractions (guild_id, target_user_id, created_at_epoch_ms DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_infractions_active_expires
    ON infractions (expires_at_epoch_ms ASC, guild_id ASC, id ASC)
    WHERE active = TRUE AND expires_at_epoch_ms IS NOT NULL;

CREATE TABLE IF NOT EXISTS member_economy (
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    coins BIGINT NOT NULL,
    xp BIGINT NOT NULL,
    level INTEGER NOT NULL,
    daily_streak INTEGER NOT NULL,
    last_daily_claim_epoch_ms BIGINT,
    last_xp_epoch_ms BIGINT,
    updated_at_epoch_ms BIGINT NOT NULL,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_member_economy_guild_xp
    ON member_economy (guild_id, xp DESC, updated_at_epoch_ms ASC, user_id ASC);

CREATE INDEX IF NOT EXISTS idx_member_economy_guild_coins
    ON member_economy (guild_id, coins DESC, updated_at_epoch_ms ASC, user_id ASC);

CREATE TABLE IF NOT EXISTS ticket_transcripts (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    ticket_id BIGINT NOT NULL,
    storage_key TEXT NOT NULL UNIQUE,
    html_gzip BYTEA,
    byte_len BIGINT NOT NULL,
    created_at_epoch_ms BIGINT NOT NULL,
    sync_seq BIGINT NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_ticket_transcripts_guild_key
    ON ticket_transcripts (guild_id, storage_key);

CREATE INDEX IF NOT EXISTS idx_ticket_transcripts_guild_created
    ON ticket_transcripts (guild_id, created_at_epoch_ms ASC, id ASC);

CREATE TABLE IF NOT EXISTS audit_logs (
    id BIGINT NOT NULL,
    guild_id BIGINT NOT NULL,
    payload_json JSONB NOT NULL,
    created_at_epoch_ms BIGINT NOT NULL,
    sync_seq BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_audit_logs_guild_created
    ON audit_logs (guild_id, created_at_epoch_ms DESC, id DESC);
