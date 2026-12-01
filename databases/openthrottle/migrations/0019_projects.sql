-- no-transaction
-- Projects group repositories and plans belong to one (ADR-25). Besides the three new tables this
-- adds repositories.archived_at, plans.project_id, and makes plans.repository_id a real foreign
-- key, which SQLite can only do by rebuilding `plans`.
--
-- Why this file opts out of sqlx's transaction (the `-- no-transaction` first line is the
-- directive and must stay first): the rebuild drops `plans`, and with foreign keys ON, DROP TABLE
-- runs an implicit DELETE FROM that would cascade into tasks, plan_runs, work_sessions,
-- plan_output, plan_messages, work_artifact_subjects and plan_tags, deleting all of them.
-- `PRAGMA foreign_keys = OFF` is a no-op inside a transaction, so it has to be set before one
-- begins. This file therefore brackets its own transaction, as SQLite's table-rebuild procedure
-- (https://www.sqlite.org/lang_altertable.html#otheralter) prescribes. sqlx runs a migration on
-- one connection, so the pragma holds for the whole script and is turned back on at the end.

PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

-- Repositories: archived rather than deleted once they have history.
ALTER TABLE repositories ADD COLUMN archived_at INTEGER;

CREATE TABLE projects (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name          TEXT    NOT NULL CHECK (length(trim(name)) > 0),
    description   TEXT,
    -- 1-3 of A-Z/0-9, or NULL to derive it from the name.
    abbreviation  TEXT    CHECK (abbreviation IS NULL OR (
                      length(abbreviation) BETWEEN 1 AND 3
                      AND abbreviation NOT GLOB '*[^A-Z0-9]*')),
    -- '#RRGGBB', always stored.
    color         TEXT    NOT NULL CHECK (
                      length(color) = 7 AND substr(color, 1, 1) = '#'
                      AND substr(color, 2) NOT GLOB '*[^0-9A-Fa-f]*'),
    -- Bumped when the avatar changes, so clients cache by (id, version).
    avatar_version INTEGER NOT NULL DEFAULT 0 CHECK (avatar_version >= 0),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX projects_by_name ON projects (name COLLATE NOCASE, id);

-- Many-to-many: a project groups repositories, a repository can be in several projects.
CREATE TABLE project_repositories (
    project_id    TEXT    NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (project_id, repository_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX project_repositories_by_repository ON project_repositories (repository_id);

-- The avatar image, in its own table so lists never read the bytes (ADR-25). The daemon validates
-- the type and size; clients downscale first.
CREATE TABLE project_avatars (
    project_id TEXT    PRIMARY KEY NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    mime       TEXT    NOT NULL CHECK (mime IN ('image/png', 'image/jpeg', 'image/webp')),
    bytes      BLOB    NOT NULL CHECK (length(bytes) BETWEEN 1 AND 524288),
    updated_at INTEGER NOT NULL
) STRICT;

-- Rebuild `plans`. First clear repository ids that match no repository, or the new foreign key
-- would reject the copy.
UPDATE plans SET repository_id = NULL
WHERE repository_id IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM repositories WHERE repositories.id = plans.repository_id);

-- Every column, CHECK and default of 0001 and 0004, in the same order, plus project_id.
CREATE TABLE plans_new (
    id                  TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    title               TEXT    NOT NULL,
    description         TEXT,
    status              TEXT    NOT NULL DEFAULT 'PENDING' CHECK (status IN (
                            'BACKLOG', 'BLOCKED', 'CANCELED', 'COMPLETED', 'IN_PROGRESS',
                            'PENDING', 'PROMOTED', 'QUEUED', 'SKIPPED')),
    author              TEXT    NOT NULL,
    category            TEXT    NOT NULL,
    summary             TEXT,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    completed_at        INTEGER,
    assignee            TEXT,
    run_config_json     TEXT    CHECK (run_config_json IS NULL OR json_valid(run_config_json)),
    job_run_hooks_json  TEXT    CHECK (job_run_hooks_json IS NULL OR json_valid(job_run_hooks_json)),
    -- The repository the OT Loop runs in. A deleted repository clears it (ADR-25).
    repository_id       TEXT    REFERENCES repositories (id) ON DELETE SET NULL,
    -- At most one project; a deleted project keeps its plans.
    project_id          TEXT    REFERENCES projects (id) ON DELETE SET NULL
) STRICT;

INSERT INTO plans_new (id, title, description, status, author, category, summary, created_at,
                       updated_at, completed_at, assignee, run_config_json, job_run_hooks_json,
                       repository_id)
SELECT id, title, description, status, author, category, summary, created_at,
       updated_at, completed_at, assignee, run_config_json, job_run_hooks_json,
       repository_id
FROM plans;

-- Dropping `plans` drops its indexes and its search triggers (0011); they are recreated below.
-- Tables that reference plans keep their REFERENCES clause, which names the table, not its
-- rowid, so it resolves to the renamed table again.
DROP TABLE plans;
ALTER TABLE plans_new RENAME TO plans;

-- Indexes: 0001 (superseded by 0016), 0013 and 0016, plus the two new foreign-key lookups.
CREATE INDEX plans_by_updated ON plans (updated_at DESC);
CREATE INDEX plans_by_created_id ON plans (created_at DESC, id DESC);
CREATE INDEX plans_by_status_created_id ON plans (status, created_at DESC, id DESC);
CREATE INDEX plans_by_repository ON plans (repository_id) WHERE repository_id IS NOT NULL;
CREATE INDEX plans_by_project ON plans (project_id) WHERE project_id IS NOT NULL;

-- Triggers on plans, verbatim from 0011.
CREATE TRIGGER search_plans_insert AFTER INSERT ON plans
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('plan', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_plans_update AFTER UPDATE ON plans
WHEN OLD.title IS NOT NEW.title OR OLD.summary IS NOT NEW.summary
  OR OLD.description IS NOT NEW.description
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('plan', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_plans_retitle AFTER UPDATE OF title ON plans
WHEN OLD.title IS NOT NEW.title
BEGIN
    INSERT INTO search_dirty (kind, id)
    SELECT 'task', id FROM tasks WHERE plan_id = NEW.id
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_plans_delete AFTER DELETE ON plans
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('plan', OLD.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- Refuse to commit if the rebuild left any dangling reference (step 10 of the procedure).
-- A violation makes the next statement fail and the whole script stop before COMMIT.
CREATE TEMP TABLE _fk_check_guard (violations INTEGER NOT NULL CHECK (violations = 0));
INSERT INTO _fk_check_guard SELECT count(*) FROM pragma_foreign_key_check;
DROP TABLE _fk_check_guard;

COMMIT;

PRAGMA foreign_keys = ON;
