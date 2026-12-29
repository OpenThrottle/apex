-- What `ot step` could not finish (plan 735b50a9, C7 and C15).

-- The finished step whose name came back with another command, which stopped the run. Such a run
-- can only be started over: resuming it would meet the same step again.
ALTER TABLE schedule_runs ADD COLUMN changed_step TEXT;

-- A step's last failure, to show; nothing is skipped because of it. It goes when the step finishes.
CREATE TABLE schedule_run_step_failures (
    run_id    TEXT    NOT NULL REFERENCES schedule_runs (id) ON DELETE CASCADE,
    name      TEXT    NOT NULL CHECK (length(name) > 0),
    command   TEXT    NOT NULL,
    -- As a shell reports it: 128 + n when signal n ended it, 127 when there was no such program.
    exit_code INTEGER NOT NULL CHECK (exit_code <> 0),
    failed_at INTEGER NOT NULL,
    PRIMARY KEY (run_id, name)
) STRICT;
