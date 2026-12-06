-- The reverse lookup of `chat_issue_links`: the chats linked to a list of issues of one repository
-- (`issues.linkedWork`). The primary key leads with `chat_id` and `chat_issue_links_by_chat` with
-- the chat too, so neither serves a read by issue.

CREATE INDEX chat_issue_links_by_issue ON chat_issue_links (repository_id, issue_key);
