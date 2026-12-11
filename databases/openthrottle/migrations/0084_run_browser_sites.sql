-- The sites a run's browser was held to (plan 01a2631d), one host per line, on the `browser` row of
-- the MCP servers the run recorded. NULL for every other server.
ALTER TABLE run_mcp_servers ADD COLUMN sites TEXT;
