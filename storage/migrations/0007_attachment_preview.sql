-- The smaller version of an attachment, when the provider offers one.
--
-- Telegram sends every size of a photo as its own file id, and only the largest was kept. Keeping
-- the id of a small size too is what lets a picture appear in the bubble while the full one is
-- still downloading. Null for every message stored before this, and for every provider that does
-- not offer sizes, which is why it is nullable rather than defaulted.
ALTER TABLE attachments ADD COLUMN preview_provider_id TEXT;
