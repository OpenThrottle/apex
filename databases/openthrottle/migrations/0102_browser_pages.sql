-- Standalone Browser pages (plan 01a27bad): a window tab's Browser page, outside any thread, with
-- browser tabs of its own. Its id is minted as a thread's is (a version 7 UUID), so a page and a
-- thread never share one, and `chat_browser_tabs.chat_id` names either: the tabs' owner.
--
-- A page is kept until the window tab showing it closes; removing it removes its tabs.

CREATE TABLE browser_pages (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    created_at INTEGER NOT NULL
) STRICT;

-- `chat_browser_tabs` loses its foreign key to `chats` (an owner may be a page): rebuilt, with
-- triggers standing in for the cascade.
DROP TRIGGER chat_browser_tabs_close_on_archive_or_delete;

CREATE TABLE chat_browser_tabs_new (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    -- The thread (`chats.id`) or Browser page (`browser_pages.id`) the tab belongs to.
    chat_id    TEXT    NOT NULL CHECK (length(chat_id) = 36),
    -- The tab's place in its owner's strip, lowest first. Not dense: only the order counts.
    position   INTEGER NOT NULL,
    url        TEXT    NOT NULL CHECK (url LIKE 'http://%' OR url LIKE 'https://%'),
    title      TEXT    NOT NULL DEFAULT '',
    selected   INTEGER NOT NULL DEFAULT 0 CHECK (selected IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

INSERT INTO chat_browser_tabs_new (id, chat_id, position, url, title, selected, created_at,
                                   updated_at)
SELECT id, chat_id, position, url, title, selected, created_at, updated_at FROM chat_browser_tabs;

DROP TABLE chat_browser_tabs;
ALTER TABLE chat_browser_tabs_new RENAME TO chat_browser_tabs;

CREATE INDEX chat_browser_tabs_chat ON chat_browser_tabs (chat_id, position);

-- At most one selected tab per owner.
CREATE UNIQUE INDEX chat_browser_tabs_selected ON chat_browser_tabs (chat_id) WHERE selected = 1;

-- Deleting (a soft delete) or archiving a thread closes its tabs, whichever call did it.
CREATE TRIGGER chat_browser_tabs_close_on_archive_or_delete
AFTER UPDATE OF archived_at, deleted_at ON chats
WHEN NEW.archived_at IS NOT NULL OR NEW.deleted_at IS NOT NULL
BEGIN
    DELETE FROM chat_browser_tabs WHERE chat_id = NEW.id;
END;

-- A hard delete of a thread, as the foreign key's cascade did.
CREATE TRIGGER chat_browser_tabs_close_on_chat_delete
AFTER DELETE ON chats
BEGIN
    DELETE FROM chat_browser_tabs WHERE chat_id = OLD.id;
END;

-- Removing a Browser page removes its tabs.
CREATE TRIGGER chat_browser_tabs_close_on_page_delete
AFTER DELETE ON browser_pages
BEGIN
    DELETE FROM chat_browser_tabs WHERE chat_id = OLD.id;
END;
