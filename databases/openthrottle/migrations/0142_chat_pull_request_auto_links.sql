-- A thread holds several pull requests (OT plan 01a2a1b0): the one opened from the panel or by
-- its agent (branch ''), and the ones otd found for the branches its checkouts are on.
--
-- `chat_pull_requests.branch`: the head branch an automatic link was found by; '' for a link made
-- by hand or by the agent. The key is now (chat, repository, branch): one per repository and
-- branch.
--
-- `chat_pull_request_unlinks`: an address the user unlinked from a thread. The watch never links
-- it again.

DROP VIEW chat_find_terms;

CREATE TABLE chat_pull_requests_new (
    chat_id       TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    branch        TEXT    NOT NULL DEFAULT '',
    url           TEXT    NOT NULL CHECK (length(url) > 0),
    number        INTEGER,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    merged_at     INTEGER,
    PRIMARY KEY (chat_id, repository_id, branch)
) STRICT;

INSERT INTO chat_pull_requests_new
    (chat_id, repository_id, branch, url, number, created_at, updated_at, merged_at)
SELECT chat_id, repository_id, '', url, number, created_at, updated_at, merged_at
FROM chat_pull_requests;

DROP TABLE chat_pull_requests;
ALTER TABLE chat_pull_requests_new RENAME TO chat_pull_requests;

CREATE TABLE chat_pull_request_unlinks (
    chat_id    TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    url        TEXT    NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (chat_id, url)
) STRICT;

CREATE VIEW chat_find_terms AS
SELECT c.id AS chat_id, 'branch' AS field, k.branch AS term
FROM chats c
JOIN json_each(c.targets) j
JOIN repository_checkouts k ON k.id = j.value
WHERE k.branch IS NOT NULL
UNION ALL
SELECT chat_id, 'pull_request', url FROM chat_pull_requests
UNION ALL
SELECT chat_id, 'pull_request', '#' || number FROM chat_pull_requests WHERE number IS NOT NULL
UNION ALL
SELECT chat_id, 'pull_request', rtrim(replace(substr(url, 20), '/pull/', '#'), '/')
FROM chat_pull_requests
WHERE url LIKE 'https://github.com/%/pull/%'
UNION ALL
SELECT c.id, 'project', p.name
FROM chats c
JOIN json_each(c.targets) j
JOIN repository_checkouts k ON k.id = j.value
JOIN project_repositories pr ON pr.repository_id = k.repository_id
JOIN projects p ON p.id = pr.project_id;

CREATE TRIGGER search_chat_pull_requests_insert AFTER INSERT ON chat_pull_requests
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.chat_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_chat_pull_requests_update AFTER UPDATE ON chat_pull_requests
WHEN OLD.url IS NOT NEW.url OR OLD.number IS NOT NEW.number
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.chat_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_chat_pull_requests_delete AFTER DELETE ON chat_pull_requests
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', OLD.chat_id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;
