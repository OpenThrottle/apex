-- Claim priority for jobs (OT plan 01a25266): loops run in slots, and a free slot goes to a
-- user-started loop before an agent-delegated one, then the oldest. `priority` is that rank
-- (ot-domain `LoopOrigin::slot_rank`: 0 user, 1 agent); lower is claimed first. Every other kind
-- keeps 0, so its order is unchanged: due first, then oldest.
ALTER TABLE jobs ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;
