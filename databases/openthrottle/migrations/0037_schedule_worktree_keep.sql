-- How many of a schedule's per-run worktrees are kept, and for how long (plan 9be2c046, D5). After
-- a run settles, the daemon removes the clean, fully pushed or merged worktrees beyond the newest
-- `keep_worktrees`, and those older than `keep_days` days when that is set. A worktree with
-- uncommitted or unpushed work is never removed automatically, whatever these say.
ALTER TABLE schedules ADD COLUMN keep_worktrees INTEGER NOT NULL DEFAULT 5
    CHECK (keep_worktrees BETWEEN 1 AND 50);
ALTER TABLE schedules ADD COLUMN keep_days INTEGER
    CHECK (keep_days IS NULL OR keep_days BETWEEN 1 AND 3650);
