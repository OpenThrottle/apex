-- no-transaction
-- A second independent clone of a registered remote is a checkout of kind 'clone' (plan 450b05c3):
-- 0046 allows one primary per repository, so a second clone of the same remote had no way in. A
-- clone is never branched from (worktrees come from the primary) and never cleaned up (cleanup
-- takes managed worktrees only).
--
-- SQLite cannot alter a CHECK, so `repository_checkouts` is rebuilt. Like 0019 this file opts out of
-- sqlx's transaction (the `-- no-transaction` first line is the directive and must stay first):
-- with foreign keys ON, DROP TABLE runs an implicit DELETE FROM, and `plan_runs.checkout_id` is ON
-- DELETE SET NULL, so every run would lose its checkout link. `PRAGMA foreign_keys = OFF` is a no-op
-- inside a transaction, so it is set first and the file brackets its own transaction.

PRAGMA foreign_keys = OFF;

BEGIN IMMEDIATE;

CREATE TABLE repository_checkouts_new (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (kind IN ('primary', 'worktree', 'clone')),
    -- Absolute and normalized (no trailing slash, no '.' or '..' parts). The root is refused.
    path          TEXT    NOT NULL UNIQUE CHECK (substr(path, 1, 1) = '/' AND length(path) > 1),
    branch        TEXT,
    display_name  TEXT    NOT NULL,
    -- Whether curated skills may be projected into this folder on runs (v1: opt-in).
    foreign_skill_injection_enabled INTEGER NOT NULL DEFAULT 0
                  CHECK (foreign_skill_injection_enabled IN (0, 1)),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    -- Whether the daemon made this worktree itself (0021); only managed worktrees are cleaned up.
    managed       INTEGER NOT NULL DEFAULT 0 CHECK (managed IN (0, 1)),
    -- When its folder was found gone (0048); NULL while it is there.
    missing_since INTEGER
) STRICT;

INSERT INTO repository_checkouts_new
    (id, repository_id, kind, path, branch, display_name, foreign_skill_injection_enabled,
     created_at, updated_at, managed, missing_since)
SELECT id, repository_id, kind, path, branch, display_name, foreign_skill_injection_enabled,
       created_at, updated_at, managed, missing_since
FROM repository_checkouts;

-- Dropping the table drops its indexes; they are recreated below. `plan_runs.checkout_id` keeps its
-- REFERENCES clause, which names the table, so it resolves to the renamed table again.
DROP TABLE repository_checkouts;
ALTER TABLE repository_checkouts_new RENAME TO repository_checkouts;

CREATE INDEX repository_checkouts_by_repository ON repository_checkouts (repository_id);
CREATE UNIQUE INDEX repository_checkouts_one_primary
    ON repository_checkouts (repository_id) WHERE kind = 'primary';

-- Refuse to commit if the rebuild left any dangling reference (step 10 of SQLite's procedure).
CREATE TEMP TABLE _fk_check_guard (violations INTEGER NOT NULL CHECK (violations = 0));
INSERT INTO _fk_check_guard SELECT count(*) FROM pragma_foreign_key_check;
DROP TABLE _fk_check_guard;

COMMIT;

PRAGMA foreign_keys = ON;
