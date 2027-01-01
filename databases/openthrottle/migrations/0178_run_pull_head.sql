-- For a run about a pull request (plan a499dbeb, A13), as its service had it when the run was made:
-- what its head commit is fetched from, and whether it is from a fork (null: the service does not
-- say). A run that waited checks both again when it starts.
ALTER TABLE automation_runs ADD COLUMN pull_base TEXT;
ALTER TABLE automation_runs ADD COLUMN pull_from_fork INTEGER CHECK (pull_from_fork IN (0, 1));
