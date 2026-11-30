-- The v1 plan and task fields the first slice left out. All additive: a plan or task written
-- before this migration reads back with the defaults. Structured values (a plan's run config and
-- hooks, a task's requirements) are JSON text, validated by the CHECKs.

ALTER TABLE plans ADD COLUMN assignee TEXT;
ALTER TABLE plans ADD COLUMN run_config_json TEXT CHECK (run_config_json IS NULL OR json_valid(run_config_json));
ALTER TABLE plans ADD COLUMN job_run_hooks_json TEXT CHECK (job_run_hooks_json IS NULL OR json_valid(job_run_hooks_json));
-- Plain text until repositories are a table of their own; no foreign key.
ALTER TABLE plans ADD COLUMN repository_id TEXT;

ALTER TABLE tasks ADD COLUMN assignee TEXT;
-- A JSON array of strings.
ALTER TABLE tasks ADD COLUMN requirements TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(requirements) AND json_type(requirements) = 'array');
-- A coarse layer, numbered from 1; NULL is unassigned, never wave 0. sort_order stays the run order.
ALTER TABLE tasks ADD COLUMN wave INTEGER CHECK (wave IS NULL OR wave >= 1);
-- Deleting a parent orphans its children rather than deleting them.
ALTER TABLE tasks ADD COLUMN parent_task_id TEXT REFERENCES tasks (id) ON DELETE SET NULL;
ALTER TABLE tasks ADD COLUMN skill_slug TEXT;

-- Finds the children a deleted parent orphans.
CREATE INDEX tasks_by_parent ON tasks (parent_task_id) WHERE parent_task_id IS NOT NULL;
