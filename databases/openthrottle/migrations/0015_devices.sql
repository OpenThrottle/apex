-- Paired phones (ADR-10). A device holds a bearer token of the form `<device id>.<secret>`; only
-- the SHA-256 of the secret is stored, so a copy of this file cannot be used to authenticate.
-- Revoking a device deletes its row: the token stops working at once, on any connection.

CREATE TABLE devices (
    id           TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name         TEXT    NOT NULL CHECK (name <> ''),
    -- Lower-case hex SHA-256 of the token's secret half.
    token_hash   TEXT    NOT NULL CHECK (length(token_hash) = 64),
    created_at   INTEGER NOT NULL,
    -- Updated at most once a minute, so authenticating does not write on every connection.
    last_seen_at INTEGER
) STRICT;

-- "Paired devices, oldest first".
CREATE INDEX devices_by_created ON devices (created_at, id);
