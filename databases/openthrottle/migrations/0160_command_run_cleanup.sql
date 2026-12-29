-- What a finished command run left is deleted after 30 days, or with its schedule (plan 735b50a9,
-- C13): its steps, questions and log. The run's row stays in the history.

-- When that happened. Such a run cannot be resumed: its finished steps would run again.
ALTER TABLE schedule_runs ADD COLUMN cleaned_at INTEGER;

CREATE INDEX schedule_runs_to_clean ON schedule_runs (finished_at)
    WHERE command IS NOT NULL AND cleaned_at IS NULL;
-- The runs that ended after a newer one was made, which a schedule's list item carries.
CREATE INDEX schedule_runs_by_end ON schedule_runs (schedule_id, finished_at);
