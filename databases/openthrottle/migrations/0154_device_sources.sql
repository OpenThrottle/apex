-- The machines whose devices otd uses over SSH (plan 01a2a1bd), added on Settings › Devices. No key or
-- password is kept: the system's ssh connects with the user's own config and keys.

CREATE TABLE device_sources (
    -- An alias from ~/.ssh/config or user@host[:port], as `devices.*` ids name it.
    target     TEXT    NOT NULL PRIMARY KEY CHECK (target <> ''),
    -- The devices it had when it was listed last, as JSON: shown while it cannot be reached.
    seen       TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(seen)),
    created_at INTEGER NOT NULL
) STRICT;
