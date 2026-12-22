-- A thread is found by more than its title (OT plan 01a29ab9, decision 4): the thread list's text
-- filter (`ChatListFilter.title`) also matches the branches of its targets, its pull requests and
-- its projects' names, and its search document holds them.
--
-- `chat_find_terms`: one row per text a chat is found by besides its title. `field` is 'branch',
-- 'pull_request' or 'project'. A pull request is its URL, `#<number>` when the number is known,
-- and `owner/repo#<n>` for a GitHub URL (as `ot_domain::pull_request_label` writes it).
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

-- The chat's search document holds the same fields, so a change to any of them marks it dirty.
DROP TRIGGER search_chats_update;
CREATE TRIGGER search_chats_update AFTER UPDATE ON chats
WHEN OLD.title IS NOT NEW.title
  OR OLD.targets IS NOT NEW.targets
  OR (OLD.deleted_at IS NULL) IS NOT (NEW.deleted_at IS NULL)
  OR (OLD.archived_at IS NULL) IS NOT (NEW.archived_at IS NULL)
BEGIN
    INSERT INTO search_dirty (kind, id) VALUES ('chat', NEW.id)
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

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

-- A checkout's branch changing marks every chat working in it.
CREATE TRIGGER search_checkout_branch AFTER UPDATE OF branch ON repository_checkouts
WHEN OLD.branch IS NOT NEW.branch
BEGIN
    INSERT INTO search_dirty (kind, id)
    SELECT 'chat', c.id FROM chats c JOIN json_each(c.targets) j
    WHERE j.value = NEW.id
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- A repository joining or leaving a project, and a project's new name, mark the chats working in
-- that project's repositories.
CREATE TRIGGER search_project_repositories_insert AFTER INSERT ON project_repositories
BEGIN
    INSERT INTO search_dirty (kind, id)
    SELECT 'chat', c.id FROM chats c JOIN json_each(c.targets) j
    JOIN repository_checkouts k ON k.id = j.value
    WHERE k.repository_id = NEW.repository_id
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_project_repositories_delete AFTER DELETE ON project_repositories
BEGIN
    INSERT INTO search_dirty (kind, id)
    SELECT 'chat', c.id FROM chats c JOIN json_each(c.targets) j
    JOIN repository_checkouts k ON k.id = j.value
    WHERE k.repository_id = OLD.repository_id
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

CREATE TRIGGER search_projects_rename AFTER UPDATE OF name ON projects
WHEN OLD.name IS NOT NEW.name
BEGIN
    INSERT INTO search_dirty (kind, id)
    SELECT 'chat', c.id FROM chats c JOIN json_each(c.targets) j
    JOIN repository_checkouts k ON k.id = j.value
    JOIN project_repositories pr ON pr.repository_id = k.repository_id
    WHERE pr.project_id = NEW.id
    ON CONFLICT (kind, id) DO UPDATE SET version = version + 1;
END;

-- Every chat that exists now: its document gains these fields. A chat already marked keeps its
-- mark as it is (no indexer runs during a migration, so nothing is reading it).
INSERT INTO search_dirty (kind, id) SELECT 'chat', id FROM chats WHERE true
ON CONFLICT (kind, id) DO NOTHING;
