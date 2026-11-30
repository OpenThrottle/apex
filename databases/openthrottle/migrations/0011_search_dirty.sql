-- The search index's work queue. Every write to the text of a plan, task or note marks the entity
-- here, in the same transaction as the write, through the triggers below; the `search_index` job
-- (crates/loop) drains it, embedding off the write path. The index itself (FTS5 and sqlite-vec
-- tables) is created at runtime by crates/search, because the sqlx macros cannot see `vec0`.
--
-- A deleted entity is marked too: the job finds no row for it and removes it from the index.
-- `version` counts the marks, so the job clears a mark only if nothing marked the entity again
-- while it was indexing.

CREATE TABLE search_dirty (
    kind    TEXT    NOT NULL CHECK (kind IN ('plan', 'task', 'note')),
    id      TEXT    NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (kind, id)
) STRICT, WITHOUT ROWID;

-- Plans: title, summary and description are indexed. A new title changes the "Plan: <title>" line
-- of every task of the plan.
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

-- Tasks: title, summary and description. Deleting a plan deletes its tasks through the foreign key,
-- which fires these triggers too.
CREATE TRIGGER search_tasks_insert AFTER INSERT ON tasks
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('task', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_tasks_update AFTER UPDATE ON tasks
WHEN OLD.title IS NOT NEW.title OR OLD.summary IS NOT NEW.summary
  OR OLD.description IS NOT NEW.description
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('task', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_tasks_delete AFTER DELETE ON tasks
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('task', OLD.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- Notes: content, and the tags in `note_tags`.
CREATE TRIGGER search_notes_insert AFTER INSERT ON notes
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('note', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_notes_update AFTER UPDATE ON notes
WHEN OLD.content IS NOT NEW.content
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('note', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_notes_delete AFTER DELETE ON notes
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('note', OLD.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_note_tags_insert AFTER INSERT ON note_tags
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('note', NEW.note_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_note_tags_delete AFTER DELETE ON note_tags
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('note', OLD.note_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;
