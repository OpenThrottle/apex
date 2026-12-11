-- `worktree_command_approvals` gains `worktreeSetup` and `worktreeTeardown`: one approval for each
-- command list of `.openthrottle/worktree.json`. As for the loop lists, `command_hash` is the hash
-- of the list's canonical text (`ot_git::loop_config::list_hash`) and `command` keeps the approved
-- commands, one per line, for display. SQLite cannot change a CHECK, so the table is rebuilt;
-- nothing references it.

CREATE TABLE worktree_command_approvals_new (
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (
        kind IN (
            'create', 'remove', 'loopSetup', 'loopValidation', 'loopFinal',
            'worktreeSetup', 'worktreeTeardown'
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
