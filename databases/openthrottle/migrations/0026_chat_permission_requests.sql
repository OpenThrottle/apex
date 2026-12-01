-- Tool-permission requests of a chat turn (plan chat-permission-prompts, decisions 4 and 6).
--
-- A prompting turn's agent asks before it uses a tool; the row is the request while it is pending
-- and the record of its answer after. `decision` is NULL until answered, then `allow` or `deny`;
-- `decided_by` is `user`, `cancel` (the turn was cancelled) or `interrupted` (restart or lease
-- loss: nobody answered, recorded as a deny). `deny_message` is what the agent is told on a deny.
-- The same changes are also stored as `permissionRequested` / `permissionResolved` chat events;
-- this table is what makes an answer once-only and checkable.

CREATE TABLE chat_permission_requests (
    turn_id      TEXT    NOT NULL REFERENCES chat_turns (id) ON DELETE CASCADE,
    request_id   TEXT    NOT NULL CHECK (length(request_id) > 0),
    tool         TEXT    NOT NULL,
    input_json   TEXT    NOT NULL CHECK (json_valid(input_json)),
    description  TEXT,
    blocked_path TEXT,
    requested_at INTEGER NOT NULL,
    decision     TEXT    CHECK (decision IN ('allow', 'deny')),
    deny_message TEXT,
    decided_by   TEXT    CHECK (decided_by IN ('user', 'cancel', 'interrupted')),
    decided_at   INTEGER,
    PRIMARY KEY (turn_id, request_id),
    CHECK ((decision IS NULL) = (decided_by IS NULL) AND (decision IS NULL) = (decided_at IS NULL))
) STRICT;

-- The turn's pending request, oldest first.
CREATE INDEX chat_permission_requests_pending ON chat_permission_requests (turn_id, requested_at)
    WHERE decision IS NULL;
