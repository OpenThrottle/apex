-- What a schedule that continues one chat does when that chat is mid-turn at a fire: queue behind
-- the turn (the default, as before) or steer the prompt into it (plan 01a2a1b8, S1).
ALTER TABLE schedules ADD COLUMN when_busy TEXT NOT NULL DEFAULT 'queue'
    CHECK (when_busy IN ('queue', 'steer'));

-- Why a run that asked to steer queued behind the running turn instead (the driver or the turn
-- cannot take a message while it works).
ALTER TABLE schedule_runs ADD COLUMN queued_reason TEXT;
