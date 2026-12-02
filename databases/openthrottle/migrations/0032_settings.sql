-- Scoped settings: one row per (scope, key). `scope` is 'global' or a repository id; no row means
-- "inherit" (repository -> global -> built-in default, resolved in `ot-domain`). The value is JSON,
-- validated against the key's type before it is written.
--
-- `scope` holds either a literal or a repository id, so a foreign key cannot express the link:
-- a trigger drops a repository's overrides when the repository is deleted.

CREATE TABLE settings (
    scope      TEXT    NOT NULL,
    key        TEXT    NOT NULL,
    value_json TEXT    NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (scope, key)
) STRICT;

CREATE TRIGGER settings_drop_with_repository
AFTER DELETE ON repositories
BEGIN
    DELETE FROM settings WHERE scope = old.id;
END;
