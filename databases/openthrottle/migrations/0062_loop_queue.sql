-- The loop queue: an ordered list of plans the OT Loop runs one after another, each through the
-- ordinary single-plan run path (a `plan_runs` row and its job). One queue per daemon.
--
-- `loop_queue` is a single row (id = 1): the queue's state and the settings every entry runs with.
--   state             IDLE | RUNNING | PAUSING | PAUSED | STOPPED (ot-domain `LoopQueueState`).
--   stack             1: each plan's branch starts from the last completed plan's branch.
--   on_failure        STOP | SKIP.
--   driver/model/effort  what each run uses; NULL takes the plan's run config, then the default.
--   stop_requested_at when `stop` found an entry running; the runner cancels that entry's run and
--                     clears it once the entry has settled.
--
-- `loop_queue_entries`: one row per plan, keyed by the plan (a plan is in the queue at most once).
--   position          queue order; the lowest QUEUED position runs next. Not unique, so a reorder
--                     can rewrite positions in place inside its transaction.
--   state             QUEUED | RUNNING | DONE | FAILED | SKIPPED (ot-domain `QueueEntryState`).
--   run_id            the run it produced (the latest, after a retry). Deleting the run clears it.
--   branch, base_branch, base_plan_id
--                     the run's branch, the branch it started from, and the plan whose branch that
--                     was (NULL: the default branch). Filled by the runner when the entry starts.
--   pr_number, pr_url the draft pull request the runner opened for it.
--   failure_reason    why it failed or was skipped.
--   interrupted_at    when otd restarted and found it running.
-- A partial unique index allows at most one RUNNING entry.

CREATE TABLE loop_queue (
    id                INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    state             TEXT    NOT NULL DEFAULT 'IDLE' CHECK (state IN (
                          'IDLE', 'RUNNING', 'PAUSING', 'PAUSED', 'STOPPED')),
    stack             INTEGER NOT NULL DEFAULT 1 CHECK (stack IN (0, 1)),
    on_failure        TEXT    NOT NULL DEFAULT 'STOP' CHECK (on_failure IN ('STOP', 'SKIP')),
    driver            TEXT,
    model             TEXT,
    effort            TEXT,
    stop_requested_at INTEGER,
    updated_at        INTEGER NOT NULL
) STRICT;

INSERT INTO loop_queue (id, updated_at) VALUES (1, 0);

CREATE TABLE loop_queue_entries (
    plan_id        TEXT    PRIMARY KEY NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    position       INTEGER NOT NULL,
    state          TEXT    NOT NULL DEFAULT 'QUEUED' CHECK (state IN (
                       'QUEUED', 'RUNNING', 'DONE', 'FAILED', 'SKIPPED')),
    run_id         TEXT    REFERENCES plan_runs (id) ON DELETE SET NULL,
    branch         TEXT,
    base_branch    TEXT,
    base_plan_id   TEXT    REFERENCES plans (id) ON DELETE SET NULL,
    pr_number      INTEGER,
    pr_url         TEXT,
    failure_reason TEXT,
    interrupted_at INTEGER,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    started_at     INTEGER,
    finished_at    INTEGER
) STRICT;

CREATE INDEX loop_queue_entries_by_position ON loop_queue_entries (position);
CREATE UNIQUE INDEX loop_queue_entries_one_running ON loop_queue_entries (state)
    WHERE state = 'RUNNING';
