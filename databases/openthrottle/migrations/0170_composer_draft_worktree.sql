-- The worktree choice of a thread not started yet (plan 01a2bf50): the JSON array of repository ids
-- its new worktree is made of, `[]` for the checkout, or NULL when the user has not said, so the
-- default thread mode decides.

ALTER TABLE composer_drafts
    ADD COLUMN worktree TEXT CHECK (worktree IS NULL OR json_valid(worktree));
