-- Outside agents (Claude Code, Codex, OAuth clients of ot-mcp's HTTP transport), each with its own
-- token and access tier (OT plan 01a23a7f, extending ADR-10). A client holds a bearer token of the
-- form `<client id>.<secret>`; only the SHA-256 of the secret is stored. A token lapses 30 days
-- after the later of `issued_at` and `last_used_at`; renewing rewrites `token_hash` and `issued_at`.
-- Revoking deletes the row: the token stops working at once, on any connection.

CREATE TABLE agent_clients (
    id           TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name         TEXT    NOT NULL CHECK (name <> ''),
    kind         TEXT    NOT NULL CHECK (kind IN ('claudeCode', 'codex', 'http', 'other')),
    tier         TEXT    NOT NULL CHECK (tier IN ('readOnly', 'launch', 'full')),
    -- Lower-case hex SHA-256 of the token's secret half.
    token_hash   TEXT    NOT NULL CHECK (length(token_hash) = 64),
    created_at   INTEGER NOT NULL,
    issued_at    INTEGER NOT NULL,
    -- Updated at most once a minute, so authenticating does not write on every connection.
    last_used_at INTEGER
) STRICT;

-- "Connected agents, oldest first".
CREATE INDEX agent_clients_by_created ON agent_clients (created_at, id);
