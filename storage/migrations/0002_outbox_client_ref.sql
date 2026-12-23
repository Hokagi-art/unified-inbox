-- One queued send per client reference per account.
--
-- `client_ref` is what the caller supplies so a retry does not queue the same message twice.
-- Without this index nothing enforced that, and the outbox could hold two rows for one intent.

CREATE UNIQUE INDEX IF NOT EXISTS idx_outbox_client_ref
    ON outbox (account_id, client_ref)
    WHERE client_ref IS NOT NULL;
