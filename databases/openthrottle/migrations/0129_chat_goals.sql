-- A thread's goal (`/goal`, plan 01a29437). `turn_id` is its newest goal turn, the one whose reply
-- decides what happens next; `last_report` and `stalls` count turns with no progress.
CREATE TABLE chat_goals (
    chat_id     TEXT    PRIMARY KEY NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    criteria    TEXT    NOT NULL,
    state       TEXT    NOT NULL CHECK (state IN ('active', 'paused', 'stopped', 'met')),
    reason      TEXT,
    turns_used  INTEGER NOT NULL CHECK (turns_used >= 0),
    turn_limit  INTEGER NOT NULL CHECK (turn_limit > 0),
    turn_id     TEXT    NOT NULL,
    remaining   TEXT,
    last_report TEXT,
    stalls      INTEGER NOT NULL DEFAULT 0
) STRICT, WITHOUT ROWID;

-- Which goal turn this is; null for every other turn.
ALTER TABLE chat_turns ADD COLUMN goal_step INTEGER;
