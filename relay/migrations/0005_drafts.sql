-- Drafts: a reply an agent proposes, waiting for a person to approve it.
--
-- Drafts are their own surface, not a kind of message and not a variant inside WebhookEvent. A
-- draft is agent state with a lifetime and a status; a message is something that was sent. Mixing
-- them means an old client sees a message it cannot render, and it means a draft could be mistaken
-- for something the customer already received.
--
-- The partial unique index is the important line: at most one pending draft per inbound message.
-- A device restarting, or two devices racing, cannot leave two drafts for the person to choose
-- between. The older one is marked superseded when a newer one arrives.

CREATE TABLE IF NOT EXISTS drafts (
    id             TEXT PRIMARY KEY,
    account_id     TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    reply_to_seq   INTEGER NOT NULL,
    status         TEXT NOT NULL,
    reply_kind     TEXT NOT NULL,
    body           TEXT NOT NULL,
    model_id       TEXT NOT NULL,
    model_sha256   TEXT NOT NULL,
    prompt_version TEXT NOT NULL,
    kb_version     TEXT NOT NULL,
    generated_at   TEXT NOT NULL,
    expires_at     TEXT NOT NULL,
    created_at     TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_drafts_pending
    ON drafts (account_id, reply_to_seq)
    WHERE status = 'pending_approval';

CREATE INDEX IF NOT EXISTS idx_drafts_pull ON drafts (account_id, created_at);
