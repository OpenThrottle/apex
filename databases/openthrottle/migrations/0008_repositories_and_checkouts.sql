-- Repositories and the folders they are checked out in (v1's repositories and
-- repository_checkouts, without the per-user and project columns). A repository's identity is its
-- normalized remote URL; a local-only repository has none. plans.repository_id stays plain text.

CREATE TABLE repositories (
    id             TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name           TEXT    NOT NULL,
    -- The normalized https form (see ot-domain's normalize_remote_url); NULL when local-only.
    remote_url     TEXT,
    default_branch TEXT,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX repositories_by_remote ON repositories (remote_url) WHERE remote_url IS NOT NULL;

CREATE TABLE repository_checkouts (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (kind IN ('primary', 'worktree')),
    -- Absolute and normalized (no trailing slash, no '.' or '..' parts). The root is refused.
    path          TEXT    NOT NULL UNIQUE CHECK (substr(path, 1, 1) = '/' AND length(path) > 1),
    branch        TEXT,
    display_name  TEXT    NOT NULL,
    -- Whether curated skills may be projected into this folder on runs (v1: opt-in).
    foreign_skill_injection_enabled INTEGER NOT NULL DEFAULT 0
                  CHECK (foreign_skill_injection_enabled IN (0, 1)),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX repository_checkouts_by_repository ON repository_checkouts (repository_id);

-- A run links to the registered checkout its folder resolved to; `checkout` keeps the path.
-- Deregistering a checkout leaves its settled runs with the path and no link.
ALTER TABLE plan_runs ADD COLUMN checkout_id TEXT REFERENCES repository_checkouts (id) ON DELETE SET NULL;

-- "Is anything unsettled working here?" by link and by path.
CREATE INDEX plan_runs_open_by_checkout ON plan_runs (checkout_id) WHERE checkout_id IS NOT NULL AND settled_at IS NULL;
CREATE INDEX plan_runs_open_by_path ON plan_runs (checkout) WHERE checkout IS NOT NULL AND settled_at IS NULL;
