-- Chats join the search index. The kind CHECK of `search_dirty` lists the sources, and SQLite
-- cannot alter a CHECK, so the table is rebuilt (through a temp table: the 0011 triggers name
-- `search_dirty` in their bodies, and a rename would trip over them).
--
-- What marks a chat (kind 'chat', id = chat id), always in the same transaction as the write:
--   * `chats`: insert, a new title, `deleted_at` set or cleared (a soft-deleted chat leaves the
--     index, a restored one returns), and a hard delete. `archived_at` is not a trigger: an
--     archived chat stays indexed.
--   * `chat_turns`: a new turn (its prompt), an edited prompt, a turn removed from the queue, and a
--     status change. The agent's reply text is written to `chat_events` (kind 'text') while the
--     turn runs, one row per complete message, so marking on every event would re-read and
--     re-embed the whole chat many times a turn. A turn leaves RUNNING exactly once (completed,
--     failed, cancelled or interrupted), and that mark covers every event it wrote. Marks
--     coalesce into one version bump, so the other status changes cost nothing extra.
--     `chat_events` itself has no trigger.
-- The text is read at index time (`Store::search_text`), so a mark never carries content.

CREATE TEMP TABLE search_dirty_old AS SELECT kind, id, version FROM search_dirty;
DROP TABLE search_dirty;

CREATE TABLE search_dirty (
    kind    TEXT    NOT NULL CHECK (kind IN ('plan', 'task', 'note', 'chat')),
    id      TEXT    NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (kind, id)
) STRICT, WITHOUT ROWID;

INSERT INTO search_dirty (kind, id, version) SELECT kind, id, version FROM search_dirty_old;
DROP TABLE search_dirty_old;

-- Every chat that exists now: the index has none of them.
INSERT INTO search_dirty (kind, id) SELECT 'chat', id FROM chats;

CREATE TRIGGER search_chats_insert AFTER INSERT ON chats
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_chats_update AFTER UPDATE ON chats
WHEN OLD.title IS NOT NEW.title OR (OLD.deleted_at IS NULL) IS NOT (NEW.deleted_at IS NULL)
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_chats_delete AFTER DELETE ON chats
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', OLD.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_chat_turns_insert AFTER INSERT ON chat_turns
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.chat_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_chat_turns_update AFTER UPDATE ON chat_turns
WHEN OLD.prompt IS NOT NEW.prompt OR OLD.status IS NOT NEW.status
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.chat_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_chat_turns_delete AFTER DELETE ON chat_turns
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', OLD.chat_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;
