-- Schedules become automations (plan 73054dd5): a webhook can start one and it can run a command, so
-- only the clock trigger is a schedule now. A rename of tables, columns and indexes, and no row of
-- them changes.
--
-- `RENAME TO` and `RENAME COLUMN` also rewrite every reference, index and foreign key that names what
-- they rename, in this file and in `chats` and `webhook_deliveries`. SQLite cannot rename an index,
-- so those are dropped and made again.
--
-- What stays: `scheduled_for`, when a run was due; the trigger 'schedule', the clock; and the
-- 'schedule' of `chat_permission_requests.decided_by`, a stored tag that only the CHECK repeats.

ALTER TABLE schedules RENAME TO automations;
ALTER TABLE schedule_runs RENAME TO automation_runs;
ALTER TABLE schedule_run_steps RENAME TO automation_run_steps;
ALTER TABLE schedule_run_step_failures RENAME TO automation_run_step_failures;
ALTER TABLE schedule_run_open_steps RENAME TO automation_run_open_steps;
ALTER TABLE schedule_run_questions RENAME TO automation_run_questions;
ALTER TABLE schedule_webhooks RENAME TO automation_webhooks;
ALTER TABLE schedule_webhook_imports RENAME TO automation_webhook_imports;

ALTER TABLE automation_runs RENAME COLUMN schedule_id TO automation_id;
ALTER TABLE automation_webhooks RENAME COLUMN schedule_id TO automation_id;
ALTER TABLE automation_webhook_imports RENAME COLUMN schedule_id TO automation_id;
ALTER TABLE webhook_deliveries RENAME COLUMN schedule_id TO automation_id;
ALTER TABLE chats RENAME COLUMN schedule_id TO automation_id;

DROP INDEX schedules_due;
CREATE INDEX automations_due ON automations (next_fire_at)
    WHERE enabled = 1 AND deleted_at IS NULL AND next_fire_at IS NOT NULL;
DROP INDEX schedules_by_created;
CREATE INDEX automations_by_created ON automations (created_at DESC, id DESC) WHERE deleted_at IS NULL;
DROP INDEX schedules_idempotency_key;
CREATE UNIQUE INDEX automations_idempotency_key ON automations (idempotency_key)
    WHERE idempotency_key IS NOT NULL AND deleted_at IS NULL;
DROP INDEX schedules_by_creator;
CREATE INDEX automations_by_creator ON automations (created_via) WHERE deleted_at IS NULL;

DROP INDEX schedule_runs_by_schedule;
CREATE INDEX automation_runs_by_automation ON automation_runs (automation_id, created_at DESC, id DESC);
DROP INDEX schedule_runs_open;
CREATE INDEX automation_runs_open ON automation_runs (automation_id)
    WHERE status IN ('QUEUED', 'RUNNING', 'WAITING');
DROP INDEX schedule_runs_by_turn;
CREATE INDEX automation_runs_by_turn ON automation_runs (turn_id) WHERE turn_id IS NOT NULL;
DROP INDEX schedule_runs_by_resume_of;
CREATE INDEX automation_runs_by_resume_of ON automation_runs (resume_of_run_id)
    WHERE resume_of_run_id IS NOT NULL;
DROP INDEX schedule_runs_waiting;
CREATE INDEX automation_runs_waiting ON automation_runs (created_at, id) WHERE waits_turn = 1;
DROP INDEX schedule_runs_to_clean;
CREATE INDEX automation_runs_to_clean ON automation_runs (finished_at)
    WHERE command IS NOT NULL AND cleaned_at IS NULL;
DROP INDEX schedule_runs_by_end;
CREATE INDEX automation_runs_by_end ON automation_runs (automation_id, finished_at);
DROP INDEX schedule_run_questions_open;
CREATE INDEX automation_run_questions_open ON automation_run_questions (run_id) WHERE answer IS NULL;

DROP INDEX webhook_deliveries_by_schedule;
CREATE INDEX webhook_deliveries_by_automation ON webhook_deliveries (automation_id, received_at DESC, id DESC);

-- The change log a returning client replays.
UPDATE events SET kind = 'automation.' || substr(kind, length('schedule.') + 1) WHERE kind LIKE 'schedule.%';
