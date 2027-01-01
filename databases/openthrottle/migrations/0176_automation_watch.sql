-- What the watch for new issues and pull requests remembers over a restart of otd, beside
-- `watching_since`, `watch_checked_at` and `watch_error` (plan a499dbeb, A14).

-- When the last check that succeeded began: the next one asks for what changed since.
ALTER TABLE automations ADD COLUMN watch_cursor INTEGER;
-- Since when every check has failed; null while they succeed, and while this computer is offline.
ALTER TABLE automations ADD COLUMN watch_failing_since INTEGER;
-- Whether the user was told of the failure. Back to 0 once a check succeeds.
ALTER TABLE automations ADD COLUMN watch_notified INTEGER NOT NULL DEFAULT 0
    CHECK (watch_notified IN (0, 1));
