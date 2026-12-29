-- Whether a new thread's worktree is started while its first message is typed (OT plan 01a2bf4f,
-- decision 13). NULL inherits.
ALTER TABLE worktree_settings
    ADD COLUMN prepare_while_typing INTEGER CHECK (prepare_while_typing IN (0, 1));

-- The worktrees made that way and not taken over by a message yet. A row is written before its
-- worktree is made and goes when a message takes the worktree over or it is deleted, so what a
-- stopped otd left behind is found and deleted at the next start. They are no checkouts: nothing
-- lists them. No foreign key: the folder still has to go when its repository's row is gone.
CREATE TABLE prepared_worktrees (
    path TEXT PRIMARY KEY NOT NULL,
    primary_path TEXT NOT NULL,
    branch TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
