-- Reports agents wrote about OpenThrottle (plan 01a2d21b), scrubbed before they are stored, waiting
-- for the user to file or decline. `title` and `body` are exactly what filing sends. The chat, turn and
-- run ids stay here and are never filed; there is no foreign key, so a report outlives its thread.
CREATE TABLE agent_feedback (
    id           TEXT    PRIMARY KEY NOT NULL,
    kind         TEXT    NOT NULL CHECK (kind IN ('bug', 'confusing', 'missing', 'other')),
    subject      TEXT    NOT NULL CHECK (subject <> ''),
    expected     TEXT    NOT NULL,
    actual       TEXT    NOT NULL,
    workaround   TEXT    NOT NULL,
    user_asked   INTEGER NOT NULL CHECK (user_asked IN (0, 1)),
    chat_id      TEXT,
    turn_id      TEXT,
    run_id       TEXT,
    driver       TEXT,
    version      TEXT    NOT NULL,
    title        TEXT    NOT NULL CHECK (title <> ''),
    body         TEXT    NOT NULL CHECK (body <> ''),
    created_at   INTEGER NOT NULL,
    state        TEXT    NOT NULL DEFAULT 'pending'
                 CHECK (state IN ('pending', 'filing', 'filed', 'declined', 'failed')),
    issue_number INTEGER,
    issue_url    TEXT,
    failure      TEXT,
    CHECK ((state = 'filed') = (issue_url IS NOT NULL)),
    CHECK ((issue_url IS NULL) = (issue_number IS NULL)),
    CHECK ((state = 'failed') = (failure IS NOT NULL))
) STRICT;

CREATE INDEX agent_feedback_created ON agent_feedback (created_at);
