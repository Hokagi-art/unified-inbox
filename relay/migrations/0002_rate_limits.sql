-- Fixed window rate limits, and a cap on how many times one pairing ticket can be guessed.
--
-- The counter lives in D1 rather than in memory: a Worker isolate is created and thrown away at
-- Cloudflare's discretion, so an in-process counter would reset under exactly the burst of
-- requests an attacker sends. One row per bucket and window, incremented with a single upsert.

CREATE TABLE IF NOT EXISTS rate_limits (
    bucket       TEXT NOT NULL,
    window_start INTEGER NOT NULL,
    count        INTEGER NOT NULL,
    PRIMARY KEY (bucket, window_start)
);

CREATE INDEX IF NOT EXISTS idx_rate_limits_window ON rate_limits (window_start);

-- How many wrong secrets have been presented for this ticket, and when it was burned. A ticket
-- that is guessed at too often stops working even if the right secret shows up afterwards.
ALTER TABLE pairings ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pairings ADD COLUMN burned_at TEXT;
