-- A chat's pull requests, one per repository (OT plan a2a61f62, decision 12): a chat can change
-- several repositories, and each gets its own pull request. Replaces `chats.pr_url`.
--
-- `url`: the pull request's web address. `number`: the forge's number for it, when known (a pull
-- request the agent opened is recorded from its URL, so it can be NULL).
--
-- Deleting the chat for good, or its repository, takes the row.

CREATE TABLE chat_pull_requests (
    chat_id       TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    url           TEXT    NOT NULL CHECK (length(url) > 0),
    number        INTEGER,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    PRIMARY KEY (chat_id, repository_id)
) STRICT;

-- Backfill: the one pull request a chat had belonged to its first target checkout's repository.
-- A chat whose first target is gone from the registry (or that had none) loses its link.
INSERT INTO chat_pull_requests (chat_id, repository_id, url, created_at, updated_at)
SELECT chats.id, repository_checkouts.repository_id, chats.pr_url, chats.updated_at, chats.updated_at
FROM chats
JOIN repository_checkouts ON repository_checkouts.id = json_extract(chats.targets, '$[0]')
WHERE chats.pr_url IS NOT NULL AND length(chats.pr_url) > 0;

-- Nothing indexes, triggers on or views `pr_url` (0031 added a bare column).
ALTER TABLE chats DROP COLUMN pr_url;
