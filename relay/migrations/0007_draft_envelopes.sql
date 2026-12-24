-- Drafts carry a sealed envelope, not a readable body.
--
-- The premise of the relay is that it holds bytes it cannot read: it stores what a device sealed
-- with the account key and hands it back to a device that holds that key. A draft is the agent's
-- reply to a customer, which is the same class of content as a message, so leaving its body in the
-- clear quietly broke that promise for exactly the words a person is about to send.
--
-- What stays in the clear is provenance, not content: which model produced it, which prompt and
-- knowledge-base versions, which message it answers, and when it expires. Those are facts about the
-- reply, not the reply.

ALTER TABLE drafts ADD COLUMN envelope TEXT;
ALTER TABLE drafts ADD COLUMN key_version INTEGER;
