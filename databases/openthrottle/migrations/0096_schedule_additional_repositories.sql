-- More repositories a scheduled new worktree covers on the same branch (a JSON array of
-- `{repositoryId, base}`), next to the first one in `repository_id` / `base_branch`.
ALTER TABLE schedules ADD COLUMN additional_repositories TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(additional_repositories));
