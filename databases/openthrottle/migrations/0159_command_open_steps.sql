-- The steps a command run is running now (plan 735b50a9, C14). `otd` holds their names in memory;
-- this is what is left of that when it is killed, so the next start can tell a run that only waited
-- on a question from one that was also working.
CREATE TABLE schedule_run_open_steps (
    run_id     TEXT    NOT NULL REFERENCES schedule_runs (id) ON DELETE CASCADE,
    name       TEXT    NOT NULL CHECK (length(name) > 0),
    started_at INTEGER NOT NULL,
    PRIMARY KEY (run_id, name)
) STRICT;
