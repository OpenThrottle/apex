-- Delegated subagents (plan 01a2344c): a chat that another chat's agent started with
-- `delegate_task` names that chat as its parent. A child is an ordinary chat in every other way:
-- it has its own turns and timeline, and the user can type into it. Deleting a parent for good
-- leaves its children as top-level chats. NULL for every chat a person or a schedule started.

ALTER TABLE chats ADD COLUMN parent_chat_id TEXT REFERENCES chats (id) ON DELETE SET NULL;

-- A parent's children, oldest first (the Agents list, the stop cascade and the archive guard).
CREATE INDEX chats_children ON chats (parent_chat_id, created_at, id)
    WHERE parent_chat_id IS NOT NULL;
