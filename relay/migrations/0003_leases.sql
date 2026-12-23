-- Leases: one device at a time may work on one inbound message.
--
-- Two devices that both hold the account key will both see a new message. Without a lease they can
-- both draft a reply, and the customer gets two answers. The lease is the relay's answer to "who
-- owns this piece of work right now": the first device to claim wins, the others are told who holds
-- it and until when.
--
-- The row is keyed by the work, not by the device, so a claim is a single INSERT that either wins or
-- conflicts. expires_at is what makes a dead device recoverable: a lease that is past its expiry can
-- be taken by anyone, without a release from the holder that will never come.

CREATE TABLE IF NOT EXISTS leases (
    account_id       TEXT NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
    seq              INTEGER NOT NULL,
    holder_device_id TEXT NOT NULL,
    lease_id         TEXT NOT NULL,
    expires_at       TEXT NOT NULL,
    PRIMARY KEY (account_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_leases_expiry ON leases (expires_at);
