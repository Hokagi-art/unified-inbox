-- Local drafts: replies an agent proposed, waiting for this person to approve them.
--
-- The relay has its own drafts table; this one is the phone's copy, with the same statuses, so the
-- card in a thread can be drawn from the local database without a network round trip. A draft is
-- not a message: it has a status and an expiry, and it must never be mistaken for something the
-- customer already received.

CREATE TABLE IF NOT EXISTS drafts (
    id             TEXT PRIMARY KEY,
    account_id     TEXT NOT NULL,
    reply_to_seq   INTEGER NOT NULL,
    thread_id      TEXT NOT NULL,
    status         TEXT NOT NULL,
    reply_kind     TEXT NOT NULL,
    body           TEXT NOT NULL,
    model_id       TEXT NOT NULL,
    model_sha256   TEXT NOT NULL,
    vision_model   TEXT NOT NULL DEFAULT '',
    prompt_version TEXT NOT NULL,
    kb_version     TEXT NOT NULL,
    used_rows      TEXT NOT NULL DEFAULT '',
    generated_at   TEXT NOT NULL,
    expires_at     TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_pending_local
    ON drafts (account_id, reply_to_seq)
    WHERE status = 'pending_approval';

CREATE INDEX IF NOT EXISTS idx_drafts_thread ON drafts (thread_id);
