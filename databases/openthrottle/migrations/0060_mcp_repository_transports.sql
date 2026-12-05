-- A repository's own transport for a global MCP server (OT plan 01a23a7f): the same instance (its
-- name, allowed tools, OAuth sign-in and saved secrets), run differently for every checkout of one
-- repository. Resolution stays global → repository: enablement decides whether a run gets the
-- server, then this row, when there is one, decides how it runs.
--
-- Like `mcp_instances.transport_json`, no secret value is stored here: a secret field is a marker
-- with a masked hint, and only the global transport's secret fields may appear, so the value is
-- the one saved for the instance (`mcp/<instance id>/<field>`).

CREATE TABLE mcp_repository_transports (
    instance_id    TEXT    NOT NULL REFERENCES mcp_instances (id) ON DELETE CASCADE,
    repository_id  TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    transport_json TEXT    NOT NULL CHECK (json_valid(transport_json)),
    updated_at     INTEGER NOT NULL,
    PRIMARY KEY (instance_id, repository_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX mcp_repository_transports_repository ON mcp_repository_transports (repository_id);

-- Whose transport a run used for each server it recorded: the instance's own, or its
-- repository's override.
ALTER TABLE run_mcp_servers ADD COLUMN transport_scope TEXT NOT NULL DEFAULT 'global'
    CHECK (transport_scope IN ('global', 'repository'));
