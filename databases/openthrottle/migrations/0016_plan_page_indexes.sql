-- Keyset paging of the plans list (`plan.page`): newest first by `(created_at, id)`, optionally
-- within a set of statuses. The first index subsumes `plans_by_created`; the second serves a
-- filtered page and the per-status counts, so it subsumes `plans_by_status`.
DROP INDEX plans_by_created;
DROP INDEX plans_by_status;
CREATE INDEX plans_by_created_id ON plans (created_at DESC, id DESC);
CREATE INDEX plans_by_status_created_id ON plans (status, created_at DESC, id DESC);
