-- What a call's price needs besides its token counts (plan 40072653), kept with the call so that
-- pricing it later does not depend on its transcript. Rows from before this keep their values and
-- have no billing details.

-- How cache_write splits by lifetime. NULL when the transcript gave no split.
ALTER TABLE usage_entries ADD COLUMN cache_write_5m INTEGER CHECK (cache_write_5m >= 0);
ALTER TABLE usage_entries ADD COLUMN cache_write_1h INTEGER CHECK (cache_write_1h >= 0);
-- As the transcript wrote them. NULL when it named none.
ALTER TABLE usage_entries ADD COLUMN speed TEXT;
ALTER TABLE usage_entries ADD COLUMN service_tier TEXT;
ALTER TABLE usage_entries ADD COLUMN inference_geo TEXT;
-- 1 when the five columns above were recorded: a NULL there then means the transcript said nothing.
ALTER TABLE usage_entries ADD COLUMN billing_recorded INTEGER NOT NULL DEFAULT 0
    CHECK (billing_recorded IN (0, 1));
-- 1 when cost_usd assumed billing details nobody recorded. cost_estimated is 1 for every list price.
ALTER TABLE usage_entries ADD COLUMN cost_approximate INTEGER NOT NULL DEFAULT 0
    CHECK (cost_approximate IN (0, 1));
