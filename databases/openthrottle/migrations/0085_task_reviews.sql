-- Reviewing one task's work (plan 01a263bd): the commits the runner made for it, the rounds of
-- review, and the reviewer's line comments.

-- Every commit the runner made for a task. A run ends by squashing its branch, so the branch does
-- not keep them; the ref `refs/openthrottle/tasks/<task id>/<sha>` does.
CREATE TABLE task_commits (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    plan_id       TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    task_id       TEXT    NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    -- A commit outlives the run that made it.
    run_id        TEXT    REFERENCES plan_runs (id) ON DELETE SET NULL,
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    sha           TEXT    NOT NULL CHECK (length(sha) >= 40),
    created_at    INTEGER NOT NULL,
    UNIQUE (task_id, sha)
) STRICT;

CREATE INDEX task_commits_by_plan ON task_commits (plan_id);
CREATE INDEX task_commits_by_run ON task_commits (run_id) WHERE run_id IS NOT NULL;
CREATE INDEX task_commits_by_repository ON task_commits (repository_id);

-- One row per round of review. AWAITING (at the gate) and CHANGES_REQUESTED (comments sent) are
-- unresolved; ADDRESSED and APPROVED are resolved.
CREATE TABLE task_reviews (
    id          TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    plan_id     TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    task_id     TEXT    NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    run_id      TEXT    REFERENCES plan_runs (id) ON DELETE SET NULL,
    state       TEXT    NOT NULL
                CHECK (state IN ('AWAITING', 'CHANGES_REQUESTED', 'ADDRESSED', 'APPROVED')),
    -- The STEER that carried the comments to the agent.
    message_id  TEXT    REFERENCES plan_messages (id) ON DELETE SET NULL,
    -- What the agent answered.
    reply       TEXT,
    created_at  INTEGER NOT NULL,
    resolved_at INTEGER,
    CHECK ((state IN ('ADDRESSED', 'APPROVED')) = (resolved_at IS NOT NULL))
) STRICT;

CREATE INDEX task_reviews_by_task ON task_reviews (task_id, created_at);
CREATE INDEX task_reviews_by_plan ON task_reviews (plan_id);
CREATE INDEX task_reviews_by_run ON task_reviews (run_id) WHERE run_id IS NOT NULL;
CREATE INDEX task_reviews_by_message ON task_reviews (message_id) WHERE message_id IS NOT NULL;
-- At most one unresolved round per task.
CREATE UNIQUE INDEX task_reviews_one_open ON task_reviews (task_id)
    WHERE state IN ('AWAITING', 'CHANGES_REQUESTED');

-- A comment on one line of one commit. A commit never changes, so the line never moves.
CREATE TABLE task_review_comments (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    task_id    TEXT    NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    -- NULL is a draft: written, and not sent to the agent yet.
    round_id   TEXT    REFERENCES task_reviews (id) ON DELETE CASCADE,
    commit_sha TEXT    NOT NULL CHECK (length(commit_sha) >= 40),
    path       TEXT    NOT NULL CHECK (length(path) > 0),
    -- OLD: a removed line, numbered in the file before the commit. NEW: any other, after it.
    side       TEXT    NOT NULL CHECK (side IN ('OLD', 'NEW')),
    line       INTEGER NOT NULL CHECK (line >= 1),
    line_text  TEXT    NOT NULL,
    body       TEXT    NOT NULL CHECK (length(trim(body)) > 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX task_review_comments_by_task ON task_review_comments (task_id, created_at);
CREATE INDEX task_review_comments_by_round ON task_review_comments (round_id)
    WHERE round_id IS NOT NULL;
