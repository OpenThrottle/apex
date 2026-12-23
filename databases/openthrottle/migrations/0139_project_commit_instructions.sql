-- A project's own commit and pull request instructions (plan 01a2a1b0): what the user wants in
-- generated commit messages and pull request text. When set it replaces the global ones
-- (`textgen.json`) for threads and loop runs in the project.
ALTER TABLE projects ADD COLUMN commit_instructions TEXT
    CHECK (commit_instructions IS NULL OR (length(commit_instructions) BETWEEN 1 AND 1000));
