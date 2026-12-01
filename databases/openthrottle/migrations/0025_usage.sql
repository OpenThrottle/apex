-- Agent usage (plan ed3dae8b): token counts and cost read from the agent CLIs' own local
-- transcripts (Claude Code, Codex), one row per model call. Only usage fields are stored, never
-- transcript text. Re-reading a transcript is a no-op: (provider, message_id) is unique.

CREATE TABLE usage_entries (
    id             INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    -- The agent CLI that made the call: `claude` or `codex`.
    provider       TEXT    NOT NULL CHECK (provider <> ''),
    session_id     TEXT    NOT NULL,
    -- The provider's id for the call; the dedupe key within a provider.
    message_id     TEXT    NOT NULL CHECK (message_id <> ''),
    model          TEXT    NOT NULL,
    at             INTEGER NOT NULL,
    input          INTEGER NOT NULL DEFAULT 0 CHECK (input >= 0),
    output         INTEGER NOT NULL DEFAULT 0 CHECK (output >= 0),
    cache_read     INTEGER NOT NULL DEFAULT 0 CHECK (cache_read >= 0),
    cache_write    INTEGER NOT NULL DEFAULT 0 CHECK (cache_write >= 0),
    reasoning      INTEGER NOT NULL DEFAULT 0 CHECK (reasoning >= 0),
    -- NULL when the model is not priced: such a call is counted as unpriced, never as $0.
    cost_usd       REAL    CHECK (cost_usd IS NULL OR cost_usd >= 0),
    -- 1 when cost_usd was estimated from the pricing table rather than reported by the CLI.
    cost_estimated INTEGER NOT NULL DEFAULT 0 CHECK (cost_estimated IN (0, 1)),
    UNIQUE (provider, message_id)
) STRICT;

-- The summary reads a time window, optionally for one provider.
CREATE INDEX usage_entries_at ON usage_entries (at, provider);

-- How far each transcript file has been read, so a scan reads only new bytes. A file that shrank
-- (rewritten) is read again from the start; the unique key above keeps that from double-counting.
CREATE TABLE usage_scan_cursors (
    path       TEXT    PRIMARY KEY NOT NULL,
    provider   TEXT    NOT NULL,
    size       INTEGER NOT NULL CHECK (size >= 0),
    mtime      INTEGER NOT NULL,
    read_offset INTEGER NOT NULL CHECK (read_offset >= 0),
    -- What the reader knew at read_offset (the session, the current model), as JSON, so a resumed
    -- read can attribute lines whose model was named earlier in the file.
    context    TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(context)),
    scanned_at INTEGER NOT NULL
) STRICT;
