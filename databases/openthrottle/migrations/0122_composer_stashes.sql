-- Drafts the user put away with Cmd+S (plan 01a29437), at most 100. `items` is the JSON array of
-- the draft's chips, as in `composer_drafts`; an attachment named here is not deleted as unsent.

CREATE TABLE composer_stashes (
    id         TEXT PRIMARY KEY NOT NULL,
    text       TEXT NOT NULL,
    items      TEXT NOT NULL CHECK (json_valid(items)),
    stashed_at INTEGER NOT NULL
);
