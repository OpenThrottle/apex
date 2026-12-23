-- A thread moved to another machine, or made there from one (OT plan 01a2a1cb, R13). `to` marks
-- the source thread read-only ("Continued on <environment>") with the new thread's id; `from`
-- marks the new thread with where it came from. At most one row per thread.

CREATE TABLE chat_continuations (
    chat_id       TEXT    NOT NULL PRIMARY KEY REFERENCES chats (id) ON DELETE CASCADE,
    direction     TEXT    NOT NULL CHECK (direction IN ('from', 'to')),
    machine       TEXT    NOT NULL,
    environment   TEXT    NOT NULL,
    other_chat_id TEXT    NOT NULL,
    at            INTEGER NOT NULL
);
