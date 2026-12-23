-- Chats imported from an agent's own session files (plan 01a29eb2).
--
-- `imported_driver` and `imported_session_id`: the agent (its driver id: claude, codex, pi) and its
-- native session id, a unique pair, so a re-run finds the chat again. NULL for a chat made in apex.
-- Not null, they are also the "Imported from <agent>" badge.
-- `import_turn_count`: how many of the session's turns the import wrote. A chat whose highest turn
-- `seq` is above it has been continued in apex since, and a re-run leaves it alone.
-- `import_history_reason`: why the chat cannot be resumed in place (`folder_gone`, `subfolder`,
-- `not_git`, `no_folder`); such a chat has no target and no `chat_sessions` row. NULL when it can.
ALTER TABLE chats ADD COLUMN imported_driver TEXT;
ALTER TABLE chats ADD COLUMN imported_session_id TEXT;
ALTER TABLE chats ADD COLUMN import_turn_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE chats ADD COLUMN import_history_reason TEXT
    CHECK (import_history_reason IN ('folder_gone', 'subfolder', 'not_git', 'no_folder'));

CREATE UNIQUE INDEX chats_imported_session ON chats (imported_driver, imported_session_id)
    WHERE imported_driver IS NOT NULL;
