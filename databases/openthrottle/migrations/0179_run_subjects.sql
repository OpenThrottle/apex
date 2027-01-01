-- A script can change what its run is about (plan a499dbeb, A15), so the issue or pull request a run was
-- started on is kept apart: what an automation made itself is told by the latter (A7). Until now they
-- were the same.
ALTER TABLE automation_runs ADD COLUMN item_ref TEXT;
UPDATE automation_runs SET item_ref = subject_ref WHERE subject_ref IS NOT NULL;

-- The runs of every automation, newest first.
CREATE INDEX automation_runs_by_time ON automation_runs (created_at DESC, id DESC);
