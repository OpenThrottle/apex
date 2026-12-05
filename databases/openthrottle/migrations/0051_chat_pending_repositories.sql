-- Repositories added to a running chat thread (OT plan a2a61f62, decision 11): accepted at any
-- time, mid-turn included, and applied when the chat's next turn starts (the worktrees are made,
-- the targets grow and the agent is told). A row lives from `chat.addRepositories` until that turn
-- start takes it, or the user undoes it with `chat.removePendingRepository`.
--
-- `base`: the branch or ref the new worktree starts from; NULL is the repository's default branch.
--
-- Deleting the chat for good, or the repository, takes the row.

CREATE TABLE chat_pending_repositories (
    chat_id       TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    base          TEXT,
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (chat_id, repository_id)
) STRICT;
