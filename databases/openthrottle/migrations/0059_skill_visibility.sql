-- Skills hidden from agents (OT plan 01a23a7f). apex injects no skills itself: each agent CLI
-- finds them in the repository's and the user's skill folders, and a driver that can blocks the
-- hidden ones by name (Claude Code's `--disallowedTools Skill(<name>)`).
--
-- Shaped like `mcp_enablements`: `repository_id` NULL is the global row, and a repository row
-- overrides it for every checkout of that repository, hiding a skill there or showing one the
-- global list hides. A run hides what is hidden globally and not shown by its repository, plus
-- what its repository hides. A skill with no row is shown.

CREATE TABLE skill_visibility (
    id            INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    -- The skill's name as its SKILL.md frontmatter gives it (the folder name).
    skill_name    TEXT    NOT NULL CHECK (length(skill_name) BETWEEN 1 AND 64),
    repository_id TEXT    REFERENCES repositories (id) ON DELETE CASCADE,
    hidden        INTEGER NOT NULL CHECK (hidden IN (0, 1)),
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX skill_visibility_by_repository
    ON skill_visibility (skill_name, repository_id) WHERE repository_id IS NOT NULL;
CREATE UNIQUE INDEX skill_visibility_one_global
    ON skill_visibility (skill_name) WHERE repository_id IS NULL;
CREATE INDEX skill_visibility_repository ON skill_visibility (repository_id)
    WHERE repository_id IS NOT NULL;

-- Why a run left a skill out, like `run_mcp_servers.skip_reason`; NULL when the run injected it.
ALTER TABLE run_skills ADD COLUMN skip_reason TEXT CHECK (skip_reason IS NULL OR skip_reason <> '');
