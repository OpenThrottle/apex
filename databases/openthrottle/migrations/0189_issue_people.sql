-- The people a repository's issues can be assigned to, as its tracker last listed them, so the pickers have
-- them at once after a restart. `tracker` says which tracker, team and project they are of: a list read for
-- another one is not used. Deleted when a tracker login or binding changes.
CREATE TABLE issue_people (
    repository_id TEXT    NOT NULL PRIMARY KEY REFERENCES repositories (id) ON DELETE CASCADE,
    tracker       TEXT    NOT NULL,
    people        TEXT    NOT NULL,
    read_at       INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
