-- Add per-row retry/quarantine tracking to sync_outbox to prevent head-of-line blocking.
ALTER TABLE sync_outbox ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_outbox ADD COLUMN last_error TEXT;
ALTER TABLE sync_outbox ADD COLUMN quarantined_at_epoch_ms INTEGER;
