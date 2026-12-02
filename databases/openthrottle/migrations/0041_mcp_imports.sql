-- MCP servers imported from a repository's own config files (OT plan 01a23052): `.mcp.json`,
-- `.cursor/mcp.json` or `.vscode/mcp.json` in its primary checkout. One row per import, so a scan
-- can flag a file whose content changed since its latest one.
--
-- No secret value is stored here. `sha256` is the digest of the whole file as it was imported, and
-- `instance_names_json` lists the names of the instances that import created (a rename or removal
-- since then does not change it).

CREATE TABLE mcp_imports (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    repository_id       TEXT    NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    -- Relative to the checkout's root, e.g. `.mcp.json`.
    source_path         TEXT    NOT NULL CHECK (length(source_path) > 0),
    -- Lower-case hex, 64 characters.
    sha256              TEXT    NOT NULL CHECK (length(sha256) = 64),
    imported_at         INTEGER NOT NULL,
    instance_names_json TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(instance_names_json))
) STRICT;

CREATE INDEX mcp_imports_latest ON mcp_imports (repository_id, source_path, imported_at);
