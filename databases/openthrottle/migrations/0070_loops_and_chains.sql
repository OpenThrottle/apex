-- Loops and chains (OT plan 01a25266), replacing the single loop queue of 0062.
--
-- `loops`: one plan worked task by task to a pull request (ot-domain `Loop`). Each try is an
-- attempt, a `plan_runs` row linked by `plan_runs.loop_id`; a retry is a new attempt of the loop.
--   state             PAUSED | WAITING | RUNNING | DONE | FAILED | STOPPED (ot-domain `LoopState`).
--                     WAITING and RUNNING are active: at most one active loop per plan.
--   origin            USER | AGENT: who started it. User loops take a free slot first.
--   parent_loop_id    the loop that delegated it (directly or through a chain). Deleting the
--                     parent unlinks it.
--   depth             0 for a user's loop, the parent's plus one for a child; at most 2.
--   driver/model/effort  what its attempts use; NULL takes the plan's run config, then the default.
--   auto_start_children  1: what its agents delegate starts at once; 0: it lands PAUSED.
--   failure_reason    why its latest attempt failed, or why it stopped.
--
-- `chains`: an optional ordered group of loops, worked one after another (ot-domain `Chain`).
--   state             IDLE | RUNNING | PAUSING | PAUSED | STOPPED (ot-domain `ChainState`).
--   stack             1: each plan's branch starts from the last completed plan's branch in the
--                     same chain. Stacking never crosses chains.
--   on_failure        STOP | SKIP.
--   driver/model/effort  the defaults its loops start with.
--   origin, parent_loop_id  as for a loop: a delegated chain is one child of its parent.
--   stop_requested_at when `stop` found an entry running; cleared once the entry has settled.
--
-- `chain_entries`: one row per plan per chain, keyed (chain_id, plan_id). The columns are 0062's,
-- plus `loop_id`, the loop the entry started. A partial unique index allows at most one RUNNING
-- entry per chain.
--
-- Data: every plan with runs gets one loop holding all of them, its state taken from the latest
-- run (QUEUED: WAITING, IN_PROGRESS: RUNNING, COMPLETED: DONE, CANCELLED: STOPPED, else FAILED).
-- The queue's row and entries become a chain named "Queue" with the same settings and entries.

CREATE TABLE loops (
    id                  TEXT    PRIMARY KEY NOT NULL,
    plan_id             TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    state               TEXT    NOT NULL DEFAULT 'WAITING' CHECK (state IN (
                            'PAUSED', 'WAITING', 'RUNNING', 'DONE', 'FAILED', 'STOPPED')),
    origin              TEXT    NOT NULL DEFAULT 'USER' CHECK (origin IN ('USER', 'AGENT')),
    parent_loop_id      TEXT    REFERENCES loops (id) ON DELETE SET NULL,
    depth               INTEGER NOT NULL DEFAULT 0 CHECK (depth BETWEEN 0 AND 2),
    driver              TEXT,
    model               TEXT,
    effort              TEXT,
    auto_start_children INTEGER NOT NULL DEFAULT 1 CHECK (auto_start_children IN (0, 1)),
    failure_reason      TEXT,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    started_at          INTEGER,
    finished_at         INTEGER
) STRICT;

CREATE INDEX loops_by_plan ON loops (plan_id, created_at);
CREATE INDEX loops_by_parent ON loops (parent_loop_id) WHERE parent_loop_id IS NOT NULL;
CREATE INDEX loops_active ON loops (state, origin, created_at)
    WHERE state IN ('WAITING', 'RUNNING');
CREATE UNIQUE INDEX loops_one_active_per_plan ON loops (plan_id)
    WHERE state IN ('WAITING', 'RUNNING');

ALTER TABLE plan_runs ADD COLUMN loop_id TEXT REFERENCES loops (id) ON DELETE SET NULL;
CREATE INDEX plan_runs_by_loop ON plan_runs (loop_id) WHERE loop_id IS NOT NULL;

CREATE TABLE chains (
    id                TEXT    PRIMARY KEY NOT NULL,
    name              TEXT    NOT NULL,
    state             TEXT    NOT NULL DEFAULT 'IDLE' CHECK (state IN (
                          'IDLE', 'RUNNING', 'PAUSING', 'PAUSED', 'STOPPED')),
    stack             INTEGER NOT NULL DEFAULT 1 CHECK (stack IN (0, 1)),
    on_failure        TEXT    NOT NULL DEFAULT 'STOP' CHECK (on_failure IN ('STOP', 'SKIP')),
    driver            TEXT,
    model             TEXT,
    effort            TEXT,
    origin            TEXT    NOT NULL DEFAULT 'USER' CHECK (origin IN ('USER', 'AGENT')),
    parent_loop_id    TEXT    REFERENCES loops (id) ON DELETE SET NULL,
    stop_requested_at INTEGER,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
) STRICT;

CREATE INDEX chains_by_parent ON chains (parent_loop_id) WHERE parent_loop_id IS NOT NULL;

CREATE TABLE chain_entries (
    chain_id       TEXT    NOT NULL REFERENCES chains (id) ON DELETE CASCADE,
    plan_id        TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    position       INTEGER NOT NULL,
    state          TEXT    NOT NULL DEFAULT 'QUEUED' CHECK (state IN (
                       'QUEUED', 'RUNNING', 'DONE', 'FAILED', 'SKIPPED')),
    loop_id        TEXT    REFERENCES loops (id) ON DELETE SET NULL,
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
    finished_at    INTEGER,
    PRIMARY KEY (chain_id, plan_id)
) STRICT;

CREATE INDEX chain_entries_by_position ON chain_entries (chain_id, position);
CREATE INDEX chain_entries_by_plan ON chain_entries (plan_id, state);
CREATE INDEX chain_entries_by_loop ON chain_entries (loop_id) WHERE loop_id IS NOT NULL;
CREATE UNIQUE INDEX chain_entries_one_running ON chain_entries (chain_id)
    WHERE state = 'RUNNING';

-- A random (version 4) UUID, written out each time it is needed:
-- lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' || substr(hex(randomblob(2)), 2)
--   || '-' || substr('89ab', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2) || '-'
--   || hex(randomblob(6)))

-- One loop per plan with runs, shaped by its latest run.
INSERT INTO loops (id, plan_id, state, failure_reason, created_at, updated_at, started_at,
                   finished_at)
SELECT lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4'
             || substr(hex(randomblob(2)), 2) || '-'
             || substr('89ab', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2)
             || '-' || hex(randomblob(6))),
       r.plan_id,
       CASE r.status
           WHEN 'QUEUED' THEN 'WAITING'
           WHEN 'IN_PROGRESS' THEN 'RUNNING'
           WHEN 'COMPLETED' THEN 'DONE'
           WHEN 'CANCELLED' THEN 'STOPPED'
           ELSE 'FAILED'
       END,
       CASE WHEN r.status IN ('FAILED', 'STALE', 'CANCELLED') THEN r.settled_reason END,
       (SELECT min(f.created_at) FROM plan_runs f WHERE f.plan_id = r.plan_id),
       r.updated_at,
       r.created_at,
       r.settled_at
  FROM plan_runs r
 WHERE NOT EXISTS (
           SELECT 1 FROM plan_runs n
            WHERE n.plan_id = r.plan_id
              AND (n.created_at > r.created_at OR (n.created_at = r.created_at AND n.id > r.id)));

UPDATE plan_runs SET loop_id = (SELECT l.id FROM loops l WHERE l.plan_id = plan_runs.plan_id);

-- The queue becomes the chain "Queue".
INSERT INTO chains (id, name, state, stack, on_failure, driver, model, effort, stop_requested_at,
                    created_at, updated_at)
SELECT lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4'
             || substr(hex(randomblob(2)), 2) || '-'
             || substr('89ab', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2)
             || '-' || hex(randomblob(6))),
       'Queue', state, stack, on_failure, driver, model, effort, stop_requested_at,
       updated_at, updated_at
  FROM loop_queue;

INSERT INTO chain_entries (chain_id, plan_id, position, state, loop_id, run_id, branch,
                           base_branch, base_plan_id, pr_number, pr_url, failure_reason,
                           interrupted_at, created_at, updated_at, started_at, finished_at)
SELECT (SELECT c.id FROM chains c WHERE c.name = 'Queue'),
       e.plan_id, e.position, e.state,
       (SELECT r.loop_id FROM plan_runs r WHERE r.id = e.run_id),
       e.run_id, e.branch, e.base_branch, e.base_plan_id, e.pr_number, e.pr_url,
       e.failure_reason, e.interrupted_at, e.created_at, e.updated_at, e.started_at, e.finished_at
  FROM loop_queue_entries e;

DROP TABLE loop_queue_entries;
DROP TABLE loop_queue;
