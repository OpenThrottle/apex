-- What a task's final loop reply reported under its two caveat headings (OT plan 01a26736):
-- `Not verified:` and `Decided without the user:`, each as items, `None`, or not reported (the
-- heading was missing). The pull request body and the app read it; the task's summary stays the
-- whole reply.
--
-- `tasks.caveats`: the JSON of `TaskCaveats` (crates/domain/src/task.rs). NULL until a loop turn
-- ends the task, and for every task from before this migration.

ALTER TABLE tasks ADD COLUMN caveats TEXT CHECK (caveats IS NULL OR json_valid(caveats));
