-- A run's base, kept by commit, and runs recovered by hand (OT plan 01a25266).
--
-- base_branch   the ref the run's branch started from and its pull request targets, recorded when
--               its worktree is first prepared (`origin/main`, or a stacked-on loop's branch). A
--               retarget, after the stacked-on loop's pull request merged or its branch was
--               deleted, moves it to the default branch.
-- base_sha      the commit `base_branch` pointed at then (after a retarget, the default branch's
--               head it was rebased onto). The runner does its merge-base and diff work from this
--               sha, never the branch name, so a base branch deleted mid-run cannot fail the run.
-- recovered_at  when a FAILED run was settled COMPLETED by hand, with the commit and pull request
--               its work shipped as. `settled_reason` keeps the original failure.
ALTER TABLE plan_runs ADD COLUMN base_branch TEXT;
ALTER TABLE plan_runs ADD COLUMN base_sha TEXT;
ALTER TABLE plan_runs ADD COLUMN recovered_at INTEGER;
