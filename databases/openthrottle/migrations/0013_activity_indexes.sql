-- Time-ordered scans behind the activity queries (`activity.byDate`, `activity.byRange`): each
-- leg reads the newest rows in a window, so each needs an index on the time it is read by.
CREATE INDEX plans_by_updated ON plans (updated_at DESC);
CREATE INDEX tasks_by_updated ON tasks (updated_at DESC);
CREATE INDEX plan_output_by_created ON plan_output (created_at DESC);
CREATE INDEX work_artifacts_by_created ON work_artifacts (created_at DESC) WHERE kind = 'git_commit';
CREATE INDEX work_sessions_by_started ON work_sessions (started_at DESC);
CREATE INDEX plan_runs_by_created ON plan_runs (created_at DESC);
