-- What a loop run's checks found, as data (OT plan 01a26736): each task's validation (passed,
-- passed after a fix turn, skipped before the final gate, or failed), the final gate per command
-- (scoped or whole, pass or fail, fix turns used) and the head commit. The pull request's Testing
-- section and the app read it; until now these were only plan-output lines.
--
-- `plan_runs.gate`: the JSON of `GateRecord` (crates/domain/src/run.rs). The runner fills it as
-- the run goes and saves it at settle. NULL for an interactive run and every run from before this
-- migration.

ALTER TABLE plan_runs ADD COLUMN gate TEXT CHECK (gate IS NULL OR json_valid(gate));
