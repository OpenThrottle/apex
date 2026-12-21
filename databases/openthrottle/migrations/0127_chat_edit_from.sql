-- Edit from here (plan 01a29437): the conversation goes back to before a message. The turn and the
-- ones after it stay, marked with the edit that hid them, and come back with Undo until the next
-- send. The new agent session ends the old one as `rewound`.

ALTER TABLE chat_turns ADD COLUMN rewound_by TEXT;

-- What the composer held when a turn was sent, when the sent prompt is not the whole of it (chips):
-- a `ComposerStashContent`.
ALTER TABLE chat_turns ADD COLUMN composed TEXT CHECK (composed IS NULL OR json_valid(composed));

-- The one edit of a chat that can still be undone. `session_seq` is the session open before it.
CREATE TABLE chat_edits (
    chat_id         TEXT    PRIMARY KEY NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    edit_id         TEXT    NOT NULL,
    session_seq     INTEGER NOT NULL,
    fork_session_id TEXT
) STRICT, WITHOUT ROWID;

-- SQLite cannot widen a CHECK, so `chat_sessions` is rebuilt.
CREATE TABLE chat_sessions_new (
    chat_id          TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    seq              INTEGER NOT NULL CHECK (seq > 0),
    session_id       TEXT,
    after_turn_seq   INTEGER NOT NULL DEFAULT 0 CHECK (after_turn_seq >= 0),
    started_at       INTEGER NOT NULL,
    ended_at         INTEGER,
    end_reason       TEXT    CHECK (end_reason IN ('cleared', 'restarted', 'compacted', 'switched',
                                                   'forked', 'forkedWithHistory', 'contextFull',
                                                   'rewound')),
    summary          TEXT,
    compact_turn_seq INTEGER,
    driver           TEXT    NOT NULL,
    PRIMARY KEY (chat_id, seq),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
) STRICT;

INSERT INTO chat_sessions_new (chat_id, seq, session_id, after_turn_seq, started_at, ended_at,
                               end_reason, summary, compact_turn_seq, driver)
SELECT chat_id, seq, session_id, after_turn_seq, started_at, ended_at, end_reason, summary,
       compact_turn_seq, driver
FROM chat_sessions;

DROP TABLE chat_sessions;
ALTER TABLE chat_sessions_new RENAME TO chat_sessions;
CREATE INDEX chat_sessions_by_session ON chat_sessions (session_id) WHERE session_id IS NOT NULL;

-- A hidden turn leaves the search index, and a restored one returns.
CREATE TRIGGER search_chat_turns_rewound AFTER UPDATE OF rewound_by ON chat_turns
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.chat_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;
