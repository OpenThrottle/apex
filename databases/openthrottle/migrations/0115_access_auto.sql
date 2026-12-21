-- `auto`: a fourth chat access mode, between `autoAcceptEdits` and `fullAccess` (OT plan
-- 01a29438, decision P1, extending ADR-24). It is the agent's own review approving routine actions.
--
-- SQLite cannot alter a CHECK, and `chats` is the parent of a dozen tables (a rebuild with foreign
-- keys on would cascade away their rows), so the CHECK text of each table that stores an access mode
-- is widened in place, which SQLite's own guide allows for a constraint that only gets looser. No
-- row changes: every stored mode stays valid. RESET reloads the schema on the connection that ran this.
--   chats.access, chat_turns.access (0017), schedules.access (0024),
--   loops.access_cap and chains.access_cap (0073).

PRAGMA writable_schema = ON;

UPDATE sqlite_master
SET sql = replace(sql, '''autoAcceptEdits'', ''fullAccess''', '''autoAcceptEdits'', ''auto'', ''fullAccess''')
WHERE type = 'table'
  AND name IN ('chats', 'chat_turns', 'schedules', 'loops', 'chains')
  AND sql LIKE '%''autoAcceptEdits'', ''fullAccess''%';

PRAGMA writable_schema = RESET;

-- Other connections see the changed schema cookie through this throwaway table.
CREATE TABLE schema_reload_marker (x INTEGER) STRICT;
DROP TABLE schema_reload_marker;
