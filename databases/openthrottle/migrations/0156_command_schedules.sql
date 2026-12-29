-- no-transaction
-- Command schedules (plan 735b50a9): a schedule's action is a prompt or one shell line, its runs
-- may wait on a question, and a run saves its finished steps and its questions.
--
-- SQLite cannot widen a CHECK, so two tables are rebuilt with every column they had: `schedules`
-- (a command may run for 24 hours) and `schedule_runs` (status WAITING). Both are referenced by
-- other tables with ON DELETE CASCADE or SET NULL, and dropping a table deletes its rows first, so
-- with foreign keys on the swap would empty the run history and unlink every webhook delivery.
-- `PRAGMA foreign_keys` is a no-op inside a transaction, so this file opts out of sqlx's (the first
-- line is the directive and must stay first) and brackets its own. The new table is renamed into
-- place, never the old one out of it: renaming the old one would rewrite the references to it.

PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

CREATE TABLE schedules_new (
    id                TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name              TEXT    NOT NULL,
    -- What a fire does: send `prompt` to an agent, or run `command`, one line in the login shell.
    action            TEXT    NOT NULL DEFAULT 'prompt' CHECK (action IN ('prompt', 'command')),
    command           TEXT,
    -- Empty for a command, as is the driver.
    prompt            TEXT    NOT NULL,
    -- The chat settings every run uses.
    driver            TEXT    NOT NULL,
    model             TEXT,
    effort            TEXT,
    access            TEXT    NOT NULL DEFAULT 'supervised' CHECK (access IN (
                          'supervised', 'autoAcceptEdits', 'auto', 'fullAccess')),
    -- The most access an agent started by a command's script may have.
    agent_access      TEXT    NOT NULL DEFAULT 'supervised' CHECK (agent_access IN (
                          'supervised', 'autoAcceptEdits', 'auto', 'fullAccess')),
    -- 'newChat': a chat per run. 'chat': one chat of the schedule's own, made on its first fire.
    destination       TEXT    NOT NULL CHECK (destination IN ('newChat', 'chat')),
    -- The schedule's own chat for 'chat'; if the user deletes that chat the next fire makes another.
    chat_id           TEXT    REFERENCES chats (id) ON DELETE SET NULL,
    -- The workspace: an existing checkout of the repository, or a new worktree per run.
    repository_id     TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    -- Not a foreign key, as a chat's targets are not: a checkout deregistered later is found when
    -- the schedule fires, and the run says so, rather than the schedule silently changing shape.
    checkout_id       TEXT,
    new_worktree      INTEGER NOT NULL DEFAULT 0 CHECK (new_worktree IN (0, 1)),
    -- The worktree's base branch; none means `origin/<default branch>`.
    base_branch       TEXT,
    -- JSON tagged by `kind`: atTime | once | interval | cron | webhook.
    spec              TEXT    NOT NULL CHECK (json_valid(spec)),
    -- An IANA zone name; the spec's wall-clock times are read in it.
    timezone          TEXT    NOT NULL,
    -- Intervals fire at anchor + k * every; the anchor moves when the schedule is created,
    -- enabled or edited.
    anchor_at         INTEGER NOT NULL,
    misfire           TEXT    NOT NULL DEFAULT 'runOnce' CHECK (misfire IN ('runOnce', 'skip')),
    -- What a fire does while a run is still open; the limit is how many may run at once.
    overlap           TEXT    NOT NULL DEFAULT 'skip' CHECK (overlap IN ('skip', 'queue', 'parallel')),
    overlap_limit     INTEGER CHECK (overlap_limit IS NULL OR overlap_limit >= 1),
    -- What becomes of a command cut off by a restart.
    if_interrupted    TEXT    NOT NULL DEFAULT 'fail' CHECK (if_interrupted IN ('fail', 'resume')),
    timeout_minutes   INTEGER NOT NULL DEFAULT 15,
    enabled           INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    -- The next fire, Unix millis; none while disabled or once a `once` schedule has fired.
    next_fire_at      INTEGER,
    last_fired_at     INTEGER,
    -- The cron expression of a v1 job the importer could not translate (shown on the detail screen).
    imported_cron     TEXT,
    -- Soft delete.
    deleted_at        INTEGER,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    created_via       TEXT    NOT NULL DEFAULT 'app' CHECK (created_via IN ('app', 'mcp')),
    approval_state    TEXT    NOT NULL DEFAULT 'approved'
                          CHECK (approval_state IN ('approved', 'pending')),
    idempotency_key   TEXT,
    notify_on_success INTEGER NOT NULL DEFAULT 0 CHECK (notify_on_success IN (0, 1)),
    allowed_commands  TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(allowed_commands)),
    keep_worktrees    INTEGER NOT NULL DEFAULT 5 CHECK (keep_worktrees BETWEEN 1 AND 50),
    keep_days         INTEGER CHECK (keep_days IS NULL OR keep_days BETWEEN 1 AND 3650),
    additional_repositories TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(additional_repositories)),
    when_busy         TEXT    NOT NULL DEFAULT 'queue' CHECK (when_busy IN ('queue', 'steer')),
    compact_between_runs INTEGER NOT NULL DEFAULT 1,
    CHECK ((new_worktree = 1) = (checkout_id IS NULL)),
    CHECK ((action = 'command') = (command IS NOT NULL)),
    CHECK ((overlap = 'parallel') = (overlap_limit IS NOT NULL)),
    CHECK (timeout_minutes BETWEEN 1 AND CASE action WHEN 'command' THEN 1440 ELSE 240 END)
) STRICT;

INSERT INTO schedules_new (id, name, prompt, driver, model, effort, access, destination, chat_id,
                           repository_id, checkout_id, new_worktree, base_branch, spec, timezone,
                           anchor_at, misfire, timeout_minutes, enabled, next_fire_at,
                           last_fired_at, imported_cron, deleted_at, created_at, updated_at,
                           created_via, approval_state, idempotency_key, notify_on_success,
                           allowed_commands, keep_worktrees, keep_days, additional_repositories,
                           when_busy, compact_between_runs)
SELECT id, name, prompt, driver, model, effort, access, destination, chat_id, repository_id,
       checkout_id, new_worktree, base_branch, spec, timezone, anchor_at, misfire, timeout_minutes,
       enabled, next_fire_at, last_fired_at, imported_cron, deleted_at, created_at, updated_at,
       created_via, approval_state, idempotency_key, notify_on_success, allowed_commands,
       keep_worktrees, keep_days, additional_repositories, when_busy, compact_between_runs
FROM schedules;

DROP TABLE schedules;
ALTER TABLE schedules_new RENAME TO schedules;

CREATE INDEX schedules_due ON schedules (next_fire_at)
    WHERE enabled = 1 AND deleted_at IS NULL AND next_fire_at IS NOT NULL;
CREATE INDEX schedules_by_created ON schedules (created_at DESC, id DESC) WHERE deleted_at IS NULL;
CREATE UNIQUE INDEX schedules_idempotency_key ON schedules (idempotency_key)
    WHERE idempotency_key IS NOT NULL AND deleted_at IS NULL;
CREATE INDEX schedules_by_creator ON schedules (created_via) WHERE deleted_at IS NULL;

CREATE TABLE schedule_runs_new (
    id                    TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    schedule_id           TEXT    NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    trigger               TEXT    NOT NULL CHECK (trigger IN (
                              'schedule', 'catchUp', 'runNow', 'resume', 'webhook')),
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
    resume_of_run_id      TEXT    REFERENCES schedule_runs (id) ON DELETE SET NULL,
    held_reason           TEXT,
    permission_denials    INTEGER NOT NULL DEFAULT 0,
    quiet                 INTEGER NOT NULL DEFAULT 0,
    queued_reason         TEXT,
    compact_checked       INTEGER NOT NULL DEFAULT 0,
    -- A command run: the line it runs, as it was when it fired. Null for a prompt run, which leaves
    -- every column below at its default.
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
    CHECK (command IS NOT NULL OR (status <> 'WAITING' AND pid IS NULL)),
    CHECK ((pid IS NULL) = (process_started_at IS NULL)),
    CHECK ((status = 'WAITING') = (waiting_since IS NOT NULL))
) STRICT;

INSERT INTO schedule_runs_new (id, schedule_id, trigger, status, chat_id, turn_id, checkout_id,
                               checkout_path, scheduled_for, outcome, usage_limit_window,
                               usage_limit_resets_at, created_at, started_at, finished_at,
                               resume_of_run_id, held_reason, permission_denials, quiet,
                               queued_reason, compact_checked)
SELECT id, schedule_id, trigger, status, chat_id, turn_id, checkout_id, checkout_path,
       scheduled_for, outcome, usage_limit_window, usage_limit_resets_at, created_at, started_at,
       finished_at, resume_of_run_id, held_reason, permission_denials, quiet, queued_reason,
       compact_checked
FROM schedule_runs;

DROP TABLE schedule_runs;
ALTER TABLE schedule_runs_new RENAME TO schedule_runs;

CREATE INDEX schedule_runs_by_schedule ON schedule_runs (schedule_id, created_at DESC, id DESC);
CREATE INDEX schedule_runs_open ON schedule_runs (schedule_id)
    WHERE status IN ('QUEUED', 'RUNNING', 'WAITING');
CREATE INDEX schedule_runs_by_turn ON schedule_runs (turn_id) WHERE turn_id IS NOT NULL;
CREATE INDEX schedule_runs_by_resume_of ON schedule_runs (resume_of_run_id)
    WHERE resume_of_run_id IS NOT NULL;

-- The finished steps of a command run (`ot step`): a resumed run gets the output back instead of
-- running the command again, and a name that comes back with another command stops the run.
CREATE TABLE schedule_run_steps (
    run_id           TEXT    NOT NULL REFERENCES schedule_runs (id) ON DELETE CASCADE,
    name             TEXT    NOT NULL CHECK (length(name) > 0),
    command          TEXT    NOT NULL,
    -- What it printed, its first 1 MiB; bytes, since a command may print anything.
    output           BLOB    NOT NULL CHECK (length(output) <= 1048576),
    output_truncated INTEGER NOT NULL DEFAULT 0 CHECK (output_truncated IN (0, 1)),
    finished_at      INTEGER NOT NULL,
    PRIMARY KEY (run_id, name)
) STRICT;

-- The questions a command run asked (`ot ask`).
CREATE TABLE schedule_run_questions (
    run_id      TEXT    NOT NULL REFERENCES schedule_runs (id) ON DELETE CASCADE,
    name        TEXT    NOT NULL CHECK (length(name) > 0),
    title       TEXT    NOT NULL,
    -- A JSON array of at least one string.
    choices     TEXT    NOT NULL CHECK (json_valid(choices) AND json_array_length(choices) > 0),
    asked_at    INTEGER NOT NULL,
    -- When it stops waiting; none waits for as long as it takes.
    deadline    INTEGER,
    -- One of the choices, with an optional note.
    answer      TEXT,
    note        TEXT,
    answered_at INTEGER,
    answered_by TEXT    CHECK (answered_by IN ('app', 'phone', 'cli')),
    PRIMARY KEY (run_id, name),
    CHECK ((answer IS NULL) = (answered_at IS NULL) AND (answer IS NULL) = (answered_by IS NULL)
           AND (note IS NULL OR answer IS NOT NULL))
) STRICT;

CREATE INDEX schedule_run_questions_open ON schedule_run_questions (run_id) WHERE answer IS NULL;

-- The command run whose script started this chat.
ALTER TABLE chats ADD COLUMN command_run_id TEXT REFERENCES schedule_runs (id) ON DELETE SET NULL;
CREATE INDEX chats_by_command_run ON chats (command_run_id) WHERE command_run_id IS NOT NULL;

COMMIT;

PRAGMA foreign_keys = ON;
