-- When the last check of an automation's repository that succeeded began (plan a499dbeb, A14), for the user.
-- `watch_cursor` is not it: an edit moves that back to ask again for what waits. Null until a check succeeds
-- after the automation is turned on.
ALTER TABLE automations ADD COLUMN watch_succeeded_at INTEGER;
UPDATE automations SET watch_succeeded_at = watch_checked_at WHERE watch_error IS NULL;
