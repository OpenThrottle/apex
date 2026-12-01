-- Chat archive, unread and fork (ADR-24 follow-up). None of these moves `chats.updated_at`.
--
-- `archived_at`: set to move a chat out of the default list into the archived one, cleared to
-- bring it back. A new user turn clears it.
-- `unread`: an explicit flag, set when a turn settles and by `chat.markUnread`, cleared by
-- `chat.send` and `chat.markRead`.
-- `forked_from_chat_id` / `fork_session_id`: a forked chat names its source, and holds the
-- source's driver session until its first turn forks it into a session of its own.

ALTER TABLE chats ADD COLUMN archived_at INTEGER;
ALTER TABLE chats ADD COLUMN unread INTEGER NOT NULL DEFAULT 0 CHECK (unread IN (0, 1));
ALTER TABLE chats ADD COLUMN forked_from_chat_id TEXT;
ALTER TABLE chats ADD COLUMN fork_session_id TEXT;

-- The default list leaves archived chats out; the archived list is by recency alone.
DROP INDEX chats_page;
CREATE INDEX chats_page ON chats (pinned DESC, updated_at DESC, id DESC)
    WHERE deleted_at IS NULL AND archived_at IS NULL;
CREATE INDEX chats_archived ON chats (updated_at DESC, id DESC)
    WHERE deleted_at IS NULL AND archived_at IS NOT NULL;
