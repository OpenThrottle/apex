-- Browser profiles (plan 01a27bad-f70c): several dedicated browser profiles, each its own folder
-- (cookies and storage), one of them the default. Only the name, the folder and which one is the
-- default are kept: otd never reads what is inside a profile.
--
-- `folder` is the profile's folder override, `~` unexpanded; NULL uses its default folder,
-- `~/.openthrottle/browser-profiles/<id>`. The profile from before profiles existed (`original`)
-- is the exception: its folder stays the global `browser.location` setting (default
-- `~/.openthrottle/browser`), so nothing moves and nobody loses a sign-in, and its `folder` is
-- always NULL.

CREATE TABLE browser_profiles (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    name       TEXT    NOT NULL CHECK (length(trim(name)) > 0),
    folder     TEXT    CHECK (folder IS NULL OR length(trim(folder)) > 0),
    is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    original   INTEGER NOT NULL DEFAULT 0 CHECK (original IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK (original = 0 OR folder IS NULL)
) STRICT;

-- At most one default, and at most one original profile.
CREATE UNIQUE INDEX browser_profiles_one_default ON browser_profiles (is_default) WHERE is_default = 1;
CREATE UNIQUE INDEX browser_profiles_one_original ON browser_profiles (original) WHERE original = 1;

-- The existing folder becomes the Default profile, unmoved: a random (version 4) UUID, as 0070
-- writes one.
INSERT INTO browser_profiles (id, name, folder, is_default, original, created_at, updated_at)
VALUES (
    lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4'
          || substr(hex(randomblob(2)), 2) || '-'
          || substr('89ab', 1 + (abs(random()) % 4), 1) || substr(hex(randomblob(2)), 2)
          || '-' || hex(randomblob(6))),
    'Default',
    NULL,
    1,
    1,
    CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER),
    CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)
);

-- The profile a thread's browser uses; NULL uses the default. Deleting the profile puts its
-- threads back on the default. Never moves `updated_at`.
ALTER TABLE chats ADD COLUMN browser_profile_id TEXT REFERENCES browser_profiles (id) ON DELETE SET NULL;
