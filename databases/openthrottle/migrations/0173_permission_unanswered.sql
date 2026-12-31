-- `decided_by` gains `unanswered`: nobody answered a scheduled run's request in time, so otd refused
-- it. The CHECK only gets looser, so its text is widened in place as 0116 did, and no row changes.
PRAGMA writable_schema = ON;

UPDATE sqlite_master
SET sql = replace(sql, '''schedule'', ''repositoryRule''))', '''schedule'', ''repositoryRule'', ''unanswered''))')
WHERE type = 'table' AND name = 'chat_permission_requests';

PRAGMA writable_schema = RESET;

-- Other connections see the changed schema cookie through this throwaway table.
CREATE TABLE schema_reload_marker (x INTEGER) STRICT;
DROP TABLE schema_reload_marker;
