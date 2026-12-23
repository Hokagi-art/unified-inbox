-- A per-platform override for read receipts.
--
-- A row exists only when the user chose something for that platform: 1 sends receipts, 0 suppresses
-- them. No row means "inherit the global setting", which is the same three-state model the
-- per-conversation override uses, expressed as presence rather than a nullable column, so there is
-- no NULL to misread as "off".

CREATE TABLE IF NOT EXISTS platform_read_receipts (
    channel       TEXT PRIMARY KEY,
    read_receipts INTEGER NOT NULL
);
