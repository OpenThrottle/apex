-- Any file may be attached (plan 01a29437): `application/octet-stream` (stored as `<id>.bin`) is
-- one that is neither an image nor text. SQLite cannot change a CHECK in place, so the table is
-- rebuilt; rows, indexes and the `turn_id` foreign key are kept. Nothing references `attachments`.

CREATE TABLE attachments_new (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    -- Told from the bytes, never the client's claim.
    mime       TEXT    NOT NULL CHECK (mime IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp', 'text/plain', 'application/octet-stream')),
    byte_size  INTEGER NOT NULL CHECK (byte_size > 0),
    file_name  TEXT    NOT NULL CHECK (file_name <> ''),
    path       TEXT    NOT NULL CHECK (path <> ''),
    created_at INTEGER NOT NULL,
    turn_id    TEXT    REFERENCES chat_turns (id) ON DELETE SET NULL
) STRICT;

INSERT INTO attachments_new (id, mime, byte_size, file_name, path, created_at, turn_id)
SELECT id, mime, byte_size, file_name, path, created_at, turn_id FROM attachments;

DROP TABLE attachments;
ALTER TABLE attachments_new RENAME TO attachments;

CREATE INDEX attachments_unreferenced ON attachments (created_at) WHERE turn_id IS NULL;
CREATE INDEX attachments_by_turn ON attachments (turn_id) WHERE turn_id IS NOT NULL;
