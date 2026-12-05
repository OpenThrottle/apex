-- Chat settle: a state between active and archived. None of the writes below moves `updated_at`.
--
-- `settled_at`: set while the chat is settled, out of the active list and into the settled one. A
-- settled chat is still searchable, and any send reactivates it (clears this column). Settled and
-- archived never overlap: archiving clears it.
-- `settled_by`: who settled the chat, 'user', 'idle' (the auto-settle sweep after a quiet spell)
-- or 'pr_merged' (the sweep after a pull request merged). NULL while not settled.
-- `unsettled_at`: when a settled chat last became active again (unsettled, sent to, pinned, grouped,
-- or brought back by a question, a permission request or a failed turn). The sweep counts idle time
-- from the later of `updated_at` and this, and its pull-request pass skips a chat brought back after
-- its latest pull request was linked. NULL for a chat never reactivated. Never moves `updated_at`.
-- `auto_settle`: whether the sweep may settle this chat. On by default.
--
-- Archived gets stricter: out of every list and out of search, and a send no longer brings it
-- back (the service refuses one). So `archived_at` becomes a search-index trigger.

ALTER TABLE chats ADD COLUMN settled_at INTEGER;
ALTER TABLE chats ADD COLUMN settled_by TEXT CHECK (settled_by IN ('user', 'idle', 'pr_merged'));
ALTER TABLE chats ADD COLUMN unsettled_at INTEGER;
ALTER TABLE chats ADD COLUMN auto_settle INTEGER NOT NULL DEFAULT 1 CHECK (auto_settle IN (0, 1));

-- What was archived until now was only out of the way, not gone: those chats become settled.
-- (Done before the trigger below changes, so these rows are not marked for no reason: they were
-- indexed all along.)
UPDATE chats SET settled_at = archived_at, settled_by = 'user', archived_at = NULL
WHERE archived_at IS NOT NULL;

-- The active list leaves settled chats out; the settled list is by when they settled.
DROP INDEX chats_page;
CREATE INDEX chats_page ON chats (pinned DESC, updated_at DESC, id DESC)
    WHERE deleted_at IS NULL AND archived_at IS NULL AND settled_at IS NULL;
CREATE INDEX chats_settled ON chats (settled_at DESC, id DESC)
    WHERE deleted_at IS NULL AND archived_at IS NULL AND settled_at IS NOT NULL;

-- An archived chat leaves the search index and an unarchived one returns (the indexer reads no
-- text for an archived chat, so the mark removes it).
DROP TRIGGER search_chats_update;
CREATE TRIGGER search_chats_update AFTER UPDATE ON chats
WHEN OLD.title IS NOT NEW.title
  OR (OLD.deleted_at IS NULL) IS NOT (NEW.deleted_at IS NULL)
  OR (OLD.archived_at IS NULL) IS NOT (NEW.archived_at IS NULL)
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;
