-- A project's own title style (plan 01a29439): a short instruction for how generated thread titles
-- read. When set it replaces the global one (`textgen.json`) for threads whose first checkout is in
-- the project.
ALTER TABLE projects ADD COLUMN title_style TEXT
    CHECK (title_style IS NULL OR (length(title_style) BETWEEN 1 AND 300));
