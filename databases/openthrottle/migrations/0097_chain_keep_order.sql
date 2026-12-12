-- Whether a chain keeps its author's order (OT plan 01a2678b, decision 4): on, its entries rank by
-- the loop origin alone and enqueue in tree order; off (the default), the longest critical path
-- starts first.

ALTER TABLE chains ADD COLUMN keep_order INTEGER NOT NULL DEFAULT 0
    CHECK (keep_order IN (0, 1));
