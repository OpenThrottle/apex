-- Pinning and archiving a project (plan 01a2bf4f, decision 10). Pinned ones come first wherever a
-- project is picked; archived ones leave lists and pickers and keep everything else.
ALTER TABLE projects ADD COLUMN pinned_at INTEGER;
ALTER TABLE projects ADD COLUMN archived_at INTEGER;
