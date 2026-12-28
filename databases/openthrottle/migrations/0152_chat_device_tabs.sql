-- A thread's device tabs (plan 01a2a1bd): the simulators, emulators and phones the user opened
-- beside a chat. Only which devices, their order and which one is selected are kept: after a
-- restart a tab is there again, and its screen streams once the thread shows its Devices pane.

CREATE TABLE chat_device_tabs (
    chat_id    TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    -- What `devices.*` calls the device ("ios:<udid>"): a thread has one tab for each.
    device_id  TEXT    NOT NULL CHECK (device_id <> ''),
    -- As they were when the tab opened, for a device that is not listed any more.
    name       TEXT    NOT NULL,
    kind       TEXT    NOT NULL CHECK (kind IN ('iosSimulator', 'androidEmulator', 'androidPhysical')),
    -- The tab's place in the thread's strip, lowest first. Not dense: only the order counts.
    position   INTEGER NOT NULL,
    selected   INTEGER NOT NULL DEFAULT 0 CHECK (selected IN (0, 1)),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (chat_id, device_id)
) STRICT;

-- At most one selected tab per thread.
CREATE UNIQUE INDEX chat_device_tabs_selected ON chat_device_tabs (chat_id) WHERE selected = 1;

-- Deleting (a soft delete) or archiving a thread closes its tabs, whichever call did it.
CREATE TRIGGER chat_device_tabs_close_on_archive_or_delete
AFTER UPDATE OF archived_at, deleted_at ON chats
WHEN NEW.archived_at IS NOT NULL OR NEW.deleted_at IS NOT NULL
BEGIN
    DELETE FROM chat_device_tabs WHERE chat_id = NEW.id;
END;
