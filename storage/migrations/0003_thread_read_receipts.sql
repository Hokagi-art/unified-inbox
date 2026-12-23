-- A per-conversation override for read receipts.
--
-- NULL means "follow the global setting"; 0 and 1 mean he chose no or yes for this conversation.
-- The distinction is the point: a stored 0 must not be confused with "he has not chosen", or a
-- conversation he exempted while the global default was on would quietly go back to sending
-- receipts the moment the global default changed.

ALTER TABLE threads ADD COLUMN read_receipts INTEGER;
