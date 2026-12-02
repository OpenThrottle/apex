-- Chat groups (v1 migration 207): user-defined groups in the chat sidebar. The sidebar shows
-- pinned chats, then the groups in `sort_order`, then the date buckets. A chat is pinned or in
-- one group, never both: the store clears `pinned` when it sets `group_id`, and `group_id` when
-- it pins. Deleting a group leaves its chats in place, ungrouped (ON DELETE SET NULL; the
-- connection runs with foreign keys on). Grouping, like pinning, is not activity: no query that
-- sets `group_id` touches `chats.updated_at`.

CREATE TABLE chat_groups (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    -- Trimmed, 1 to 80 characters (checked by the store).
    name       TEXT    NOT NULL,
    -- Ascending. New groups append at max(sort_order) + 1000; reordering rewrites it.
    sort_order INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX chat_groups_by_order ON chat_groups (sort_order, id);

ALTER TABLE chats ADD COLUMN group_id TEXT REFERENCES chat_groups (id) ON DELETE SET NULL;

CREATE INDEX chats_by_group ON chats (group_id) WHERE group_id IS NOT NULL;
