-- Sending a task's review to its agent (plan 01a263bd).

-- The one task a message is for. NULL is for whichever task of the plan claims next.
ALTER TABLE plan_messages ADD COLUMN task_id TEXT REFERENCES tasks (id) ON DELETE CASCADE;

CREATE INDEX plan_messages_by_task ON plan_messages (task_id) WHERE task_id IS NOT NULL;

-- When the run began to finish: to squash its branch and push it. A task reopened from then on
-- would miss the pull request.
ALTER TABLE plan_runs ADD COLUMN finishing_at INTEGER;
