-- Run and stop actions when a thread settles (plan 01a2bf50).
-- Written with settled_at when a chat goes from active to settled, and cleared once otd has acted on
-- that settle. It counts only while it equals settled_at, so a chat brought back before then owes
-- nothing. A chat created settled (an import), or settled before this migration, never has one.

ALTER TABLE chats ADD COLUMN settle_due_at INTEGER;

CREATE INDEX chats_settle_due ON chats (settle_due_at) WHERE settle_due_at IS NOT NULL;
