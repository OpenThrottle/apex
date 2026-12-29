-- Captures the retention setting deleted (`captures.retentionDays`, OT plan 01a2bf4f, decision 16): a
-- thread that links to one says it was removed, instead of offering a file that is gone.
CREATE TABLE removed_captures (
    path       TEXT PRIMARY KEY NOT NULL,
    -- The thread it was recorded in.
    chat_id    TEXT NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    removed_at INTEGER NOT NULL
) STRICT;

CREATE INDEX removed_captures_chat ON removed_captures (chat_id);
