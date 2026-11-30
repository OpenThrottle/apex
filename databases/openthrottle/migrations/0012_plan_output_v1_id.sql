-- Plan output rows imported from v1 (`ot import v1`, ADR-18) keep v1's UUID here, so a re-run
-- updates the row it wrote before instead of appending a duplicate. NULL for every row v2 wrote;
-- the importer only ever addresses rows by this column, so it can never touch those.

ALTER TABLE plan_output ADD COLUMN v1_id TEXT CHECK (v1_id IS NULL OR length(v1_id) = 36);

CREATE UNIQUE INDEX plan_output_by_v1_id ON plan_output (v1_id) WHERE v1_id IS NOT NULL;
