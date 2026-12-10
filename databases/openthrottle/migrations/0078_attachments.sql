-- Chat image attachments (plan b8f7f54e): one row per uploaded image. The bytes are a file in the
-- attachments folder (`attachments.location`, `~/.openthrottle/attachments` unless changed), never
-- a column here. An image is uploaded before the turn that sends it exists, so `turn_id` stays
-- NULL until it is sent; one no turn references is deleted once it is 30 days old.

CREATE TABLE attachments (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    -- Sniffed from the bytes, never the client's claim.
    mime       TEXT    NOT NULL CHECK (mime IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp')),
    byte_size  INTEGER NOT NULL CHECK (byte_size > 0),
    -- The name the client gave it, for people; never a path.
    file_name  TEXT    NOT NULL CHECK (file_name <> ''),
    -- The file's absolute path, so moving `attachments.location` does not lose earlier images.
    path       TEXT    NOT NULL CHECK (path <> ''),
    created_at INTEGER NOT NULL,
    -- The turn that sent it. Deleting the turn (or its chat) leaves the image unreferenced, so
    -- the cleanup pass takes it.
    turn_id    TEXT    REFERENCES chat_turns (id) ON DELETE SET NULL
) STRICT;

-- The cleanup pass: unreferenced images, oldest first.
CREATE INDEX attachments_unreferenced ON attachments (created_at) WHERE turn_id IS NULL;
-- A turn's images, for rendering it.
CREATE INDEX attachments_by_turn ON attachments (turn_id) WHERE turn_id IS NOT NULL;
