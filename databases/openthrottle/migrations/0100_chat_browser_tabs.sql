-- A thread's browser tabs (plan 01a27bad): the pages the user opened beside a chat, streamed from
-- the dedicated profile's browser. Only the address, the title, the order and which one is
-- selected are kept, never page state: after a restart a tab opens again, lazily, when the thread
-- shows its Browser pane.

CREATE TABLE chat_browser_tabs (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    chat_id    TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    -- The tab's place in the thread's strip, lowest first. Not dense: only the order counts.
    position   INTEGER NOT NULL,
    url        TEXT    NOT NULL CHECK (url LIKE 'http://%' OR url LIKE 'https://%'),
    title      TEXT    NOT NULL DEFAULT '',
    selected   INTEGER NOT NULL DEFAULT 0 CHECK (selected IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX chat_browser_tabs_chat ON chat_browser_tabs (chat_id, position);

-- At most one selected tab per thread.
CREATE UNIQUE INDEX chat_browser_tabs_selected ON chat_browser_tabs (chat_id) WHERE selected = 1;

-- Deleting (a soft delete) or archiving a thread closes its tabs, whichever call did it.
CREATE TRIGGER chat_browser_tabs_close_on_archive_or_delete
AFTER UPDATE OF archived_at, deleted_at ON chats
WHEN NEW.archived_at IS NOT NULL OR NEW.deleted_at IS NOT NULL
BEGIN
    DELETE FROM chat_browser_tabs WHERE chat_id = NEW.id;
END;
