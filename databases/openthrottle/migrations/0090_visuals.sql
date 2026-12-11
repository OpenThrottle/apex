-- The HTML of visual replies whose local images ot-mcp inlined (plan 01a2344c): one row per
-- distinct HTML, keyed by its SHA-256 in hex. The `show_visual` call's input still holds the
-- agent's original HTML, with the local paths; its result names this row (`ot-visual:<id>`), so
-- the chat draws the inlined HTML after the files or the worktree are gone. A row is never
-- changed: the same HTML is the same row, whichever call recorded it.
CREATE TABLE visuals (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 64),
    html       TEXT    NOT NULL CHECK (html <> ''),
    created_at INTEGER NOT NULL
) STRICT;
