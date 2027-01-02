-- What the user said about reading an agent's usage (plan 01a2d21c): its history (the transcripts) and
-- its subscription limits. One row per agent and kind; no row means the user was not asked yet, and
-- nothing is read. Turning one off deletes nothing that was read before.
CREATE TABLE usage_consent (
    agent      TEXT    NOT NULL CHECK (agent <> ''),
    kind       TEXT    NOT NULL CHECK (kind IN ('history', 'limits')),
    allowed    INTEGER NOT NULL CHECK (allowed IN (0, 1)),
    decided_at INTEGER NOT NULL,
    PRIMARY KEY (agent, kind)
) STRICT, WITHOUT ROWID;

-- An agent whose history was read before this existed stays on, so nobody's Usage page goes stale.
INSERT INTO usage_consent (agent, kind, allowed, decided_at)
SELECT DISTINCT provider, 'history', 1, unixepoch() * 1000 FROM usage_entries;
