-- Chat snooze: a third resting state beside settled and archived. None of the writes below moves
-- `updated_at`.
--
-- `snoozed_at`: set while the chat is snoozed, out of the active list and into the snoozed one. A
-- chat is active, snoozed, settled or archived, and only one of them (the CHECK). It keeps `pinned`
-- and `group_id`, so a woken chat returns to where it was.
-- `snoozed_until`: when the snooze ends on its own. NULL while snoozed means it never does; always
-- NULL while not snoozed.
-- `woke_at`: when a snooze last ended on its wake time (a chat woken by the user, a send or a
-- request records that in `unsettled_at` instead). The active list sorts by the later of this and
-- `updated_at`, and the auto-settle sweep counts idle time from it too.

ALTER TABLE chats ADD COLUMN snoozed_at INTEGER
    CHECK (snoozed_at IS NULL OR (settled_at IS NULL AND archived_at IS NULL));
ALTER TABLE chats ADD COLUMN snoozed_until INTEGER
    CHECK (snoozed_until IS NULL OR snoozed_at IS NOT NULL);
ALTER TABLE chats ADD COLUMN woke_at INTEGER;

-- The active list leaves snoozed chats out and is in its new order.
DROP INDEX chats_page;
CREATE INDEX chats_page ON chats (pinned DESC, max(updated_at, coalesce(woke_at, 0)) DESC, id DESC)
    WHERE deleted_at IS NULL AND archived_at IS NULL AND settled_at IS NULL AND snoozed_at IS NULL;
-- The wakes that are due, and the next one.
CREATE INDEX chats_snoozed_until ON chats (snoozed_until)
    WHERE deleted_at IS NULL AND snoozed_until IS NOT NULL;
