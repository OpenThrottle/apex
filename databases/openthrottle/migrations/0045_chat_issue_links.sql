-- Issues linked to a chat (plan 01a2344c): an issue from a repository's tracker, pinned to a chat so
-- its text goes to the agent as context on the chat's next turn.
--
-- `issue_key`: what the tracker's adapter takes (`42` on a forge, `ENG-42` on Linear or Jira).
-- `display_key`, `title`, `url` and `tracker` are a copy taken when the issue was linked (and
-- refreshed when it is linked again), so a chip draws without asking the tracker; the turn reads the
-- issue afresh. `tracker` is ot-domain's IssueTrackerKind string form.
-- `sent_at`: when a turn first carried the issue to the agent; NULL until then.
--
-- A soft-deleted chat keeps its links; deleting the chat for good, or its repository, takes them.

CREATE TABLE chat_issue_links (
    chat_id       TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    issue_key     TEXT    NOT NULL CHECK (length(issue_key) > 0),
    display_key   TEXT    NOT NULL,
    title         TEXT    NOT NULL,
    url           TEXT    NOT NULL,
    tracker       TEXT    NOT NULL,
    linked_at     INTEGER NOT NULL,
    sent_at       INTEGER,
    PRIMARY KEY (chat_id, repository_id, issue_key)
) STRICT;

-- A chat's links in the order they were made.
CREATE INDEX chat_issue_links_by_chat ON chat_issue_links (chat_id, linked_at);
