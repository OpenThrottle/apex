-- The work ledger: what shipped. An artifact is a git commit or a pull request, identified within a
-- repository by its sha or number, so recording one twice is a no-op (v1: migration 119). Which
-- plans and tasks it belongs to lives in work_artifact_subjects, because one squash commit can
-- carry several Plan-Id / Task-Id footers. v1's session, service-account and user columns are not
-- carried over.

CREATE TABLE work_artifacts (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    kind          TEXT    NOT NULL CHECK (kind IN ('git_commit', 'pull_request')),
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    -- The sha, or the pull request number as text.
    external_key  TEXT    NOT NULL CHECK (length(external_key) > 0),
    sha           TEXT,
    pr_number     INTEGER CHECK (pr_number IS NULL OR pr_number > 0),
    -- The run that shipped it, once known (settle, or the squash mapping).
    run_id        TEXT    REFERENCES plan_runs (id) ON DELETE SET NULL,
    created_at    INTEGER NOT NULL,
    CHECK ((kind = 'git_commit'   AND sha IS NOT NULL AND pr_number IS NULL AND external_key = sha)
        OR (kind = 'pull_request' AND sha IS NULL AND pr_number IS NOT NULL
                                  AND external_key = CAST(pr_number AS TEXT)))
) STRICT;

CREATE UNIQUE INDEX work_artifacts_identity ON work_artifacts (kind, repository_id, external_key);
-- "Which artifact does this run's pull request name?" for the squash mapping.
CREATE INDEX work_artifacts_by_run ON work_artifacts (run_id) WHERE run_id IS NOT NULL;

-- Artifact to plan (and optionally task). A deleted plan takes its subjects with it; a deleted
-- task takes its own subjects but leaves the plan-level ones.
CREATE TABLE work_artifact_subjects (
    artifact_id TEXT    NOT NULL REFERENCES work_artifacts (id) ON DELETE CASCADE,
    plan_id     TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    task_id     TEXT    REFERENCES tasks (id) ON DELETE CASCADE,
    attached_at INTEGER NOT NULL
) STRICT;

-- One row per (artifact, plan, task); a plan-level subject (no task) dedupes too.
CREATE UNIQUE INDEX work_artifact_subjects_identity
    ON work_artifact_subjects (artifact_id, plan_id, ifnull(task_id, ''));
CREATE INDEX work_artifact_subjects_by_plan ON work_artifact_subjects (plan_id);
CREATE INDEX work_artifact_subjects_by_task ON work_artifact_subjects (task_id) WHERE task_id IS NOT NULL;

-- The last commit the footer harvest read on a repository's default branch.
CREATE TABLE ledger_harvest_cursors (
    repository_id TEXT    PRIMARY KEY NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    last_sha      TEXT    NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;
