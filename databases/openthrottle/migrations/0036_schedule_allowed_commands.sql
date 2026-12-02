-- Shell commands a schedule allows its runs without a prompt (plan 9be2c046). A headless run
-- without full access refuses any command the project's settings do not allow, and still reports
-- success; the daemon passes these to a driver that can take them (Claude's `--allowedTools`).
-- A JSON array of strings, empty by default.
ALTER TABLE schedules ADD COLUMN allowed_commands TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(allowed_commands));

-- The commands travel with the turn a schedule's fire writes, so the runner needs nothing but the
-- turn (D2). NULL for every other turn.
ALTER TABLE chat_turns ADD COLUMN allowed_commands TEXT
    CHECK (allowed_commands IS NULL OR json_valid(allowed_commands));

-- How many tool calls the CLI refused for lack of permission during the run, counted when the run
-- settles. A COMPLETED run with some is shown with a warning.
ALTER TABLE schedule_runs ADD COLUMN permission_denials INTEGER NOT NULL DEFAULT 0;
