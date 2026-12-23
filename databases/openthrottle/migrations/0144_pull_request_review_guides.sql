-- An agent-written tour of a pull request (plan 01a2a1b0), kept with the head commit it was written
-- for: a push makes it stale, and writing it again at the same commit replaces it.
CREATE TABLE pull_request_review_guides (
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    number        INTEGER NOT NULL,
    head_sha      TEXT    NOT NULL CHECK (length(trim(head_sha)) > 0),
    generator     TEXT    NOT NULL,
    summary       TEXT    NOT NULL,
    steps         TEXT    NOT NULL,
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (repository_id, number, head_sha)
) STRICT;

CREATE INDEX pull_request_review_guides_latest
    ON pull_request_review_guides (repository_id, number, created_at);
