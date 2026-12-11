-- Project context (plan 3ec070a7, extends ADR-25): the specs, designs and threads a project feeds
-- into the prompts of its plans, and each plan's exceptions to that. The CHECKs repeat the limits of
-- ot-domain's `project_context`; lengths are in bytes, hence the CASTs (length() of TEXT counts
-- characters).

CREATE TABLE project_context_items (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    project_id    TEXT    NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (kind IN ('spec', 'design', 'thread')),
    title         TEXT    NOT NULL CHECK (length(trim(title)) > 0),
    -- Which of the columns below are in use.
    source        TEXT    NOT NULL CHECK (source IN ('authored', 'repoFile', 'url', 'thread')),
    -- authored: markdown, '' for a design that is only an image.
    body          TEXT    CHECK (length(CAST(body AS BLOB)) <= 262144),
    -- repoFile: a deleted repository clears the id and the file reads as missing.
    repository_id TEXT    REFERENCES repositories (id) ON DELETE SET NULL,
    path          TEXT    CHECK (
                      length(path) > 0 AND path NOT LIKE '/%'
                      AND ('/' || path || '/') NOT LIKE '%/../%'),
    -- url: the text of the last fetch, NULL until one succeeds.
    url           TEXT    CHECK (url GLOB 'http://?*' OR url GLOB 'https://?*'),
    snapshot      TEXT    CHECK (length(CAST(snapshot AS BLOB)) <= 262144),
    fetched_at    INTEGER,
    -- thread: no foreign key, since a deleted chat keeps the item and its summary.
    chat_id       TEXT    CHECK (length(chat_id) = 36),
    summary       TEXT    CHECK (length(CAST(summary AS BLOB)) <= 16384),
    summarized_at INTEGER,
    -- Whether the project's plans get this item unless they exclude it.
    feeds_plans   INTEGER NOT NULL DEFAULT 1 CHECK (feeds_plans IN (0, 1)),
    -- Ascending within a project.
    sort_order    INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    -- A thread item is a chat, and only a thread item is.
    CHECK ((kind = 'thread') = (source = 'thread')),
    -- Each source fills its own columns and no other's.
    CHECK ((source = 'authored') = (body IS NOT NULL)),
    CHECK ((source = 'repoFile') = (path IS NOT NULL)),
    CHECK (source = 'repoFile' OR repository_id IS NULL),
    CHECK ((source = 'url') = (url IS NOT NULL)),
    CHECK (source = 'url' OR (snapshot IS NULL AND fetched_at IS NULL)),
    CHECK ((source = 'thread') = (chat_id IS NOT NULL)),
    CHECK (source = 'thread' OR (summary IS NULL AND summarized_at IS NULL))
) STRICT;

CREATE INDEX project_context_items_by_order ON project_context_items (project_id, sort_order);
CREATE INDEX project_context_items_by_repository
    ON project_context_items (repository_id) WHERE repository_id IS NOT NULL;

-- A design's image, in its own table so lists never read the bytes, like project_avatars.
CREATE TABLE project_context_images (
    item_id    TEXT    PRIMARY KEY NOT NULL
                       REFERENCES project_context_items (id) ON DELETE CASCADE,
    mime       TEXT    NOT NULL CHECK (mime IN ('image/png', 'image/jpeg', 'image/webp')),
    bytes      BLOB    NOT NULL CHECK (length(bytes) BETWEEN 1 AND 2097152),
    updated_at INTEGER NOT NULL
) STRICT;

-- Where a plan departs from its project's defaults.
CREATE TABLE plan_context_overrides (
    plan_id TEXT NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    item_id TEXT NOT NULL REFERENCES project_context_items (id) ON DELETE CASCADE,
    mode    TEXT NOT NULL CHECK (mode IN ('exclude', 'include')),
    PRIMARY KEY (plan_id, item_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX plan_context_overrides_by_item ON plan_context_overrides (item_id);

-- `search_dirty` learns the kind 'context'. SQLite cannot alter a CHECK, so the table is rebuilt
-- through a temp table, as in 0040: the triggers name `search_dirty` in their bodies, and a rename
-- would trip over them.
CREATE TEMP TABLE search_dirty_old AS SELECT kind, id, version FROM search_dirty;
DROP TABLE search_dirty;

CREATE TABLE search_dirty (
    kind    TEXT    NOT NULL CHECK (kind IN ('plan', 'task', 'note', 'chat', 'context')),
    id      TEXT    NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (kind, id)
) STRICT, WITHOUT ROWID;

INSERT INTO search_dirty (kind, id, version) SELECT kind, id, version FROM search_dirty_old;
DROP TABLE search_dirty_old;

CREATE TRIGGER search_context_insert AFTER INSERT ON project_context_items
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('context', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_context_update AFTER UPDATE ON project_context_items
WHEN OLD.title IS NOT NEW.title OR OLD.body IS NOT NEW.body OR OLD.path IS NOT NEW.path
  OR OLD.url IS NOT NEW.url OR OLD.snapshot IS NOT NEW.snapshot
  OR OLD.summary IS NOT NEW.summary
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('context', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- Deleting a project deletes its items through the foreign key, which fires this too.
CREATE TRIGGER search_context_delete AFTER DELETE ON project_context_items
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('context', OLD.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;
