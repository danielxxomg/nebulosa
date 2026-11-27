-- Local Turso (0.8.x) initial schema adhering strictly to COMPAT.md.
-- Discord snowflakes use bitcast signed 64-bit integers (to_db_i64 / from_db_i64).
-- All timestamps use UTC epoch milliseconds (INTEGER).

CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    applied_at_epoch_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS guild_configs (
    guild_id INTEGER PRIMARY KEY,
    locale TEXT NOT NULL,
    config_json TEXT NOT NULL,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    updated_at_epoch_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ticket_sequences (
    guild_id INTEGER PRIMARY KEY,
    last_seq INTEGER NOT NULL,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    updated_at_epoch_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ticket_categories (
    id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    emoji TEXT,
    description TEXT,
    position INTEGER NOT NULL,
    custom_fields_json TEXT NOT NULL,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    updated_at_epoch_ms INTEGER NOT NULL,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_ticket_categories_guild_pos
    ON ticket_categories (guild_id, position ASC, id ASC);

CREATE TABLE IF NOT EXISTS tickets (
    id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    category_id INTEGER NOT NULL,
    channel_id INTEGER,
    author_id INTEGER NOT NULL,
    sequence_number INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'claimed', 'closed')),
    claimed_by INTEGER,
    parent_ticket_id INTEGER,
    depth INTEGER NOT NULL,
    subject TEXT NOT NULL,
    opened_at_epoch_ms INTEGER NOT NULL,
    last_activity_epoch_ms INTEGER NOT NULL,
    closed_at_epoch_ms INTEGER,
    scheduled_close_by INTEGER,
    scheduled_close_at_epoch_ms INTEGER,
    scheduled_close_reason TEXT,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    updated_at_epoch_ms INTEGER NOT NULL,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_tickets_guild_channel
    ON tickets (guild_id, channel_id);

CREATE INDEX IF NOT EXISTS idx_tickets_guild_status
    ON tickets (guild_id, status, opened_at_epoch_ms ASC, id ASC);

CREATE INDEX IF NOT EXISTS idx_tickets_guild_author_cat
    ON tickets (guild_id, author_id, category_id, status);

CREATE TABLE IF NOT EXISTS ticket_notes (
    id INTEGER NOT NULL,
    ticket_id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    author_id INTEGER NOT NULL,
    content TEXT NOT NULL,
    created_at_epoch_ms INTEGER NOT NULL,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, ticket_id, id)
);

CREATE INDEX IF NOT EXISTS idx_ticket_notes_guild_ticket
    ON ticket_notes (guild_id, ticket_id, created_at_epoch_ms ASC, id ASC);

CREATE TABLE IF NOT EXISTS infractions (
    id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    target_user_id INTEGER NOT NULL,
    moderator_id INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('warn', 'mute', 'kick', 'ban', 'tempban')),
    reason TEXT NOT NULL,
    active INTEGER NOT NULL CHECK (active IN (0, 1)),
    duration_secs INTEGER,
    expires_at_epoch_ms INTEGER,
    created_at_epoch_ms INTEGER NOT NULL,
    revoked_at_epoch_ms INTEGER,
    revoked_by INTEGER,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    updated_at_epoch_ms INTEGER NOT NULL,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_infractions_guild_target_created
    ON infractions (guild_id, target_user_id, created_at_epoch_ms DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_infractions_active_expires
    ON infractions (active, expires_at_epoch_ms);

CREATE TABLE IF NOT EXISTS member_economy (
    guild_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    coins INTEGER NOT NULL,
    xp INTEGER NOT NULL,
    level INTEGER NOT NULL,
    daily_streak INTEGER NOT NULL,
    last_daily_claim_epoch_ms INTEGER,
    last_xp_epoch_ms INTEGER,
    updated_at_epoch_ms INTEGER NOT NULL,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, user_id)
);

CREATE INDEX IF NOT EXISTS idx_member_economy_guild_xp
    ON member_economy (guild_id, xp DESC, updated_at_epoch_ms ASC, user_id ASC);

CREATE INDEX IF NOT EXISTS idx_member_economy_guild_coins
    ON member_economy (guild_id, coins DESC, updated_at_epoch_ms ASC, user_id ASC);

CREATE TABLE IF NOT EXISTS ticket_transcripts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    ticket_id INTEGER NOT NULL,
    storage_key TEXT NOT NULL UNIQUE,
    html_gzip BLOB,
    byte_len INTEGER NOT NULL,
    created_at_epoch_ms INTEGER NOT NULL,
    sync_seq INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_ticket_transcripts_guild_key
    ON ticket_transcripts (guild_id, storage_key);

CREATE INDEX IF NOT EXISTS idx_ticket_transcripts_guild_created
    ON ticket_transcripts (guild_id, created_at_epoch_ms ASC, id ASC);

CREATE TABLE IF NOT EXISTS sync_outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id INTEGER NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    op TEXT NOT NULL CHECK (op IN ('upsert', 'delete')),
    payload_json TEXT NOT NULL,
    created_at_epoch_ms INTEGER NOT NULL,
    synced_at_epoch_ms INTEGER
);

CREATE INDEX IF NOT EXISTS idx_sync_outbox_pending
    ON sync_outbox (synced_at_epoch_ms, seq ASC);

CREATE INDEX IF NOT EXISTS idx_sync_outbox_guild_seq
    ON sync_outbox (guild_id, seq ASC);

CREATE TABLE IF NOT EXISTS audit_logs (
    id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    created_at_epoch_ms INTEGER NOT NULL,
    sync_seq INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, id)
);

CREATE INDEX IF NOT EXISTS idx_audit_logs_guild_created
    ON audit_logs (guild_id, created_at_epoch_ms DESC, id DESC);
