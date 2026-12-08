-- Issues linked to a plan (plan a9a2ebc9): the plan is work toward the issue, and the issue's
-- linked work shows the plan's progress. Many-to-many: an issue can have several plans and a plan
-- can cover several issues. Linking never writes back to the tracker.
--
-- `issue_key`: what the tracker's adapter takes (`42` on a forge, `ENG-42` on Linear or Jira).
-- `display_key`, `title`, `url` and `tracker` are a copy taken when the issue was linked (and
-- refreshed when it is linked again), so the plan draws its issue without asking the tracker.
-- `tracker` is ot-domain's IssueTrackerKind string form. Shaped like `chat_issue_links` (0045).
--
-- Deleting the plan, or the repository, takes its links.

CREATE TABLE plan_issue_links (
    plan_id       TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    issue_key     TEXT    NOT NULL CHECK (length(issue_key) > 0),
    display_key   TEXT    NOT NULL,
    title         TEXT    NOT NULL,
    url           TEXT    NOT NULL,
    tracker       TEXT    NOT NULL,
    linked_at     INTEGER NOT NULL,
    PRIMARY KEY (plan_id, repository_id, issue_key)
) STRICT;

-- The reverse lookup: the plans linked to a list of issues of one repository
-- (`issues.linkedWork`). The primary key leads with `plan_id`, so it serves a plan's own links.
CREATE INDEX plan_issue_links_by_issue ON plan_issue_links (repository_id, issue_key);
