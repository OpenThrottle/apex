-- Whether a new worktree is filled from a copy-on-write clone of a cached checkout (OT plan 01a2bf4f,
-- decision 13; macOS only). NULL inherits.
ALTER TABLE worktree_settings ADD COLUMN fast_clone INTEGER CHECK (fast_clone IN (0, 1));
