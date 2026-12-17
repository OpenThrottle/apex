-- no-transaction
-- Plan-owned context items and the `visual` source (plan 01a2785b's follow-up, decision 1, 2026-12-16).
--
-- An item belongs to a project or to one plan, never both: `project_id` is nullable, `plan_id` is
-- new, and exactly one is set. A plan-owned item always reaches its plan and no other, so it never
-- feeds plans (`feeds_plans = 0`) and no override names it. It is deleted with its plan. A visual
-- is a design whose content is a `visuals` row, by id, so the HTML is stored once.
--
-- SQLite cannot alter a CHECK, so `project_context_items` is rebuilt, as 0095 does for
-- `work_artifacts`, and for the same reason this file opts out of sqlx's transaction (the
-- `-- no-transaction` first line is the directive and must stay first): with foreign keys ON, DROP
-- TABLE runs an implicit DELETE FROM, and `project_context_images` and `plan_context_overrides`
-- are ON DELETE CASCADE, so every image and override would go. `PRAGMA foreign_keys = OFF` is a
-- no-op inside a transaction, so it is set first and the file brackets its own transaction.

PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

CREATE TABLE project_context_items_new (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    -- The owner: a project, or one plan.
    project_id    TEXT    REFERENCES projects (id) ON DELETE CASCADE,
    plan_id       TEXT    REFERENCES plans (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (kind IN ('spec', 'design', 'thread')),
    title         TEXT    NOT NULL CHECK (length(trim(title)) > 0),
    -- Which of the columns below are in use.
    source        TEXT    NOT NULL
                          CHECK (source IN ('authored', 'repoFile', 'url', 'thread', 'visual')),
    body          TEXT    CHECK (length(CAST(body AS BLOB)) <= 262144),
    repository_id TEXT    REFERENCES repositories (id) ON DELETE SET NULL,
    path          TEXT    CHECK (
                      length(path) > 0 AND path NOT LIKE '/%'
                      AND ('/' || path || '/') NOT LIKE '%/../%'),
    url           TEXT    CHECK (url GLOB 'http://?*' OR url GLOB 'https://?*'),
    snapshot      TEXT    CHECK (length(CAST(snapshot AS BLOB)) <= 262144),
    fetched_at    INTEGER,
    chat_id       TEXT    CHECK (length(chat_id) = 36),
    summary       TEXT    CHECK (length(CAST(summary AS BLOB)) <= 16384),
    summarized_at INTEGER,
    -- visual: the `visuals` row, the SHA-256 of its HTML.
    visual_id     TEXT    REFERENCES visuals (id),
    feeds_plans   INTEGER NOT NULL DEFAULT 1 CHECK (feeds_plans IN (0, 1)),
    sort_order    INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    created_by    TEXT    NOT NULL DEFAULT 'user' CHECK (created_by IN ('user', 'agent')),
    created_by_plan_id TEXT CHECK (created_by_plan_id IS NULL
                                   OR (length(created_by_plan_id) = 36 AND created_by = 'agent')),
    created_by_chat_id TEXT CHECK (created_by_chat_id IS NULL
                                   OR (length(created_by_chat_id) = 36 AND created_by = 'agent')),
    summary_job_id TEXT   CHECK (length(summary_job_id) = 36),
    summary_error TEXT,
    fetch_error   TEXT    CHECK (fetch_error IS NULL OR source = 'url'),
    -- An item belongs to a project or to one plan, never both; a plan's own never feeds plans.
    CHECK ((project_id IS NULL) <> (plan_id IS NULL)),
    CHECK (plan_id IS NULL OR feeds_plans = 0),
    -- A thread item is a chat, and only a thread item is; a visual is a design.
    CHECK ((kind = 'thread') = (source = 'thread')),
    CHECK (source <> 'visual' OR kind = 'design'),
    -- Each source fills its own columns and no other's.
    CHECK ((source = 'authored') = (body IS NOT NULL)),
    CHECK ((source = 'repoFile') = (path IS NOT NULL)),
    CHECK (source = 'repoFile' OR repository_id IS NULL),
    CHECK ((source = 'url') = (url IS NOT NULL)),
    CHECK (source = 'url' OR (snapshot IS NULL AND fetched_at IS NULL)),
    CHECK ((source = 'thread') = (chat_id IS NOT NULL)),
    CHECK (source = 'thread' OR (summary IS NULL AND summarized_at IS NULL)),
    CHECK ((source = 'visual') = (visual_id IS NOT NULL))
) STRICT;

INSERT INTO project_context_items_new
    (id, project_id, kind, title, source, body, repository_id, path, url, snapshot, fetched_at,
     chat_id, summary, summarized_at, feeds_plans, sort_order, created_at, updated_at, created_by,
     created_by_plan_id, created_by_chat_id, summary_job_id, summary_error, fetch_error)
SELECT id, project_id, kind, title, source, body, repository_id, path, url, snapshot, fetched_at,
       chat_id, summary, summarized_at, feeds_plans, sort_order, created_at, updated_at, created_by,
       created_by_plan_id, created_by_chat_id, summary_job_id, summary_error, fetch_error
FROM project_context_items;

-- Dropping the table drops its indexes and search triggers; both are recreated below (0087's).
-- `project_context_images` and `plan_context_overrides` keep their REFERENCES clauses, which name
-- the table, so they resolve to the renamed table again.
DROP TABLE project_context_items;
ALTER TABLE project_context_items_new RENAME TO project_context_items;

CREATE INDEX project_context_items_by_order
    ON project_context_items (project_id, sort_order) WHERE project_id IS NOT NULL;
CREATE INDEX project_context_items_by_plan
    ON project_context_items (plan_id, sort_order) WHERE plan_id IS NOT NULL;
CREATE INDEX project_context_items_by_repository
    ON project_context_items (repository_id) WHERE repository_id IS NOT NULL;
CREATE INDEX project_context_items_by_visual
    ON project_context_items (visual_id) WHERE visual_id IS NOT NULL;

-- A plan's own item is never one a plan overrides: it reaches its plan regardless.
CREATE TRIGGER plan_context_overrides_project_items BEFORE INSERT ON plan_context_overrides
WHEN (SELECT plan_id FROM project_context_items WHERE id = NEW.item_id) IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'a plan-owned context item has no override');
END;

CREATE TRIGGER search_context_insert AFTER INSERT ON project_context_items
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('context', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- A new owner counts too: promoting a plan's item makes it the project's, and so searchable.
CREATE TRIGGER search_context_update AFTER UPDATE ON project_context_items
WHEN OLD.title IS NOT NEW.title OR OLD.body IS NOT NEW.body OR OLD.path IS NOT NEW.path
  OR OLD.url IS NOT NEW.url OR OLD.snapshot IS NOT NEW.snapshot
  OR OLD.summary IS NOT NEW.summary OR OLD.project_id IS NOT NEW.project_id
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('context', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- Deleting a project or a plan deletes its items through the foreign key, which fires this too.
CREATE TRIGGER search_context_delete AFTER DELETE ON project_context_items
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('context', OLD.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- Refuse to commit if the rebuild left any dangling reference (step 10 of SQLite's procedure).
CREATE TEMP TABLE _fk_check_guard (violations INTEGER NOT NULL CHECK (violations = 0));
INSERT INTO _fk_check_guard SELECT count(*) FROM pragma_foreign_key_check;
DROP TABLE _fk_check_guard;

COMMIT;

PRAGMA foreign_keys = ON;
