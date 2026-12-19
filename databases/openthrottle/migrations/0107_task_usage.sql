-- Agent usage joined to task outcome (plan 01a28f12): what each time the loop worked a task cost,
-- in turns, tokens, money and time, and how its gate ended. The driver's `Finished` totals are the
-- source; `usage_entries` joins at read time on (driver, agent_session_id) within a turn's window,
-- and nothing is copied from it. A value the driver did not report is NULL, never 0 or $0.

-- One row per time the loop works a task: its own pass, a review round, a race. Keyed by the work
-- session the loop begins for it; a session begun by hand (`begin_task_session`) has none.
CREATE TABLE task_attempts (
    session_id       TEXT    PRIMARY KEY NOT NULL REFERENCES work_sessions (id) ON DELETE CASCADE,
    run_id           TEXT    NOT NULL REFERENCES plan_runs (id) ON DELETE CASCADE,
    plan_id          TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    task_id          TEXT    NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    kind             TEXT    NOT NULL CHECK (kind IN ('task', 'review', 'race')),
    -- The review round a `review` attempt answered; set exactly for those.
    round_id         TEXT    REFERENCES task_reviews (id) ON DELETE SET NULL,
    -- The run's driver (a race's candidates carry their own on their turns).
    driver           TEXT    NOT NULL CHECK (driver <> ''),
    -- Routed, else what the CLI reported. NULL when neither: never guessed.
    model            TEXT,
    -- The effort asked for; NULL is the driver's default.
    effort           TEXT,
    -- The task's category, else its plan's, as it was when the attempt began.
    category         TEXT    NOT NULL,
    -- What its validation ended as; NULL when the attempt ended before a check ran.
    check_outcome    TEXT    CHECK (check_outcome IN ('passed', 'passed_after_fix', 'skipped', 'failed')),
    -- A race's candidate (0-based) whose commit landed; NULL when none won or not a race.
    winner_candidate INTEGER CHECK (winner_candidate IS NULL OR (kind = 'race' AND winner_candidate >= 0)),
    -- How the attempt returned; NULL exactly while it is open.
    ending           TEXT    CHECK (ending IN ('committed', 'no_changes', 'blocked', 'paused', 'cancelled')),
    started_at       INTEGER NOT NULL,
    ended_at         INTEGER,
    -- The runner's own clock over the attempt's agent turns and validation commands.
    agent_ms         INTEGER NOT NULL DEFAULT 0 CHECK (agent_ms >= 0),
    validation_ms    INTEGER NOT NULL DEFAULT 0 CHECK (validation_ms >= 0),
    CHECK ((ending IS NULL) = (ended_at IS NULL)),
    CHECK (kind = 'review' OR round_id IS NULL)
) STRICT;

CREATE INDEX task_attempts_by_task ON task_attempts (task_id, started_at);
CREATE INDEX task_attempts_by_run ON task_attempts (run_id, started_at);
CREATE INDEX task_attempts_by_ended ON task_attempts (ended_at) WHERE ended_at IS NOT NULL;

-- One row per agent turn the loop runs, written when the turn returns. A turn cut off by a lost
-- lease writes none.
CREATE TABLE task_turns (
    id               INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    run_id           TEXT    NOT NULL REFERENCES plan_runs (id) ON DELETE CASCADE,
    task_id          TEXT    NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    -- The attempt it belongs to; NULL exactly for a final-gate fix, which runs after the fixer
    -- task's attempt ended.
    attempt_id       TEXT    REFERENCES task_attempts (session_id) ON DELETE CASCADE,
    kind             TEXT    NOT NULL CHECK (kind IN (
                         'task', 'validation_fix', 'commit_fix', 'review', 'final_fix', 'race_candidate')),
    -- A race candidate's index (0-based); set exactly for `race_candidate`.
    candidate        INTEGER CHECK (candidate IS NULL OR candidate >= 0),
    driver           TEXT    NOT NULL CHECK (driver <> ''),
    model            TEXT,
    effort           TEXT,
    -- The id the agent CLI reported in `SessionStarted`; NULL when it reported none (no join).
    agent_session_id TEXT    CHECK (agent_session_id IS NULL OR agent_session_id <> ''),
    outcome          TEXT    NOT NULL CHECK (outcome IN ('success', 'error', 'usage_limited', 'cancelled')),
    -- `Finished.turns`; NULL when not reported, never 0.
    turns            INTEGER CHECK (turns IS NULL OR turns >= 0),
    -- `Finished.usage`, all four NULL together when it was not reported.
    input            INTEGER CHECK (input IS NULL OR input >= 0),
    output           INTEGER CHECK (output IS NULL OR output >= 0),
    cache_read       INTEGER CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write      INTEGER CHECK (cache_write IS NULL OR cache_write >= 0),
    -- `Finished.cost_usd`; NULL when not reported, never $0.
    cost_usd         REAL    CHECK (cost_usd IS NULL OR cost_usd >= 0),
    started_at       INTEGER NOT NULL,
    duration_ms      INTEGER NOT NULL CHECK (duration_ms >= 0),
    -- The validation (for `final_fix`, the gate re-run) that followed the turn; NULL when none did.
    check_result     TEXT    CHECK (check_result IN ('passed', 'failed', 'skipped')),
    CHECK ((kind = 'final_fix') = (attempt_id IS NULL)),
    CHECK ((kind = 'race_candidate') = (candidate IS NOT NULL)),
    CHECK ((input IS NULL) = (output IS NULL)
       AND (input IS NULL) = (cache_read IS NULL)
       AND (input IS NULL) = (cache_write IS NULL))
) STRICT;

CREATE INDEX task_turns_by_task ON task_turns (task_id, started_at);
CREATE INDEX task_turns_by_run ON task_turns (run_id, started_at);
CREATE INDEX task_turns_by_attempt ON task_turns (attempt_id) WHERE attempt_id IS NOT NULL;
CREATE INDEX task_turns_by_agent_session ON task_turns (agent_session_id, started_at)
    WHERE agent_session_id IS NOT NULL;
