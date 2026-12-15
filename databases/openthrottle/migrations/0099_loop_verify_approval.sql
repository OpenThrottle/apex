-- `worktree_command_approvals` gains `loopVerify`: the user's approval of the `verify` block of a
-- repository's `.openthrottle/ot-loop.json` (plan 01a26879). `command_hash` is the hash of its
-- commands and `about` together (`ot_git::loop_config::verify_hash`) and `command` keeps them for
-- display. SQLite cannot change a CHECK, so the table is rebuilt as 0083 did; nothing references
-- it.

CREATE TABLE worktree_command_approvals_new (
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (
        kind IN (
            'create', 'remove', 'loopSetup', 'loopValidation', 'loopFinal',
            'worktreeSetup', 'worktreeTeardown', 'browserSites', 'loopVerify'
        )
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
