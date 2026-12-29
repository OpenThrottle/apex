-- Runs that wait their turn (plan 735b50a9, C9): a schedule set to queue records the fire at once
-- and starts it when the run before it has ended.

-- 1 while a QUEUED run waits for its schedule's earlier runs or its checkout: it has no chat, turn,
-- checkout or process yet. A QUEUED run with 0 has been handed to its runner.
ALTER TABLE schedule_runs ADD COLUMN waits_turn INTEGER NOT NULL DEFAULT 0
    CHECK (waits_turn IN (0, 1));
-- The prompt a waiting webhook run sends, rendered when its delivery arrived. Null for a run by the
-- clock, which sends the schedule's own, and for a command.
ALTER TABLE schedule_runs ADD COLUMN waiting_prompt TEXT;

CREATE INDEX schedule_runs_waiting ON schedule_runs (created_at, id) WHERE waits_turn = 1;
