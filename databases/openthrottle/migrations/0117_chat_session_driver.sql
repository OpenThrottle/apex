-- A chat's agent session records the driver that ran it (plan "Handoffs and subagents": switch
-- agent mid-thread), so a driver session id is never resumed by another CLI. A switch ends the
-- open session as `switched` and begins one under the new driver.
--
-- SQLite cannot widen a CHECK, so the table is rebuilt: `driver` is new and `end_reason` also
-- allows `switched`. Every existing session takes its chat's driver (until now fixed for life).

CREATE TABLE chat_sessions_new (
    chat_id          TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    seq              INTEGER NOT NULL CHECK (seq > 0),
    session_id       TEXT,
    after_turn_seq   INTEGER NOT NULL DEFAULT 0 CHECK (after_turn_seq >= 0),
    started_at       INTEGER NOT NULL,
    ended_at         INTEGER,
    end_reason       TEXT    CHECK (end_reason IN ('cleared', 'restarted', 'compacted', 'switched')),
    summary          TEXT,
    compact_turn_seq INTEGER,
    driver           TEXT    NOT NULL,
    PRIMARY KEY (chat_id, seq),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
) STRICT;

INSERT INTO chat_sessions_new (chat_id, seq, session_id, after_turn_seq, started_at, ended_at,
                               end_reason, summary, compact_turn_seq, driver)
SELECT s.chat_id, s.seq, s.session_id, s.after_turn_seq, s.started_at, s.ended_at, s.end_reason,
       s.summary, s.compact_turn_seq, c.driver
FROM chat_sessions s JOIN chats c ON c.id = s.chat_id;

DROP TABLE chat_sessions;
ALTER TABLE chat_sessions_new RENAME TO chat_sessions;
CREATE INDEX chat_sessions_by_session ON chat_sessions (session_id) WHERE session_id IS NOT NULL;
