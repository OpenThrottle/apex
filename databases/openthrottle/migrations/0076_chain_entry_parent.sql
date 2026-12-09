-- A chain's entries form a tree (OT plan 01a25910), no longer a line.
--
-- `chain_entries.parent_plan_id`: the entry it stacks on, by plan, always in the same chain; NULL
-- starts from the default branch. An entry starts once its parent is done, so entries side by
-- side run at once and `position` becomes the order among siblings. It is not a foreign key: the
-- key it names is (chain_id, plan_id), which SQLite cannot add to an existing table, and the store
-- checks a parent with `ot_domain::check_parent` before writing one.
--
-- Deleting an entry re-parents its children to its own parent (the trigger
-- `chain_entries_reparent`), whatever deletes it: removing it, clearing finished entries, or
-- deleting its plan. The tree keeps its shape and nothing points at a missing entry.
--
-- Data: a chain that stacks becomes a line, each entry's parent the entry before it in the old
-- order (position, then created_at, then plan_id). In a chain that does not stack every entry
-- starts from the default branch, so none has a parent.
--
-- `chain_entries_one_running` goes: several entries of one chain now run at once, each in its own
-- slot.

ALTER TABLE chain_entries ADD COLUMN parent_plan_id TEXT;

UPDATE chain_entries
   SET parent_plan_id = (
           SELECT p.plan_id FROM chain_entries p
            WHERE p.chain_id = chain_entries.chain_id
              AND (p.position < chain_entries.position
                   OR (p.position = chain_entries.position
                       AND (p.created_at < chain_entries.created_at
                            OR (p.created_at = chain_entries.created_at
                                AND p.plan_id < chain_entries.plan_id))))
            ORDER BY p.position DESC, p.created_at DESC, p.plan_id DESC
            LIMIT 1)
 WHERE chain_id IN (SELECT id FROM chains WHERE stack = 1);

CREATE INDEX chain_entries_by_parent ON chain_entries (chain_id, parent_plan_id)
    WHERE parent_plan_id IS NOT NULL;

DROP INDEX chain_entries_one_running;

CREATE TRIGGER chain_entries_reparent
AFTER DELETE ON chain_entries
BEGIN
    UPDATE chain_entries
       SET parent_plan_id = OLD.parent_plan_id
     WHERE chain_id = OLD.chain_id AND parent_plan_id = OLD.plan_id;
END;
