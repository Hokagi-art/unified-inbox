-- Relay schema.
--
-- Message bodies are never stored in the clear: `messages.envelope` holds an AES-256-GCM
-- envelope sealed with a subkey of the account key, which is itself stored wrapped under the
-- Worker's MASTER_KEY. The relay can read messages while handling a request, which is exactly
-- why this system is not end to end encrypted. See docs/security-model.md.

CREATE TABLE IF NOT EXISTS accounts (
    id              TEXT PRIMARY KEY,
    channel         TEXT NOT NULL,
    external_id     TEXT NOT NULL,
    display_name    TEXT NOT NULL,
    key_version     INTEGER NOT NULL DEFAULT 1,
    retention_hours INTEGER NOT NULL DEFAULT 72,
    created_at      TEXT NOT NULL,
    UNIQUE (channel, external_id)
);

-- One row per key version. Old versions stay until their messages expire, because a device
-- that has not synced yet still needs to read them.
CREATE TABLE IF NOT EXISTS account_keys (
    account_id   TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    key_version  INTEGER NOT NULL,
    key_envelope TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    retire_at    TEXT,
    PRIMARY KEY (account_id, key_version)
);

CREATE TABLE IF NOT EXISTS devices (
    id           TEXT PRIMARY KEY,
    account_id   TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    label        TEXT NOT NULL,
    platform     TEXT NOT NULL,
    token_hash   TEXT NOT NULL,
    key_version  INTEGER NOT NULL,
    last_seq     INTEGER NOT NULL DEFAULT 0,
    revoked      INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL,
    last_seen_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_devices_account ON devices (account_id, revoked);
CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_token ON devices (token_hash);

CREATE TABLE IF NOT EXISTS pairings (
    id                TEXT PRIMARY KEY,
    account_id        TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    secret_hash       TEXT NOT NULL,
    device_label      TEXT NOT NULL,
    key_version       INTEGER NOT NULL,
    created_at        TEXT NOT NULL,
    expires_at        TEXT NOT NULL,
    claimed_at        TEXT,
    claimed_device_id TEXT
);

CREATE INDEX IF NOT EXISTS idx_pairings_expiry ON pairings (expires_at);

CREATE TABLE IF NOT EXISTS messages (
    account_id          TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    seq                 INTEGER NOT NULL,
    kind                TEXT NOT NULL,
    dedupe_key          TEXT NOT NULL,
    provider_message_id TEXT NOT NULL,
    conversation_id     TEXT NOT NULL,
    direction           TEXT NOT NULL,
    key_version         INTEGER NOT NULL,
    envelope            TEXT NOT NULL,
    received_at         TEXT NOT NULL,
    expires_at          TEXT NOT NULL,
    PRIMARY KEY (account_id, seq),
    UNIQUE (account_id, dedupe_key)
);

CREATE INDEX IF NOT EXISTS idx_messages_expiry ON messages (expires_at);
CREATE INDEX IF NOT EXISTS idx_messages_pull ON messages (account_id, seq);
