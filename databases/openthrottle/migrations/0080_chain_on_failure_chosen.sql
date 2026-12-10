-- Whether a chain's `on_failure` was picked, or is the default for its `stack` (OT plan 01a25777):
-- STOP for a stacked chain, SKIP for an unstacked one. A default follows `stack` when it is
-- switched; a picked one is kept. Every chain made before this keeps its policy as it is, so it
-- counts as picked.

ALTER TABLE chains ADD COLUMN on_failure_chosen INTEGER NOT NULL DEFAULT 1
    CHECK (on_failure_chosen IN (0, 1));
