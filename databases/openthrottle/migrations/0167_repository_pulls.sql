-- What the last pull of a repository's primary checkout did (OT plan 01a2bf4f, decision 15): one row
-- per repository, replaced by each pull. The repository's page shows it.
CREATE TABLE repository_pulls (
    repository_id TEXT PRIMARY KEY NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    outcome TEXT NOT NULL CHECK (outcome IN ('updated', 'upToDate', 'skipped', 'failed')),
    -- How many commits the branch moved forward.
    commits INTEGER NOT NULL DEFAULT 0 CHECK (commits >= 0),
    -- Why it was skipped or failed.
    reason TEXT,
    at INTEGER NOT NULL,
    -- Failures in a row, and until when automatic pulls leave the repository alone after them.
    failures INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    retry_at INTEGER
) STRICT;
