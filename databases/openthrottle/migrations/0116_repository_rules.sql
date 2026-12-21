-- "Always allow in this repository" (OT plan 01a29438, decisions P2 and P3): a rule every thread of
-- one repository is answered with. The kinds are `chat_rules`' (0098); a file or folder rule's
-- value is a path relative to its checkout. Only the user adds and removes one.
CREATE TABLE repository_rules (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    tool          TEXT    NOT NULL CHECK (length(tool) > 0),
    kind          TEXT    NOT NULL CHECK (kind IN (
        'command', 'exactCommand', 'target', 'input', 'prefix', 'folder', 'site'
    )),
    value         TEXT    NOT NULL CHECK (length(value) > 0),
    created_at    INTEGER NOT NULL,
    -- Allowing the same thing twice is one rule.
    UNIQUE (repository_id, tool, kind, value)
) STRICT;

-- `decided_by` gains `repositoryRule`. The CHECK only gets looser, so its text is widened in place
-- as 0115 did, and no row changes.
PRAGMA writable_schema = ON;

UPDATE sqlite_master
SET sql = replace(sql, '''rule'', ''schedule''))', '''rule'', ''schedule'', ''repositoryRule''))')
WHERE type = 'table' AND name = 'chat_permission_requests';

PRAGMA writable_schema = RESET;

-- Other connections see the changed schema cookie through this throwaway table.
CREATE TABLE schema_reload_marker (x INTEGER) STRICT;
DROP TABLE schema_reload_marker;
