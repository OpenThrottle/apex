-- The issues an agent filed through OpenThrottle's `create_issue` tool, by its thread: an automation
-- that new issues start never starts on one of its own (plan a499dbeb, A7).
CREATE TABLE chat_created_issues (
    chat_id       TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    -- What the tracker calls it: '42' on a forge, 'ENG-42' on Linear or Jira.
    issue_key     TEXT    NOT NULL CHECK (length(issue_key) > 0),
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (repository_id, issue_key, chat_id)
) STRICT;
