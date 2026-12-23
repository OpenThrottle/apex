-- A run that completed with nothing to report (an empty reply or only `[[quiet]]`): its chat was
-- settled and no notification was sent (plan 01a2a1b8, decision Q1).
ALTER TABLE schedule_runs ADD COLUMN quiet INTEGER NOT NULL DEFAULT 0;
