-- The folder a multi-repository worktree chat runs in (OT plan a2a61f62, decision 8): the agent's
-- working directory, holding one worktree per selected repository. `chats.targets` still lists the
-- per-repository checkouts. NULL for every other chat: a single-repository worktree chat keeps
-- its worktree as its working directory, and a chat on primary checkouts has no folder of its own.

ALTER TABLE chats ADD COLUMN thread_folder TEXT;
