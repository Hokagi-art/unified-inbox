-- A short code for pairing, so a PC can join with six characters instead of a QR payload.
--
-- The QR still carries a 32-byte secret, which is the right credential for a camera. A person
-- typing on a PC cannot type that, and reading three long values off a phone screen and typing
-- them into a terminal is how a setup fails. The code is six characters from an alphabet without
-- the letters and digits that look alike, it expires with the ticket, it is single use, and a wrong
-- guess counts against the same attempt limit that burns a ticket.

ALTER TABLE pairings ADD COLUMN code TEXT;

CREATE UNIQUE INDEX IF NOT EXISTS idx_pairings_code ON pairings (code) WHERE code IS NOT NULL;
