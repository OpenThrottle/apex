-- A folder on Windows is stored as `C:/code/apex` (plan 01a291c5): with `/`, so a path splits and
-- compares the same way on every system. Three CHECKs took only a path that starts with `/`.
--
-- This only widens those CHECKs: no row changes, and every row that passed still does. SQLite has no
-- ALTER for a CHECK, and rebuilding `repository_checkouts` would mean making every trigger and view
-- that names it again, so the stored text of the three tables is edited instead: the procedure
-- https://www.sqlite.org/lang_altertable.html#otheralter gives for a change like this one.

PRAGMA writable_schema = ON;

UPDATE sqlite_schema
SET sql = replace(
    sql,
    'CHECK (substr(path, 1, 1) = ''/'' AND length(path) > 1)',
    'CHECK (substr(path, 1, 1) = ''/'' AND length(path) > 1 OR path GLOB ''[A-Z]:/?*'')')
WHERE type = 'table' AND name IN ('repository_checkouts', 'project_folders');

-- A screenshot's path is kept as otd wrote it, so its separators are the system's own.
UPDATE sqlite_schema
SET sql = replace(
    sql,
    'CHECK (path IS NULL OR substr(path, 1, 1) = ''/'')',
    'CHECK (path IS NULL OR substr(path, 1, 1) = ''/'' OR path GLOB ''[A-Za-z]:[/\]?*''
                          OR path GLOB ''\\?*'')')
WHERE type = 'table' AND name = 'work_artifacts';

-- Reads the edited text back, and turns the editing off.
PRAGMA writable_schema = RESET;

-- Making and dropping a table tells every other connection that the schema changed.
CREATE TABLE _schema_changed (edited INTEGER NOT NULL CHECK (edited = 3));
INSERT INTO _schema_changed
SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND instr(sql, 'path GLOB ''[A-Z') > 0;
DROP TABLE _schema_changed;
