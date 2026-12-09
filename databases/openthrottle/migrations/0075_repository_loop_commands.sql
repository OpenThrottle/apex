-- Per-repository loop commands (decisions 3, 4 and 8 of the per-repository loop commands plan).
--
-- `repository_loop_commands`: the setting. One row per (repository, list) that the user set in
-- otd; no row means the list is not set here and the committed `.openthrottle/ot-loop.json`
-- (or nothing) applies. `commands` is a JSON array of strings, run in order; `timeout_minutes`
-- limits each command of the list and is NULL for the runner's default. Commands typed here count
-- as approved. Deleting the repository takes its rows.
--
-- `worktree_command_approvals` gains three kinds, one approval per list of the committed file:
-- `loopSetup`, `loopValidation` and `loopFinal`. `command_hash` is the hash of the list's
-- canonical text (the commands as a JSON array, see `ot_git::loop_config::list_hash`); `command`
-- keeps the approved commands, one per line, for display. SQLite cannot change a CHECK, so the
-- table is rebuilt; nothing references it.

CREATE TABLE repository_loop_commands (
    repository_id   TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    list            TEXT    NOT NULL CHECK (list IN ('setup', 'validation', 'final')),
    commands        TEXT    NOT NULL,
    timeout_minutes INTEGER CHECK (timeout_minutes IS NULL OR timeout_minutes > 0),
    PRIMARY KEY (repository_id, list)
) STRICT;

CREATE TABLE worktree_command_approvals_new (
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (
        kind IN ('create', 'remove', 'loopSetup', 'loopValidation', 'loopFinal')
    ),
    command_hash  TEXT    NOT NULL,
    command       TEXT    NOT NULL,
    approved_at   INTEGER NOT NULL,
    PRIMARY KEY (repository_id, kind)
) STRICT;

INSERT INTO worktree_command_approvals_new
    (repository_id, kind, command_hash, command, approved_at)
SELECT repository_id, kind, command_hash, command, approved_at FROM worktree_command_approvals;

DROP TABLE worktree_command_approvals;
ALTER TABLE worktree_command_approvals_new RENAME TO worktree_command_approvals;
