-- Worktree settings (OT plan 4ae66d2c): one typed row per scope, a column per setting. A NULL column means
-- "not set at this scope": a repository's NULL inherits the global row's value, and a NULL there
-- inherits the built-in default.
--
-- `repository_id` is NULL for the one global row. Two partial unique indexes keep it to one row per
-- repository and one global row.

CREATE TABLE worktree_settings (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    -- NULL: the global row. Deleting a repository takes its overrides with it.
    repository_id          TEXT REFERENCES repositories (id) ON DELETE CASCADE,
    -- The root worktrees go under: an absolute path or `~/...`.
    location               TEXT CHECK (location IS NULL OR length(trim(location)) > 0),
    start_from_remote      INTEGER CHECK (start_from_remote IN (0, 1)),
    submodules             TEXT CHECK (submodules IN ('none', 'top', 'recursive')),
    branch_naming          TEXT CHECK (branch_naming IN ('staticPrefix')),
    -- Normalized to end in '/'; the empty string is a set value meaning "no prefix".
    branch_prefix          TEXT,
    delete_with_deleted    INTEGER CHECK (delete_with_deleted IN (0, 1)),
    delete_merged          INTEGER CHECK (delete_merged IN (0, 1)),
    -- NULL inherits; 0 is "off" set at this scope (so a repository can turn off a global setting);
    -- 1 or more is the number of days.
    inactive_days          INTEGER CHECK (inactive_days >= 0),
    delete_merged_branches INTEGER CHECK (delete_merged_branches IN (0, 1)),
    dry_run                INTEGER CHECK (dry_run IN (0, 1)),
    updated_at             INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX worktree_settings_by_repository
    ON worktree_settings (repository_id) WHERE repository_id IS NOT NULL;
-- The indexed expression is a constant, so a second row with a NULL repository collides.
CREATE UNIQUE INDEX worktree_settings_one_global
    ON worktree_settings ((1)) WHERE repository_id IS NULL;

-- Which worktrees the daemon made itself. Cleanup (OT plan 4ae66d2c) touches only managed ones: a worktree
-- made by the skill, an editor or by hand is never removed by the daemon, even when registered.
ALTER TABLE repository_checkouts
    ADD COLUMN managed INTEGER NOT NULL DEFAULT 0 CHECK (managed IN (0, 1));

-- Every worktree checkout a plan run points at was made by the runner.
UPDATE repository_checkouts SET managed = 1
WHERE kind = 'worktree'
  AND id IN (SELECT checkout_id FROM plan_runs WHERE checkout_id IS NOT NULL);
