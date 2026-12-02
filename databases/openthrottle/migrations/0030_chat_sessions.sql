-- A chat's agent sessions, in order (plan 01a2344c: /clear, /compact and restarting the session).
--
-- A chat used to hold one driver session (`chats.resume_session_id`). Now it holds a sequence: the
-- latest row is the one the next turn resumes, and every earlier row says why it ended. The
-- transcript keeps every turn; a client draws a divider before the first turn of each session after
-- the first.
--
-- `session_id`: the driver's id, from the latest `SessionStarted` while this session is open. NULL
-- until the CLI reports one (a session started by `/clear` has none until its first turn runs).
-- `after_turn_seq`: the chat's last turn `seq` when the session began; turns with a higher `seq`
-- belong to it (until the next session's `after_turn_seq`). 0 for a chat's first session.
-- `end_reason`: why it ended, set with `ended_at`: `cleared`, `restarted` or `compacted`.
-- `summary`: for a session a compaction began, the summary of the session before it. Shown on the
-- divider, and sent ahead of the first turn when the driver could not compact natively.
-- `compact_turn_seq`: the turn `chat.compact` sent to compact this session. When it succeeds the
-- runner ends the session `compacted` and begins the next.

CREATE TABLE chat_sessions (
    chat_id          TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    seq              INTEGER NOT NULL CHECK (seq > 0),
    session_id       TEXT,
    after_turn_seq   INTEGER NOT NULL DEFAULT 0 CHECK (after_turn_seq >= 0),
    started_at       INTEGER NOT NULL,
    ended_at         INTEGER,
    end_reason       TEXT    CHECK (end_reason IN ('cleared', 'restarted', 'compacted')),
    summary          TEXT,
    compact_turn_seq INTEGER,
    PRIMARY KEY (chat_id, seq),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
) STRICT;

-- Every chat that had a session keeps it as its first.
INSERT INTO chat_sessions (chat_id, seq, session_id, after_turn_seq, started_at)
SELECT id, 1, resume_session_id, 0, created_at FROM chats WHERE resume_session_id IS NOT NULL;

ALTER TABLE chats DROP COLUMN resume_session_id;
