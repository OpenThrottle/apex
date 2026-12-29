-- A project layer between a repository's settings and the global ones (OT plan 01a2bf4f):
-- repository -> project -> global -> built-in default, resolved in `ot-domain`.
--
-- `settings.scope` gains `project:<id>` next to 'global' and a repository id. As for repositories,
-- a trigger drops a project's rows when the project is deleted.
CREATE TRIGGER settings_drop_with_project
AFTER DELETE ON projects
BEGIN
    DELETE FROM settings WHERE scope = 'project:' || old.id;
END;

-- `worktree_settings` gains `project_id`. The table is rebuilt for its CHECK, as 0047 does; nothing
-- references it, so a plain create-copy-drop-rename is safe inside sqlx's transaction.
CREATE TABLE worktree_settings_new (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    -- Both NULL: the global row. Deleting a repository or a project takes its overrides with it.
    repository_id          TEXT REFERENCES repositories (id) ON DELETE CASCADE,
    project_id             TEXT REFERENCES projects (id) ON DELETE CASCADE,
    -- The root worktrees go under: an absolute path or `~/...`.
    location               TEXT CHECK (location IS NULL OR length(trim(location)) > 0),
    start_from_remote      INTEGER CHECK (start_from_remote IN (0, 1)),
    submodules             TEXT CHECK (submodules IN ('none', 'top', 'recursive')),
    branch_naming          TEXT CHECK (branch_naming IN ('staticPrefix', 'generated')),
    -- Normalized to end in '/'; the empty string is a set value meaning "no prefix".
    branch_prefix          TEXT,
    delete_with_deleted    INTEGER CHECK (delete_with_deleted IN (0, 1)),
    delete_merged          INTEGER CHECK (delete_merged IN (0, 1)),
    -- NULL inherits; 0 is "off" set at this scope (so a repository can turn off an inherited
    -- setting); 1 or more is the number of days.
    inactive_days          INTEGER CHECK (inactive_days >= 0),
    delete_merged_branches INTEGER CHECK (delete_merged_branches IN (0, 1)),
    dry_run                INTEGER CHECK (dry_run IN (0, 1)),
    updated_at             INTEGER NOT NULL,
    CHECK (repository_id IS NULL OR project_id IS NULL)
) STRICT;

INSERT INTO worktree_settings_new (
    id, repository_id, location, start_from_remote, submodules, branch_naming, branch_prefix,
    delete_with_deleted, delete_merged, inactive_days, delete_merged_branches, dry_run, updated_at
)
SELECT
    id, repository_id, location, start_from_remote, submodules, branch_naming, branch_prefix,
    delete_with_deleted, delete_merged, inactive_days, delete_merged_branches, dry_run, updated_at
FROM worktree_settings;

-- Carry the AUTOINCREMENT high-water mark over, so a deleted row's id is never reused.
DELETE FROM sqlite_sequence WHERE name = 'worktree_settings_new';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'worktree_settings_new', seq FROM sqlite_sequence WHERE name = 'worktree_settings';

DROP TABLE worktree_settings;
ALTER TABLE worktree_settings_new RENAME TO worktree_settings;

CREATE UNIQUE INDEX worktree_settings_by_repository
    ON worktree_settings (repository_id) WHERE repository_id IS NOT NULL;
CREATE UNIQUE INDEX worktree_settings_by_project
    ON worktree_settings (project_id) WHERE project_id IS NOT NULL;
-- The indexed expression is a constant, so a second row with neither id collides.
CREATE UNIQUE INDEX worktree_settings_one_global
    ON worktree_settings ((1)) WHERE repository_id IS NULL AND project_id IS NULL;
