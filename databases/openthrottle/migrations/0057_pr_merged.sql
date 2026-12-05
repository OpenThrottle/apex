-- When a pull request a chat or a plan run opened merged (OT plan 700f39eb). otd's `pr_watch` job
-- asks the forge about each unmerged one and records the merge here, once.
--
-- `chat_pull_requests.merged_at`: when the forge reported the row's pull request merged. NULL
-- until then. Recording a different address for the row clears it, since that is a new pull
-- request. A fork copies it with the row.
--
-- `plan_runs.pr_url`: the web address of the run's pull request (`pr_number`), learnt from the
-- forge when it merged. NULL until then, and for every run from before this migration.
--
-- `plan_runs.pr_merged_at`: when the forge reported the run's pull request merged. NULL until then.

ALTER TABLE chat_pull_requests ADD COLUMN merged_at INTEGER;
ALTER TABLE plan_runs ADD COLUMN pr_url TEXT;
ALTER TABLE plan_runs ADD COLUMN pr_merged_at INTEGER;
