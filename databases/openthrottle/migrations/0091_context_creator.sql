-- Who created a context item (plan 01a26736, decision 7): the user, or an agent through its tool
-- server, with the plan or chat it was working in when otd knows it. otd sets it from the caller,
-- never from an argument. Items made before this count as the user's.
--
-- No foreign keys: a deleted plan or chat leaves the record of where an item came from.
ALTER TABLE project_context_items ADD COLUMN created_by TEXT NOT NULL DEFAULT 'user'
    CHECK (created_by IN ('user', 'agent'));
ALTER TABLE project_context_items ADD COLUMN created_by_plan_id TEXT
    CHECK (created_by_plan_id IS NULL
           OR (length(created_by_plan_id) = 36 AND created_by = 'agent'));
ALTER TABLE project_context_items ADD COLUMN created_by_chat_id TEXT
    CHECK (created_by_chat_id IS NULL
           OR (length(created_by_chat_id) = 36 AND created_by = 'agent'));
