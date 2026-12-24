-- Where a polling adapter has read up to, per channel and account.
--
-- Long polling asks the provider for everything after a cursor. The cursor has to survive a
-- restart, or a restart replays the whole backlog: the dedupe would swallow the repeats, but the
-- provider would be asked for them again on every start, and a long outage would turn into a
-- large replay. Written only after the batch is stored, so a crash between the two replays a batch
-- instead of skipping one - the safe direction, because dedupe makes a replay free.

CREATE TABLE IF NOT EXISTS poll_state (
  channel     TEXT NOT NULL,
  account_id  TEXT NOT NULL,
  cursor      TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  PRIMARY KEY (channel, account_id)
);
