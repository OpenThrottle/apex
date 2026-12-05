-- A second snapshot per repository when a chat turn settles (OT plan a2a61f62).
--
-- `chat_turn_snapshots` holds the state each repository was in when a turn started. A rewind
-- preview also reports the files changed outside the chat since the chat last touched the
-- repository; measured against a turn-start snapshot that wrongly includes the agent's own edits
-- of the turn. So when a turn settles (completed, failed, cancelled or interrupted) otd snapshots
-- the same repositories again, and the preview measures against the newest of those.
--
-- `end_ref_name`, `end_commit_sha`: the ref (`refs/openthrottle/snapshots/<chat>/<turn>-end`) and
-- commit of the end-of-turn snapshot of the row's repository. Both NULL when none was taken (older
-- rows, a crash, a repository that could not be captured); the preview then falls back to the
-- turn-start snapshot. The columns live on the start row, so the row's pruning and cleanup (and
-- the ref deletes that follow them) cover the end snapshot too.
ALTER TABLE chat_turn_snapshots ADD COLUMN end_ref_name TEXT;
ALTER TABLE chat_turn_snapshots ADD COLUMN end_commit_sha TEXT;
