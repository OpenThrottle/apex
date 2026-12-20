-- The built-in ot-mcp toolsets a delegated chat was given (plan 01a28f12): `delegate_chat` and
-- `delegate_task` take a `toolsets` list, applied after `none`, that cannot exceed what the
-- parent has. `toolsets` is the canonical `--toolsets` value (`none`, `none,issues`, `all`). A
-- delegated chat with no row here gets the core tools only; a chat with no parent gets every set.
-- Deleting the chat drops the row.
CREATE TABLE chat_mcp_toolsets (
    chat_id  TEXT PRIMARY KEY NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    toolsets TEXT NOT NULL CHECK (toolsets <> '')
);
