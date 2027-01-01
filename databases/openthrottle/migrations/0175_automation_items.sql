-- no-transaction
-- Automations that start on new issues and pull requests, and what a run is about (plan a499dbeb).
--
-- `automation_runs` is rebuilt with every column it had, because SQLite cannot widen the CHECK on
-- `trigger`. Steps, questions, webhook deliveries and chats point at it with ON DELETE CASCADE or SET
-- NULL, so it is done as in 0156, which says why: outside sqlx's transaction (the first line is the
-- directive and must stay first), foreign keys off, and the new table renamed into place.

PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

CREATE TABLE automation_runs_new (
    id                    TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    automation_id         TEXT    NOT NULL REFERENCES automations (id) ON DELETE CASCADE,
    trigger               TEXT    NOT NULL CHECK (trigger IN (
                              'schedule', 'catchUp', 'runNow', 'resume', 'webhook', 'issue',
                              'pullRequest')),
    -- WAITING: a command waiting on a question. It is open, and its timeout is paused.
    status                TEXT    NOT NULL CHECK (status IN (
                              'QUEUED', 'RUNNING', 'WAITING', 'COMPLETED', 'FAILED', 'CANCELLED',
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
    resume_of_run_id      TEXT    REFERENCES automation_runs (id) ON DELETE SET NULL,
    held_reason           TEXT,
    permission_denials    INTEGER NOT NULL DEFAULT 0,
    quiet                 INTEGER NOT NULL DEFAULT 0,
    queued_reason         TEXT,
    compact_checked       INTEGER NOT NULL DEFAULT 0,
    -- A command run: the line it runs, as it was when it fired. Null for a prompt run, which leaves
    -- pid to log_path, changed_step and cleaned_at at their defaults.
    command               TEXT,
    -- Its process group's leader. The start time tells it from a later process with the same pid.
    pid                   INTEGER,
    process_started_at    INTEGER,
    exit_code             INTEGER,
    -- How many times it was resumed after an interruption.
    resume_count          INTEGER NOT NULL DEFAULT 0 CHECK (resume_count >= 0),
    -- Time spent waiting on answered questions, which its timeout leaves out; and since when it
    -- waits on the one open now.
    paused_ms             INTEGER NOT NULL DEFAULT 0 CHECK (paused_ms >= 0),
    waiting_since         INTEGER,
    log_path              TEXT,
    -- 1 while a QUEUED run waits for its automation's earlier runs or its checkout (0157).
    waits_turn            INTEGER NOT NULL DEFAULT 0 CHECK (waits_turn IN (0, 1)),
    -- The prompt a waiting run sends, rendered when what started it arrived. Null for a run by the
    -- clock, which sends the automation's own, and for a command.
    waiting_prompt        TEXT,
    -- The finished step whose name came back with another command, which stopped the run (0158).
    changed_step          TEXT,
    -- When its log, steps and questions were deleted (0160).
    cleaned_at            INTEGER,
    -- What the run is about, as JSON tagged by `kind`: issue | pullRequest | thread | url. The ref is
    -- what every run about the same thing shares (`RunSubject::reference`).
    subject               TEXT    CHECK (subject IS NULL OR json_valid(subject)),
    subject_ref           TEXT,
    CHECK (command IS NOT NULL OR (status <> 'WAITING' AND pid IS NULL)),
    CHECK ((pid IS NULL) = (process_started_at IS NULL)),
    CHECK ((status = 'WAITING') = (waiting_since IS NOT NULL)),
    CHECK ((subject IS NULL) = (subject_ref IS NULL))
) STRICT;

INSERT INTO automation_runs_new (id, automation_id, trigger, status, chat_id, turn_id, checkout_id,
                                 checkout_path, scheduled_for, outcome, usage_limit_window,
                                 usage_limit_resets_at, created_at, started_at, finished_at,
                                 resume_of_run_id, held_reason, permission_denials, quiet,
                                 queued_reason, compact_checked, command, pid, process_started_at,
                                 exit_code, resume_count, paused_ms, waiting_since, log_path,
                                 waits_turn, waiting_prompt, changed_step, cleaned_at)
SELECT id, automation_id, trigger, status, chat_id, turn_id, checkout_id, checkout_path,
       scheduled_for, outcome, usage_limit_window, usage_limit_resets_at, created_at, started_at,
       finished_at, resume_of_run_id, held_reason, permission_denials, quiet, queued_reason,
       compact_checked, command, pid, process_started_at, exit_code, resume_count, paused_ms,
       waiting_since, log_path, waits_turn, waiting_prompt, changed_step, cleaned_at
FROM automation_runs;

DROP TABLE automation_runs;
ALTER TABLE automation_runs_new RENAME TO automation_runs;

CREATE INDEX automation_runs_by_automation ON automation_runs (automation_id, created_at DESC, id DESC);
CREATE INDEX automation_runs_open ON automation_runs (automation_id)
    WHERE status IN ('QUEUED', 'RUNNING', 'WAITING');
CREATE INDEX automation_runs_by_turn ON automation_runs (turn_id) WHERE turn_id IS NOT NULL;
CREATE INDEX automation_runs_by_resume_of ON automation_runs (resume_of_run_id)
    WHERE resume_of_run_id IS NOT NULL;
CREATE INDEX automation_runs_waiting ON automation_runs (created_at, id) WHERE waits_turn = 1;
CREATE INDEX automation_runs_to_clean ON automation_runs (finished_at)
    WHERE command IS NOT NULL AND cleaned_at IS NULL;
CREATE INDEX automation_runs_by_end ON automation_runs (automation_id, finished_at);
CREATE INDEX automation_runs_by_subject ON automation_runs (subject_ref, created_at DESC, id DESC)
    WHERE subject_ref IS NOT NULL;

-- A run's tags, in the order they were added (by rowid).
CREATE TABLE automation_run_tags (
    run_id TEXT NOT NULL REFERENCES automation_runs (id) ON DELETE CASCADE,
    tag    TEXT NOT NULL CHECK (length(tag) > 0),
    PRIMARY KEY (run_id, tag)
) STRICT;

CREATE INDEX automation_run_tags_by_tag ON automation_run_tags (tag, run_id);

-- A JSON array: the tags every run of the automation gets.
ALTER TABLE automations ADD COLUMN tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags));
-- For an automation that issues or pull requests start. Since when it watches its repository: what was
-- opened before then never counts. Null until it first does.
ALTER TABLE automations ADD COLUMN watching_since INTEGER;
-- When the repository was last asked, and why that failed; no error means it did not.
ALTER TABLE automations ADD COLUMN watch_checked_at INTEGER;
ALTER TABLE automations ADD COLUMN watch_error TEXT;

-- The issues and pull requests each automation has seen since it began watching. An item starts one
-- run per automation at most, so its row stays once it has; the waiting rows are the queue.
CREATE TABLE automation_items (
    automation_id TEXT    NOT NULL REFERENCES automations (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (kind IN ('issue', 'pullRequest')),
    -- What the service calls it: '42' on a forge, 'ENG-42' on Linear or Jira.
    item_key      TEXT    NOT NULL CHECK (length(item_key) > 0),
    opened_at     INTEGER NOT NULL,
    first_seen_at INTEGER NOT NULL,
    -- unmatched: not by a listed author, without a listed label, or a draft; judged again when it
    -- changes. waiting: matched, and its run is not made yet. started: `run_id` is its run.
    -- skipped: its turn came while a run was open, and the automation skips then. ignored: it never
    -- starts one (closed first, or opened by the automation itself).
    state         TEXT    NOT NULL CHECK (state IN (
                      'unmatched', 'waiting', 'started', 'skipped', 'ignored')),
    run_id        TEXT    REFERENCES automation_runs (id) ON DELETE SET NULL,
    PRIMARY KEY (automation_id, kind, item_key),
    CHECK (run_id IS NULL OR state IN ('started', 'skipped'))
) STRICT;

CREATE INDEX automation_items_waiting ON automation_items (automation_id, opened_at, item_key)
    WHERE state = 'waiting';
CREATE INDEX automation_items_by_run ON automation_items (run_id) WHERE run_id IS NOT NULL;

COMMIT;

PRAGMA foreign_keys = ON;
