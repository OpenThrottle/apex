-- Notes: quick unstructured thoughts (v1's notes), plus tags. No soft delete: a deleted note is gone.

CREATE TABLE notes (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    content    TEXT    NOT NULL,
    -- The GitHub username that wrote it.
    author     TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

-- "Notes, newest first".
CREATE INDEX notes_by_created ON notes (created_at DESC, id DESC);

CREATE TABLE note_tags (
    note_id TEXT NOT NULL REFERENCES notes (id) ON DELETE CASCADE,
    tag     TEXT NOT NULL CHECK (tag <> ''),
    PRIMARY KEY (note_id, tag)
) STRICT, WITHOUT ROWID;

-- "Notes with this tag".
CREATE INDEX note_tags_by_tag ON note_tags (tag, note_id);
