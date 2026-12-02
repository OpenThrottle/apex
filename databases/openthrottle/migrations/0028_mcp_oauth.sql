-- OAuth sign-in for MCP servers (OT plan c95247a4): how each instance authenticates.
--
-- `auth_json` is an `McpAuth`: `{"kind":"static"}` (the transport's own secrets, every existing
-- row) or `{"kind":"oauth", ...}` with only non-secret state: the user's own client id and the
-- masked hint of its secret, whether the instance is connected or needs sign-in, the access
-- token's expiry, and the endpoints the last sign-in discovered. Access and refresh tokens and
-- client secrets are never stored here: they are in the daemon's secret store (the macOS Keychain)
-- under `mcp/<instance id>/oauth:<access_token|refresh_token|client_secret>`.

ALTER TABLE mcp_instances
    ADD COLUMN auth_json TEXT NOT NULL DEFAULT '{"kind":"static"}' CHECK (json_valid(auth_json));
