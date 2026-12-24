-- The relay's sequence number for a message, kept locally.
--
-- A draft from the relay says which message it answers with `reply_to_seq`, a relay-side sequence.
-- To put the draft on the right conversation the app has to map that number back to a thread, and
-- nothing else in the local schema carries it.

CREATE TABLE IF NOT EXISTS message_seqs (
    account_id TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    message_id TEXT NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    PRIMARY KEY (account_id, seq)
);
