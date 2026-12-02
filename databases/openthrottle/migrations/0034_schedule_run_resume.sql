-- A usage-limited scheduled run resumes by itself after the reset (plan 9be2c046): a continuation
-- run, trigger 'resume', linked to the run that was limited. A limited run the policy chose not to
-- resume keeps its reason in `held_reason`.
--
-- SQLite cannot widen a CHECK, so the table is rebuilt with 'resume' allowed and two new columns.

DROP INDEX schedule_runs_by_schedule;
DROP INDEX schedule_runs_open;
DROP INDEX schedule_runs_by_turn;
ALTER TABLE schedule_runs RENAME TO schedule_runs_old;

CREATE TABLE schedule_runs (
    id                    TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    schedule_id           TEXT    NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    trigger               TEXT    NOT NULL CHECK (trigger IN ('schedule', 'catchUp', 'runNow', 'resume')),
    status                TEXT    NOT NULL CHECK (status IN (
                              'QUEUED', 'RUNNING', 'COMPLETED', 'FAILED', 'CANCELLED',
                              'INTERRUPTED', 'USAGE_LIMITED', 'SKIPPED')),
    chat_id               TEXT    REFERENCES chats (id) ON DELETE SET NULL,
    turn_id               TEXT    REFERENCES chat_turns (id) ON DELETE SET NULL,
    checkout_id           TEXT,
    checkout_path         TEXT,
    scheduled_for         INTEGER NOT NULL,
    outcome               TEXT,
    usage_limit_window    TEXT,
    usage_limit_resets_at INTEGER,
    created_at            INTEGER NOT NULL,
    started_at            INTEGER,
    finished_at           INTEGER,
    -- For a 'resume' run: the usage-limited run it continues.
    resume_of_run_id      TEXT    REFERENCES schedule_runs (id) ON DELETE SET NULL,
    -- For a USAGE_LIMITED run left as it is: why it was not resumed.
    held_reason           TEXT
) STRICT;

INSERT INTO schedule_runs (id, schedule_id, trigger, status, chat_id, turn_id, checkout_id,
                           checkout_path, scheduled_for, outcome, usage_limit_window,
                           usage_limit_resets_at, created_at, started_at, finished_at)
SELECT id, schedule_id, trigger, status, chat_id, turn_id, checkout_id, checkout_path,
       scheduled_for, outcome, usage_limit_window, usage_limit_resets_at, created_at, started_at,
       finished_at
FROM schedule_runs_old;

DROP TABLE schedule_runs_old;

CREATE INDEX schedule_runs_by_schedule ON schedule_runs (schedule_id, created_at DESC, id DESC);
CREATE INDEX schedule_runs_open ON schedule_runs (schedule_id) WHERE status IN ('QUEUED', 'RUNNING');
CREATE INDEX schedule_runs_by_turn ON schedule_runs (turn_id) WHERE turn_id IS NOT NULL;
CREATE INDEX schedule_runs_by_resume_of ON schedule_runs (resume_of_run_id)
    WHERE resume_of_run_id IS NOT NULL;
