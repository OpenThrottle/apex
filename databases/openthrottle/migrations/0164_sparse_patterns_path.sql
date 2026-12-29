-- The file of a repository whose git sparse-checkout patterns say what a new worktree holds (OT plan
-- 01a2bf4f, decision 12): a path from the repository's root. NULL inherits; the empty string is a
-- set value meaning "a full checkout".
ALTER TABLE worktree_settings ADD COLUMN sparse_patterns_path TEXT;
