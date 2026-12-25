-- A schedule that continues one chat compacts it right after a run when the next fire would miss
-- the driver's prompt cache (plan 01a2a1b8, C1). On by default.
ALTER TABLE schedules ADD COLUMN compact_between_runs INTEGER NOT NULL DEFAULT 1;

-- Whether the scheduler has decided about compacting after this run. A run settled before this
-- column existed is counted as decided.
ALTER TABLE schedule_runs ADD COLUMN compact_checked INTEGER NOT NULL DEFAULT 0;
UPDATE schedule_runs SET compact_checked = 1;
