-- A forked chat's first session records how it was forked (plan "Handoffs and subagents": fork on
-- every agent): `forked` for the agent's own fork, `forkedWithHistory` for a fork that starts from
-- the thread's handoff history. SQLite cannot widen a CHECK, so the table is rebuilt.

CREATE TABLE chat_sessions_new (
    chat_id          TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    seq              INTEGER NOT NULL CHECK (seq > 0),
    session_id       TEXT,
    after_turn_seq   INTEGER NOT NULL DEFAULT 0 CHECK (after_turn_seq >= 0),
    started_at       INTEGER NOT NULL,
    ended_at         INTEGER,
    end_reason       TEXT    CHECK (end_reason IN ('cleared', 'restarted', 'compacted', 'switched',
                                                   'forked', 'forkedWithHistory')),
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
