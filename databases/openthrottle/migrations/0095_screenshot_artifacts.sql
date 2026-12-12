-- no-transaction
-- A screenshot of the running app is a work artifact of kind 'screenshot' (OT plan 01a26736): a
-- task whose requirements hold `screenshot` is not verified until one is recorded for it. Its
-- identity is `path`, the copy otd keeps under `<data dir>/runs/<run-id>/`, since the run's worktree
-- is deleted when its pull request opens.
--
-- SQLite cannot alter a CHECK, so `work_artifacts` is rebuilt. Like 0061 this file opts out of
-- sqlx's transaction (the `-- no-transaction` first line is the directive and must stay first):
-- with foreign keys ON, DROP TABLE runs an implicit DELETE FROM, and `work_artifact_subjects` is
-- ON DELETE CASCADE, so every subject would go. `PRAGMA foreign_keys = OFF` is a no-op inside a
-- transaction, so it is set first and the file brackets its own transaction.

PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

CREATE TABLE work_artifacts_new (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    kind          TEXT    NOT NULL CHECK (kind IN ('git_commit', 'pull_request', 'screenshot')),
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    -- The sha, the pull request number as text, or the screenshot's path.
    external_key  TEXT    NOT NULL CHECK (length(external_key) > 0),
    sha           TEXT,
    pr_number     INTEGER CHECK (pr_number IS NULL OR pr_number > 0),
    -- The run that shipped it, once known (settle, or the squash mapping).
    run_id        TEXT    REFERENCES plan_runs (id) ON DELETE SET NULL,
    created_at    INTEGER NOT NULL,
    -- A screenshot's file: absolute, under the data dir's `runs/<run-id>/`.
    path          TEXT    CHECK (path IS NULL OR substr(path, 1, 1) = '/'),
    CHECK ((kind = 'git_commit'   AND sha IS NOT NULL AND pr_number IS NULL AND path IS NULL
                                  AND external_key = sha)
        OR (kind = 'pull_request' AND sha IS NULL AND pr_number IS NOT NULL AND path IS NULL
                                  AND external_key = CAST(pr_number AS TEXT))
        OR (kind = 'screenshot'   AND sha IS NULL AND pr_number IS NULL AND path IS NOT NULL
                                  AND external_key = path))
) STRICT;

INSERT INTO work_artifacts_new
    (id, kind, repository_id, external_key, sha, pr_number, run_id, created_at)
SELECT id, kind, repository_id, external_key, sha, pr_number, run_id, created_at
FROM work_artifacts;

-- Dropping the table drops its indexes; they are recreated below (0010's and 0013's).
-- `work_artifact_subjects.artifact_id` keeps its REFERENCES clause, which names the table, so it
-- resolves to the renamed table again.
DROP TABLE work_artifacts;
ALTER TABLE work_artifacts_new RENAME TO work_artifacts;

CREATE UNIQUE INDEX work_artifacts_identity ON work_artifacts (kind, repository_id, external_key);
CREATE INDEX work_artifacts_by_run ON work_artifacts (run_id) WHERE run_id IS NOT NULL;
CREATE INDEX work_artifacts_by_created ON work_artifacts (created_at DESC) WHERE kind = 'git_commit';

-- Refuse to commit if the rebuild left any dangling reference (step 10 of SQLite's procedure).
CREATE TEMP TABLE _fk_check_guard (violations INTEGER NOT NULL CHECK (violations = 0));
INSERT INTO _fk_check_guard SELECT count(*) FROM pragma_foreign_key_check;
DROP TABLE _fk_check_guard;

COMMIT;

PRAGMA foreign_keys = ON;
