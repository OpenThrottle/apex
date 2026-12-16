-- The git tree a run's final validation passed on (OT plan 01a27fb1).
--
-- validated_tree  the tree hash (`git rev-parse <head>^{tree}`) of the head commit the final
--                 gate passed on. Validation is keyed to the tree, not the commit: a restack that
--                 leaves the tree unchanged carries the earlier pass forward. NULL when the run's
--                 final validation did not pass (or did not run).
ALTER TABLE plan_runs ADD COLUMN validated_tree TEXT;
