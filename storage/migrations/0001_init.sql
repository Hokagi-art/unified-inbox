-- Device side schema for unified-inbox.
--
-- Content that a person typed lives in `messages.payload` and `outbox.payload`. Those two
-- columns hold a sealed envelope (JSON) when a BodyCipher is configured, and plain JSON
-- otherwise. Everything else here is routing metadata: ids, timestamps, direction, flags.
-- File level encryption is SQLCipher's job; see docs/security-model.md.

CREATE TABLE IF NOT EXISTS accounts (
    id           TEXT PRIMARY KEY,
    channel      TEXT NOT NULL,
    external_id  TEXT NOT NULL,
    display_name TEXT NOT NULL,
    key_version  INTEGER NOT NULL DEFAULT 1,
    created_at   TEXT NOT NULL,
    UNIQUE (channel, external_id)
);

CREATE TABLE IF NOT EXISTS threads (
    id              TEXT PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    peer_id         TEXT NOT NULL,
    peer_name       TEXT,
    last_message_at TEXT NOT NULL,
    last_text       TEXT,
    last_direction  TEXT,
    unread          INTEGER NOT NULL DEFAULT 0,
    pinned          INTEGER NOT NULL DEFAULT 0,
    archived        INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, peer_id)
);

CREATE INDEX IF NOT EXISTS idx_threads_recent ON threads (last_message_at DESC);
CREATE INDEX IF NOT EXISTS idx_threads_account ON threads (account_id, last_message_at DESC);

CREATE TABLE IF NOT EXISTS messages (
    id             TEXT PRIMARY KEY,
    thread_id      TEXT NOT NULL REFERENCES threads (id) ON DELETE CASCADE,
    account_id     TEXT NOT NULL,
    provider_id    TEXT,
    conversation_id TEXT NOT NULL,
    peer_id        TEXT NOT NULL,
    direction      TEXT NOT NULL,
    kind           TEXT NOT NULL,
    payload        BLOB NOT NULL,
    encrypted      INTEGER NOT NULL DEFAULT 0,
    key_version    INTEGER,
    sent_at        TEXT NOT NULL,
    received_at    TEXT NOT NULL,
    status         TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_messages_provider
    ON messages (account_id, provider_id)
    WHERE provider_id IS NOT NULL AND provider_id <> '';
CREATE INDEX IF NOT EXISTS idx_messages_thread ON messages (thread_id, sent_at DESC);
CREATE INDEX IF NOT EXISTS idx_messages_account_sent ON messages (account_id, sent_at DESC);

CREATE TABLE IF NOT EXISTS attachments (
    message_id  TEXT NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    kind        TEXT NOT NULL,
    mime_type   TEXT,
    file_name   TEXT,
    size_bytes  INTEGER,
    provider_id TEXT,
    url         TEXT,
    local_path  TEXT,
    PRIMARY KEY (message_id, position)
);

CREATE TABLE IF NOT EXISTS cursors (
    account_id TEXT PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
    seq        INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT
);

CREATE TABLE IF NOT EXISTS outbox (
    id         TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    thread_id  TEXT NOT NULL,
    peer_id    TEXT NOT NULL,
    payload    BLOB NOT NULL,
    encrypted  INTEGER NOT NULL DEFAULT 0,
    key_version INTEGER,
    client_ref TEXT,
    state      TEXT NOT NULL DEFAULT 'pending',
    attempts   INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_outbox_state ON outbox (state, created_at);

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
