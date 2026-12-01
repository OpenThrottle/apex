-- Chat (ADR-24): conversations with an agent outside a plan run. The daemon owns them; every client
-- is a view. `chats.updated_at` moves only when a turn starts or ends, so pinning, renaming and
-- deleting never reorder the sidebar. A turn is a job (`jobs.kind = 'chat_turn'`); a queued
-- follow-up is a QUEUED turn without a job.

CREATE TABLE chats (
    id                TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    title             TEXT    NOT NULL,
    -- Once set, the title is no longer derived from the first prompt.
    title_set_by_user INTEGER NOT NULL DEFAULT 0 CHECK (title_set_by_user IN (0, 1)),
    pinned            INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    driver            TEXT    NOT NULL,
    model             TEXT,
    effort            TEXT,
    access            TEXT    NOT NULL DEFAULT 'supervised' CHECK (access IN (
                          'supervised', 'autoAcceptEdits', 'fullAccess')),
    -- A JSON array of checkout ids, ordered; the first is the working directory.
    targets           TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(targets)),
    -- The driver's session id, taken from the latest SessionStarted.
    resume_session_id TEXT,
    -- Soft delete: set to hide the chat, cleared to restore it.
    deleted_at        INTEGER,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
) STRICT;

-- The sidebar's keyset page: pinned first, then most recently active.
CREATE INDEX chats_page ON chats (pinned DESC, updated_at DESC, id DESC) WHERE deleted_at IS NULL;

CREATE TABLE chat_turns (
    id          TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    chat_id     TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    seq         INTEGER NOT NULL CHECK (seq > 0),
    prompt      TEXT    NOT NULL,
    -- The settings this turn ran (or will run) with.
    model       TEXT,
    effort      TEXT,
    access      TEXT    NOT NULL CHECK (access IN ('supervised', 'autoAcceptEdits', 'fullAccess')),
    targets     TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(targets)),
    status      TEXT    NOT NULL DEFAULT 'QUEUED' CHECK (status IN (
                    'QUEUED', 'RUNNING', 'COMPLETED', 'FAILED', 'CANCELLED', 'INTERRUPTED')),
    -- The job that runs it; none while it waits in the queue. Pruning old jobs keeps the turn.
    job_id      TEXT    REFERENCES jobs (id) ON DELETE SET NULL,
    -- How it ended, in a line (a failure's cause).
    outcome     TEXT,
    cost_usd    REAL,
    created_at  INTEGER NOT NULL,
    started_at  INTEGER,
    finished_at INTEGER,
    UNIQUE (chat_id, seq)
) STRICT;

-- The next queued turn of a chat, by seq.
CREATE INDEX chat_turns_queued ON chat_turns (chat_id, seq) WHERE status = 'QUEUED';

-- The chat's durable history and its subscription cursor. Text deltas are never stored. No foreign
-- keys, as `events`: ids are never reused, and old rows may be pruned.
CREATE TABLE chat_events (
    id      INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    chat_id TEXT    NOT NULL,
    turn_id TEXT,
    kind    TEXT    NOT NULL,
    payload TEXT    NOT NULL CHECK (json_valid(payload)),
    at      INTEGER NOT NULL
) STRICT;

CREATE INDEX chat_events_by_chat ON chat_events (chat_id, id);
