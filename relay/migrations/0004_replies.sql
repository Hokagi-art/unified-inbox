-- Replies: which inbound messages have already been answered, and by whom.
--
-- This table exists because the lease alone is not enough. A lease stops two agent devices working
-- on the same message at the same moment; it does not stop an agent replying to a customer that
-- Ahmed has already answered by hand from his phone. The dangerous case is not only the agent
-- answering twice, it is the agent talking over him.
--
-- So the row means "this inbound message has been answered", by anyone:
--   * an agent send is refused when the row exists;
--   * a human send is always allowed, and writes the row.
--
-- It is deliberately separate from `messages`, which expires on retention. A uniqueness record that
-- disappears with the messages it guards is not a guarantee. seq is monotonic per account and is
-- never reused, so the key stays meaningful after the inbound row is gone. Prune beyond a couple of
-- years at most, far past any retention window.

CREATE TABLE IF NOT EXISTS replies (
    account_id    TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    reply_to_seq  INTEGER NOT NULL,
    answered_by   TEXT NOT NULL,
    device_id     TEXT NOT NULL,
    outbound_seq  INTEGER NOT NULL,
    lease_id      TEXT,
    answered_at   TEXT NOT NULL,
    PRIMARY KEY (account_id, reply_to_seq)
);

CREATE INDEX IF NOT EXISTS idx_replies_answered_at ON replies (answered_at);
