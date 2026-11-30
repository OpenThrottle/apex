-- Which skills a run injects, and from where. A minimal record for the OT Loop runner.

CREATE TABLE run_skills (
    run_id     TEXT NOT NULL REFERENCES plan_runs (id) ON DELETE CASCADE,
    skill_slug TEXT NOT NULL CHECK (skill_slug <> ''),
    -- Free text: where the skill came from (for example 'plan', 'repository', 'foreign').
    source     TEXT NOT NULL CHECK (source <> ''),
    PRIMARY KEY (run_id, skill_slug)
) STRICT, WITHOUT ROWID;
