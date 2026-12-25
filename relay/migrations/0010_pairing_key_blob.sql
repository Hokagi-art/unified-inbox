-- A pairing ticket that carries the account's key material from the device that holds it.
--
-- The relay mints the pairing secret today, which is fine while the relay also holds the account
-- key: it is handing over something it can already open. A sealed account is different. The
-- X25519 pair is the only thing that makes a stored body unreadable to the relay, so a secret the
-- relay minted would let a compromised relay wrap that pair itself. The device that holds the pair
-- therefore draws the secret, stores only its hash here, and leaves the wrapped material in
-- `key_blob`, which the relay passes through without being able to open it.
--
-- NULL means the old flow: the relay minted the secret and seals the account key at claim time.

ALTER TABLE pairings ADD COLUMN key_blob TEXT;
