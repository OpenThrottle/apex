-- A loop agent turn can end on its time limit (plan 01a28f12, "bound an agent turn by time"): the
-- runner kills the agent once the turn outlives `turnTimeoutMinutes` and records the turn as
-- `timed_out`. SQLite cannot alter a CHECK, so `task_turns` is rebuilt with that outcome added.
-- No table references `task_turns`, so dropping it inside sqlx's transaction cascades nothing.

CREATE TABLE task_turns_new (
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
    outcome          TEXT    NOT NULL CHECK (outcome IN (
                         'success', 'error', 'usage_limited', 'cancelled', 'timed_out')),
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

INSERT INTO task_turns_new
    (id, run_id, task_id, attempt_id, kind, candidate, driver, model, effort, agent_session_id,
     outcome, turns, input, output, cache_read, cache_write, cost_usd, started_at, duration_ms,
     check_result)
SELECT id, run_id, task_id, attempt_id, kind, candidate, driver, model, effort, agent_session_id,
       outcome, turns, input, output, cache_read, cache_write, cost_usd, started_at, duration_ms,
       check_result
FROM task_turns;

DROP TABLE task_turns;
ALTER TABLE task_turns_new RENAME TO task_turns;

CREATE INDEX task_turns_by_task ON task_turns (task_id, started_at);
CREATE INDEX task_turns_by_run ON task_turns (run_id, started_at);
CREATE INDEX task_turns_by_attempt ON task_turns (attempt_id) WHERE attempt_id IS NOT NULL;
CREATE INDEX task_turns_by_agent_session ON task_turns (agent_session_id, started_at)
    WHERE agent_session_id IS NOT NULL;
