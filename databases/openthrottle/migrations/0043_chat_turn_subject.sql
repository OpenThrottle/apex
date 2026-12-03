-- What a turn is about: the plan, and on a task screen the task, the user sent it from. Kept on
-- the turn (not the chat) because a queued turn runs later and the user may have stepped to
-- another task meanwhile. No foreign keys: a plan or task deleted before the turn runs is
-- resolved then, and the turn goes on without it. NULL for an ordinary turn.

ALTER TABLE chat_turns ADD COLUMN subject_plan_id TEXT;
ALTER TABLE chat_turns ADD COLUMN subject_task_id TEXT;
