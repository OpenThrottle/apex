-- Shared actions (plan 01a2bf50): the options an action of the user's own gains, and what the user
-- decided about each action a repository shares in its .openthrottle/project.json.

ALTER TABLE project_actions ADD COLUMN run_on_settle INTEGER NOT NULL DEFAULT 0 CHECK (run_on_settle IN (0, 1));
ALTER TABLE project_actions ADD COLUMN stop_on_settle INTEGER NOT NULL DEFAULT 0 CHECK (stop_on_settle IN (0, 1));
-- http or https, checked by the store.
ALTER TABLE project_actions ADD COLUMN preview_url TEXT CHECK (preview_url IS NULL OR length(preview_url) > 0);
ALTER TABLE project_actions ADD COLUMN open_preview INTEGER NOT NULL DEFAULT 0 CHECK (open_preview IN (0, 1));

-- The action itself stays in the file and is read from there each time; a row exists only once the
-- user approved, hid or gave a shortcut to one, and outlives the action leaving the file.
CREATE TABLE shared_action_states (
    repository_id TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    -- The action's name in ASCII lower case, as lower() folds it.
    name          TEXT    NOT NULL CHECK (length(name) > 0 AND name = lower(name)),
    -- The hash the approval is keyed on (ot-git's action_hash), and what was approved as JSON.
    approved_hash TEXT,
    approved_text TEXT,
    hidden        INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0, 1)),
    -- A canonical chord, as project_actions.shortcut.
    shortcut      TEXT    CHECK (shortcut IS NULL OR length(shortcut) > 0),
    updated_at    INTEGER NOT NULL,
    PRIMARY KEY (repository_id, name),
    CHECK ((approved_hash IS NULL) = (approved_text IS NULL))
) STRICT;

CREATE UNIQUE INDEX shared_action_states_by_shortcut
    ON shared_action_states (repository_id, shortcut) WHERE shortcut IS NOT NULL;
