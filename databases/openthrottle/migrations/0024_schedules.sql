-- Scheduled runs: a prompt an agent runs on a clock, with nobody watching. Each fire is a chat
-- turn, so the one chat runner runs it and chat's streaming, stop, resume and history apply. The
-- daemon decides when to fire (`next_fire_at`); clients never compute fires.

CREATE TABLE schedules (
    id                TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name              TEXT    NOT NULL,
    prompt            TEXT    NOT NULL,
    -- The chat settings every run uses.
    driver            TEXT    NOT NULL,
    model             TEXT,
    effort            TEXT,
    access            TEXT    NOT NULL DEFAULT 'supervised' CHECK (access IN (
                          'supervised', 'autoAcceptEdits', 'fullAccess')),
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
    -- JSON tagged by `kind`: atTime | once | interval.
    spec              TEXT    NOT NULL CHECK (json_valid(spec)),
    -- An IANA zone name; the spec's wall-clock times are read in it.
    timezone          TEXT    NOT NULL,
    -- Intervals fire at anchor + k * every; the anchor moves when the schedule is created,
    -- enabled or edited.
    anchor_at         INTEGER NOT NULL,
    misfire           TEXT    NOT NULL DEFAULT 'runOnce' CHECK (misfire IN ('runOnce', 'skip')),
    timeout_minutes   INTEGER NOT NULL DEFAULT 15 CHECK (timeout_minutes BETWEEN 1 AND 240),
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
    CHECK ((new_worktree = 1) = (checkout_id IS NULL))
) STRICT;

-- The scheduler's due scan and its earliest-wake query.
CREATE INDEX schedules_due ON schedules (next_fire_at)
    WHERE enabled = 1 AND deleted_at IS NULL AND next_fire_at IS NOT NULL;
CREATE INDEX schedules_by_created ON schedules (created_at DESC, id DESC) WHERE deleted_at IS NULL;

CREATE TABLE schedule_runs (
    id                    TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    schedule_id           TEXT    NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    trigger               TEXT    NOT NULL CHECK (trigger IN ('schedule', 'catchUp', 'runNow')),
    -- The turn's statuses, plus USAGE_LIMITED (the turn ended on a usage limit) and SKIPPED (the
    -- scheduler chose not to run it).
    status                TEXT    NOT NULL CHECK (status IN (
                              'QUEUED', 'RUNNING', 'COMPLETED', 'FAILED', 'CANCELLED',
                              'INTERRUPTED', 'USAGE_LIMITED', 'SKIPPED')),
    chat_id               TEXT    REFERENCES chats (id) ON DELETE SET NULL,
    turn_id               TEXT    REFERENCES chat_turns (id) ON DELETE SET NULL,
    -- The checkout the run worked in and its path, snapshotted when it fired: the checkout may be
    -- moved or deregistered later, and a new worktree is only known once the turn starts.
    checkout_id           TEXT,
    checkout_path         TEXT,
    -- The fire time this run is for (Unix millis), which can precede `created_at` after a misfire.
    scheduled_for         INTEGER NOT NULL,
    -- How it ended, in a line.
    outcome               TEXT,
    usage_limit_window    TEXT,
    -- Unix seconds, as the agent reports it.
    usage_limit_resets_at INTEGER,
    created_at            INTEGER NOT NULL,
    started_at            INTEGER,
    finished_at           INTEGER
) STRICT;

-- A schedule's history, newest first (keyset).
CREATE INDEX schedule_runs_by_schedule ON schedule_runs (schedule_id, created_at DESC, id DESC);
-- Overlap checks and the turn-settles-run lookup.
CREATE INDEX schedule_runs_open ON schedule_runs (schedule_id) WHERE status IN ('QUEUED', 'RUNNING');
CREATE INDEX schedule_runs_by_turn ON schedule_runs (turn_id) WHERE turn_id IS NOT NULL;

-- The schedule that made a chat (it shows a "Scheduled" marker in the sidebar).
ALTER TABLE chats ADD COLUMN schedule_id TEXT REFERENCES schedules (id) ON DELETE SET NULL;

-- A scheduled turn in a new worktree: the request `{repositoryId, base, branch}` the chat runner
-- fulfils when the turn starts, before the agent runs. Null for every other turn.
ALTER TABLE chat_turns ADD COLUMN worktree TEXT CHECK (worktree IS NULL OR json_valid(worktree));
