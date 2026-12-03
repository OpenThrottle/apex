-- Project actions: named shell commands saved per repository, run in a terminal from the app. At
-- most 50 per repository (enforced by the store inside the creating transaction, not here).
-- Deleting a repository takes its actions with it (the connection runs with foreign keys on).

CREATE TABLE project_actions (
    id            TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    -- Trimmed by the store; unique in a repository ignoring case (project_actions_by_name).
    name          TEXT    NOT NULL CHECK (length(trim(name)) > 0),
    -- The shell command, as typed.
    command       TEXT    NOT NULL CHECK (length(trim(command)) > 0),
    -- The canonical chord of ot-domain's ActionShortcut (for example 'cmd+alt+r'), or NULL.
    shortcut      TEXT    CHECK (shortcut IS NULL OR length(shortcut) > 0),
    -- Ascending within a repository; new actions go at max + 1, a reorder rewrites 0, 1, 2, ... (parking rows on negative
    -- values on the way, so no CHECK here)
    sort_order    INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

-- lower() folds ASCII only; the store compares the same way.
CREATE UNIQUE INDEX project_actions_by_name ON project_actions (repository_id, lower(name));
CREATE UNIQUE INDEX project_actions_by_order ON project_actions (repository_id, sort_order);
CREATE UNIQUE INDEX project_actions_by_shortcut
    ON project_actions (repository_id, shortcut) WHERE shortcut IS NOT NULL;
