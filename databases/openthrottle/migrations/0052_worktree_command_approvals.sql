-- The user's approval of a repository's own worktree commands (OT plan a2a61f62, decisions 14 and
-- 15). A repository may define `create` and `remove` commands in `.openthrottle/worktree.json`
-- that otd runs in place of `git worktree add` and `git worktree remove`. A command runs only
-- while a row here holds the hash of its exact text: one current approval per (repository, kind),
-- approving a changed text replaces the old row, and a file that changes after approval no longer
-- matches, so the built-in git worktree is used until it is approved again.
--
-- `command_hash`: lower-case hex SHA-256 of the command's UTF-8 text; the only thing a run
-- compares. `command`: the text that was approved, kept to show the user what they approved,
-- never what runs.
--
-- Deleting the repository takes its rows.

CREATE TABLE worktree_command_approvals (
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    kind          TEXT    NOT NULL CHECK (kind IN ('create', 'remove')),
    command_hash  TEXT    NOT NULL,
    command       TEXT    NOT NULL,
    approved_at   INTEGER NOT NULL,
    PRIMARY KEY (repository_id, kind)
) STRICT;
