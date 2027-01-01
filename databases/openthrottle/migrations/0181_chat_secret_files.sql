-- The secrets otd wrote to private files for a thread's shell commands (plan 01a2c5bb). The value is
-- only ever in the file at `path`, never here.
CREATE TABLE chat_secret_files (
    id         TEXT PRIMARY KEY NOT NULL,
    chat_id    TEXT NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    path       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    -- When the file was deleted: it expired, its thread was archived or deleted, a new value
    -- replaced it, or the user removed it.
    removed_at INTEGER
) STRICT;

CREATE UNIQUE INDEX chat_secret_files_live ON chat_secret_files (chat_id, name)
    WHERE removed_at IS NULL;
