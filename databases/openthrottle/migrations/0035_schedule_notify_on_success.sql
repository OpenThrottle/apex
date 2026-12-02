-- A schedule can ask the apps to notify when one of its runs completes (plan 9be2c046). Failures
-- and usage limits that were not resumed notify whatever this says (a global app setting decides
-- whether notifications are on at all), so this only adds the success case. Off by default: a
-- schedule that runs every few minutes would otherwise buzz all day.
ALTER TABLE schedules ADD COLUMN notify_on_success INTEGER NOT NULL DEFAULT 0
    CHECK (notify_on_success IN (0, 1));
