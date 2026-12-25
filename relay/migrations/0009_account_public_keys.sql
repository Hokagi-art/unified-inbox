-- Sealing at ingest: the public half of the account key, and which devices have published one.
--
-- The plan's cutover rule is that an account flips to the sealed format only when every active
-- device has published a public key, so the relay needs both facts: the account's current public
-- key, and how many active devices are still without one. A nullable column means an account that
-- has never published one keeps the old symmetric path, which is what makes the cutover gradual
-- rather than a flag day.

ALTER TABLE account_keys ADD COLUMN public_key TEXT;

ALTER TABLE devices ADD COLUMN public_key TEXT;
ALTER TABLE devices ADD COLUMN public_key_at TEXT;

-- Which format this account's stored messages use. NULL means the old symmetric envelope, which is
-- the state every existing account is in. 'sealed-v1' is the format the account key pair defines.
ALTER TABLE accounts ADD COLUMN seal_format TEXT;

CREATE INDEX IF NOT EXISTS devices_account_public_key
    ON devices (account_id, public_key);
