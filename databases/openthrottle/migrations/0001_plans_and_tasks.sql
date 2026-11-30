-- Plans and tasks, following v1's shape (databases/openthrottle/migrations in the v1 repo) minus
-- the out-of-scope columns (projects, hooks, run config). Ids are TEXT UUIDs (ADR-17); times are
-- INTEGER Unix milliseconds. STRICT tables, so a wrong type is an error rather than a coercion.

CREATE TABLE plans (
    id           TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    title        TEXT    NOT NULL,
    description  TEXT,
    status       TEXT    NOT NULL DEFAULT 'PENDING' CHECK (status IN (
                     'BACKLOG', 'BLOCKED', 'CANCELED', 'COMPLETED', 'IN_PROGRESS',
                     'PENDING', 'PROMOTED', 'QUEUED', 'SKIPPED')),
    author       TEXT    NOT NULL,
    category     TEXT    NOT NULL,
    summary      TEXT,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    completed_at INTEGER
) STRICT;

CREATE INDEX plans_by_created ON plans (created_at DESC);
CREATE INDEX plans_by_status ON plans (status);

CREATE TABLE tasks (
    id           TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    plan_id      TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    title        TEXT    NOT NULL,
    description  TEXT,
    category     TEXT,
    status       TEXT    NOT NULL DEFAULT 'PENDING' CHECK (status IN (
                     'BACKLOG', 'BLOCKED', 'CANCELED', 'COMPLETED', 'IN_PROGRESS',
                     'PENDING', 'PROMOTED', 'QUEUED', 'SKIPPED')),
    summary      TEXT,
    sort_order   INTEGER NOT NULL,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    completed_at INTEGER
) STRICT;

-- The run order: a plan's tasks by sort_order, then creation.
CREATE INDEX tasks_by_plan_order ON tasks (plan_id, sort_order, created_at);
