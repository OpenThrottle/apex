-- A subagent an agent starts itself (OT plan 95d8cd91, P8) is a read-only child thread of the chat
-- whose turn started it, marked native. It reuses `parent_chat_id`, so it goes with its parent; the
-- mark is what keeps it out of the thread list, the unread counts, the archive guard, the settle
-- sweep and every place a delegated chat counts.

ALTER TABLE chats ADD COLUMN native_subagent INTEGER NOT NULL DEFAULT 0
    CHECK (native_subagent IN (0, 1));

CREATE INDEX chats_native_children ON chats (parent_chat_id, created_at, id)
    WHERE native_subagent = 1;
