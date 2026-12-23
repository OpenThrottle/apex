-- Machines this daemon is linked to (OT plan 01a2a1cb, R11): another otd this one is a paired
-- device of. The device token is kept in the secret store (the Keychain), never here.

CREATE TABLE machines (
    id           TEXT NOT NULL PRIMARY KEY,
    name         TEXT NOT NULL COLLATE NOCASE UNIQUE,
    fingerprint  TEXT NOT NULL,
    -- A JSON array of `host:port`, best route first.
    addresses    TEXT NOT NULL,
    -- This daemon's own device id on the other machine, to revoke it when unlinking.
    device_id    TEXT NOT NULL,
    scopes       TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER
);
