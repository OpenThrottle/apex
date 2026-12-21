-- The `/` commands each agent CLI last reported in a checkout (plan 01a29437), so a new thread has
-- them before its first turn. A worktree's row outlives the worktree: the repository's newest list
-- stands in for a checkout with none of its own.
CREATE TABLE agent_commands (
    driver TEXT NOT NULL,
    checkout_id TEXT NOT NULL,
    repository_id TEXT NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    commands TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (driver, checkout_id)
);
