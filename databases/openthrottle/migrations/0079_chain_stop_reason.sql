-- Why a chain was stopped, when the runner stopped it rather than the user (OT plan 01a25777): an
-- entry failed (or went stale) under `on_failure = STOP`. The entries that stop cuts off did not
-- fail, so they settle `SKIPPED` with this reason, and their loops `STOPPED` with it, not with
-- "stopped while it ran". NULL for the user's own stop. It lives and is cleared with
-- `stop_requested_at`: set only while a stop waits on running entries.

ALTER TABLE chains ADD COLUMN stop_reason TEXT;
