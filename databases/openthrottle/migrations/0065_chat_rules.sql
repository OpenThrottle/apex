-- no-transaction
-- "Always allow in this thread" rules (plan threads-ux-round).
--
-- `chat_rules` is what the user agreed to once on a permission card and wants the thread to apply
-- itself: one row per rule, of one chat, gone with it. A rule is a tool, a `kind` and a `value`
-- (`ot_domain::RuleSpec`): `command` (a program and its subcommand, `cargo test`), `exactCommand`
-- (one command, whole), `target` (an exact path or URL) or `input` (an exact tool input). The
-- daemon forms it from the stored request, and a later request of the same chat is answered `allow`
-- by it (`decided_by` = `rule`) only when it matches. Nothing here is copied to a fork, a child or
-- a rewind: the rows are keyed by the chat.
--
-- `decided_by` gains `rule`. SQLite cannot alter a CHECK, so `chat_permission_requests` is rebuilt
-- (0026 and 0029's columns, unchanged), and the `chat_states` view that reads it is dropped and
-- recreated as 0064 left it. Like 0061 this file opts out of sqlx's transaction (the
-- `-- no-transaction` first line is the directive and must stay first) and brackets its own, with
-- foreign keys off while the table is swapped.

PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

DROP VIEW chat_states;

CREATE TABLE chat_permission_requests_new (
    turn_id       TEXT    NOT NULL REFERENCES chat_turns (id) ON DELETE CASCADE,
    request_id    TEXT    NOT NULL CHECK (length(request_id) > 0),
    tool          TEXT    NOT NULL,
    input_json    TEXT    NOT NULL CHECK (json_valid(input_json)),
    description   TEXT,
    blocked_path  TEXT,
    requested_at  INTEGER NOT NULL,
    decision      TEXT    CHECK (decision IN ('allow', 'deny')),
    deny_message  TEXT,
    decided_by    TEXT    CHECK (decided_by IN ('user', 'cancel', 'interrupted', 'rule')),
    decided_at    INTEGER,
    questions_json TEXT   CHECK (questions_json IS NULL OR json_valid(questions_json)),
    answers_json  TEXT    CHECK (answers_json IS NULL OR json_valid(answers_json)),
    PRIMARY KEY (turn_id, request_id),
    CHECK ((decision IS NULL) = (decided_by IS NULL) AND (decision IS NULL) = (decided_at IS NULL))
) STRICT;

INSERT INTO chat_permission_requests_new
    (turn_id, request_id, tool, input_json, description, blocked_path, requested_at, decision,
     deny_message, decided_by, decided_at, questions_json, answers_json)
SELECT turn_id, request_id, tool, input_json, description, blocked_path, requested_at, decision,
       deny_message, decided_by, decided_at, questions_json, answers_json
FROM chat_permission_requests;

DROP TABLE chat_permission_requests;
ALTER TABLE chat_permission_requests_new RENAME TO chat_permission_requests;

-- The turn's pending request, oldest first.
CREATE INDEX chat_permission_requests_pending ON chat_permission_requests (turn_id, requested_at)
    WHERE decision IS NULL;

CREATE VIEW chat_states AS
WITH RECURSIVE
    open_requests (chat_id) AS (
        SELECT DISTINCT t.chat_id
        FROM chat_permission_requests r
        JOIN chat_turns t ON t.id = r.turn_id
        WHERE r.decision IS NULL AND t.status = 'RUNNING'
    ),
    waiting_up (chat_id, depth) AS (
        SELECT chat_id, 0 FROM open_requests
        UNION
        SELECT c.parent_chat_id, waiting_up.depth + 1
        FROM waiting_up
        JOIN chats c ON c.id = waiting_up.chat_id
        WHERE c.parent_chat_id IS NOT NULL AND waiting_up.depth < 32
    )
SELECT
    c.id AS chat_id,
    CASE
        WHEN c.id IN (SELECT chat_id FROM waiting_up) THEN 'needs_you'
        WHEN EXISTS (SELECT 1 FROM chat_turns t
                     WHERE t.chat_id = c.id
                       AND (t.status = 'RUNNING' OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL)))
            THEN 'working'
        WHEN c.unread
             AND (SELECT t.status FROM chat_turns t
                  WHERE t.chat_id = c.id AND t.kind = 'prompt'
                  ORDER BY t.seq DESC LIMIT 1) IN ('FAILED', 'INTERRUPTED')
            THEN 'needs_you'
        WHEN c.settled_at IS NULL
             AND (SELECT t.status FROM chat_turns t
                  WHERE t.chat_id = c.id AND t.kind = 'prompt'
                  ORDER BY t.seq DESC LIMIT 1) IN ('COMPLETED', 'CANCELLED')
             AND EXISTS (SELECT 1 FROM chat_unreviewed_files u WHERE u.chat_id = c.id)
            THEN 'to_review'
        ELSE 'idle'
    END AS state
FROM chats c;

CREATE TABLE chat_rules (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    chat_id    TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    tool       TEXT    NOT NULL CHECK (length(tool) > 0),
    kind       TEXT    NOT NULL CHECK (kind IN ('command', 'exactCommand', 'target', 'input')),
    value      TEXT    NOT NULL CHECK (length(value) > 0),
    created_at INTEGER NOT NULL,
    -- Allowing the same thing twice is one rule.
    UNIQUE (chat_id, tool, kind, value)
) STRICT;

CREATE INDEX chat_rules_chat ON chat_rules (chat_id, created_at);

-- Refuse to commit if the rebuild left any dangling reference (step 10 of SQLite's procedure).
CREATE TEMP TABLE _fk_check_guard (violations INTEGER NOT NULL CHECK (violations = 0));
INSERT INTO _fk_check_guard SELECT count(*) FROM pragma_foreign_key_check;
DROP TABLE _fk_check_guard;

COMMIT;

PRAGMA foreign_keys = ON;
