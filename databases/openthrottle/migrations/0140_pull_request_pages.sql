-- What the Pull requests page keeps (plan 01a2a1b0): saved views, review comments drafted locally
-- until they are submitted, and the files of a pull request marked viewed.

-- A search kept under a name: its filters as JSON (ot-domain's PullRequestFilter), and its order.
CREATE TABLE pull_request_views (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name       TEXT    NOT NULL CHECK (length(trim(name)) > 0),
    filter     TEXT    NOT NULL,
    sort       TEXT    NOT NULL CHECK (sort IN ('updated', 'created', 'number', 'title')),
    sort_order TEXT    NOT NULL CHECK (sort_order IN ('ascending', 'descending')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

-- Names are unique without regard to case, so a view is found by what the user typed.
CREATE UNIQUE INDEX pull_request_views_by_name ON pull_request_views (lower(name));

-- A line comment written against a pull request's diff, local until the review is submitted.
-- `head_sha` is the head commit the diff was at: a push in between leaves the comment on a diff
-- that no longer is the current one, and the page says so.
CREATE TABLE pull_request_draft_comments (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    number        INTEGER NOT NULL,
    head_sha      TEXT    NOT NULL,
    path          TEXT    NOT NULL,
    line          INTEGER NOT NULL CHECK (line > 0),
    side          TEXT    NOT NULL CHECK (side IN ('right', 'left')),
    body          TEXT    NOT NULL CHECK (length(trim(body)) > 0),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX pull_request_draft_comments_by_pull_request
    ON pull_request_draft_comments (repository_id, number, created_at);

-- A file marked viewed, and the hash of its blob or patch when it was. A later change to the file
-- gives another hash, so the mark no longer holds.
CREATE TABLE pull_request_viewed_files (
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    number        INTEGER NOT NULL,
    path          TEXT    NOT NULL,
    hash          TEXT    NOT NULL,
    marked_at     INTEGER NOT NULL,
    PRIMARY KEY (repository_id, number, path)
) STRICT;
