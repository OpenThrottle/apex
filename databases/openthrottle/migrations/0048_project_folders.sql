-- Project folders (plan a2a61f62, extends ADR-24): a project holds zero or more folders. A `root`
-- folder is scanned for git repositories; an `external` folder is itself one repository and is not
-- scanned. At most 128 folders per project and 128 linked repositories per project, enforced by
-- the store inside the creating transaction, not here. Deleting a project takes its folders with
-- it.

CREATE TABLE project_folders (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    project_id TEXT    NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    -- Absolute and normalized (no trailing slash, no '.' or '..' parts); the root is refused.
    path       TEXT    NOT NULL CHECK (substr(path, 1, 1) = '/' AND length(path) > 1),
    -- Decided by otd: a folder that is itself a git repository is 'external', else 'root'.
    kind       TEXT    NOT NULL CHECK (kind IN ('root', 'external')),
    created_at INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX project_folders_by_path ON project_folders (project_id, path);

-- Which folder linked which repository to the project (a root's discovered repositories, an
-- external folder's own). A repository may be held by several folders. Removing a folder deletes
-- its rows here, and the store then unlinks the repositories nothing else holds.
CREATE TABLE project_folder_repositories (
    folder_id     TEXT NOT NULL REFERENCES project_folders (id) ON DELETE CASCADE,
    repository_id TEXT NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    PRIMARY KEY (folder_id, repository_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX project_folder_repositories_by_repository
    ON project_folder_repositories (repository_id);

-- Whether the user linked the repository by hand. A manual link holds the repository whatever the
-- folders do; existing rows were all made by hand. A row made only by a folder is 0.
ALTER TABLE project_repositories ADD COLUMN manual INTEGER NOT NULL DEFAULT 1 CHECK (manual IN (0, 1));

-- When otd found the checkout's folder gone. Hidden from pickers while set; the folder returning
-- at the same path clears it. Never a reason to deregister: that is the user's explicit act.
ALTER TABLE repository_checkouts ADD COLUMN missing_since INTEGER;
