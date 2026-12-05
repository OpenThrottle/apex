-- MCP clients that registered with otd's loopback OAuth 2.1 server (RFC 7591 dynamic client
-- registration, OT plan 01a23a7f) to reach ot-mcp's Streamable HTTP transport. Public clients
-- only (PKCE, no secret). Once the user consents, the client's access token is an outside-agent
-- client's token: `agent_client_id` names that row, and a later sign-in re-issues it rather than
-- making another. Revoking the agent client leaves the registration, unlinked.

CREATE TABLE oauth_clients (
    client_id       TEXT    PRIMARY KEY NOT NULL CHECK (length(client_id) = 36),
    name            TEXT    NOT NULL CHECK (name <> ''),
    -- A JSON array of the exact redirect URIs it registered.
    redirect_uris   TEXT    NOT NULL CHECK (json_valid(redirect_uris) AND json_type(redirect_uris) = 'array'),
    agent_client_id TEXT    REFERENCES agent_clients (id) ON DELETE SET NULL,
    created_at      INTEGER NOT NULL
) STRICT;
