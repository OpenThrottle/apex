-- Third-party MCP servers (OT plan c95247a4): named instances, where each is enabled, and which
-- ones each run got.
--
-- No secret value is stored here. `transport_json` is an `McpTransport`: a secret env var or header
-- is a `{"kind":"secret"}` marker carrying only a masked hint once a value is saved; the value is in
-- the daemon's secret store (the macOS Keychain) under `mcp/<instance id>/<field>`.

CREATE TABLE mcp_instances (
    id                 TEXT    PRIMARY KEY NOT NULL,
    -- A slug, and the key the server's tools appear under (`mcp__<name>__*`).
    name               TEXT    NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 48),
    -- The catalog preset it was made from; NULL for a custom instance.
    preset_key         TEXT    CHECK (preset_key IS NULL OR length(preset_key) > 0),
    transport_json     TEXT    NOT NULL CHECK (json_valid(transport_json)),
    -- `["*"]`, or tool names without the `mcp__<name>__` prefix.
    allowed_tools_json TEXT    NOT NULL DEFAULT '["*"]' CHECK (json_valid(allowed_tools_json)),
    -- The built-in OpenThrottle instance: disable-only, never removed or renamed.
    builtin            INTEGER NOT NULL DEFAULT 0 CHECK (builtin IN (0, 1)),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
) STRICT;

-- At most one built-in instance.
CREATE UNIQUE INDEX mcp_instances_one_builtin ON mcp_instances ((1)) WHERE builtin = 1;

-- Where an instance is on or off. `repository_id` NULL is the global row; a repository row
-- overrides it for every checkout of that repository. A run's set is the global set, plus what its
-- repository turns on, minus what it turns off. Deleting a repository deletes its rows; archiving
-- one keeps them.
CREATE TABLE mcp_enablements (
    id            INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    instance_id   TEXT    NOT NULL REFERENCES mcp_instances (id) ON DELETE CASCADE,
    repository_id TEXT    REFERENCES repositories (id) ON DELETE CASCADE,
    enabled       INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX mcp_enablements_by_repository
    ON mcp_enablements (instance_id, repository_id) WHERE repository_id IS NOT NULL;
CREATE UNIQUE INDEX mcp_enablements_one_global
    ON mcp_enablements (instance_id) WHERE repository_id IS NULL;
CREATE INDEX mcp_enablements_repository ON mcp_enablements (repository_id)
    WHERE repository_id IS NOT NULL;

-- The MCP servers a run was given, by name, and the enabled ones it was not (with why), like
-- `run_skills`. The name is kept as text so the record survives a rename or removal.
CREATE TABLE run_mcp_servers (
    run_id      TEXT    NOT NULL REFERENCES plan_runs (id) ON DELETE CASCADE,
    name        TEXT    NOT NULL CHECK (name <> ''),
    included    INTEGER NOT NULL CHECK (included IN (0, 1)),
    -- Why it was left out; NULL when included.
    skip_reason TEXT,
    PRIMARY KEY (run_id, name),
    CHECK ((included = 1) = (skip_reason IS NULL))
) STRICT, WITHOUT ROWID;

-- The built-in OpenThrottle instance, on globally. The daemon resolves `ot-mcp` to its sibling
-- binary and adds the token at run time.
INSERT INTO mcp_instances (id, name, preset_key, transport_json, allowed_tools_json, builtin,
                           created_at, updated_at)
VALUES ('019ae0c0-0000-7000-8000-000000000001', 'openthrottle', NULL,
        '{"kind":"stdio","command":"ot-mcp","args":[],"env":{}}', '["*"]', 1,
        CAST(unixepoch('subsec') * 1000 AS INTEGER), CAST(unixepoch('subsec') * 1000 AS INTEGER));

INSERT INTO mcp_enablements (instance_id, repository_id, enabled, updated_at)
VALUES ('019ae0c0-0000-7000-8000-000000000001', NULL, 1,
        CAST(unixepoch('subsec') * 1000 AS INTEGER));
