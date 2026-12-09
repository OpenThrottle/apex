-- Skill usage (plan 01a25698): agent skill calls and the outcomes skills report, both read from
-- the agent CLIs' own transcripts by the `usage_scan` job. Name only: never the skill's arguments
-- or the working folder's path. Re-reading a transcript is a no-op: each call and each outcome is
-- unique per agent.

CREATE TABLE skill_calls (
    id         INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    -- The agent CLI: `claude` or `codex`.
    agent      TEXT    NOT NULL CHECK (agent <> ''),
    -- The transcript's id for the call (a tool use id, a line id); the dedupe key within an agent.
    call_key   TEXT    NOT NULL CHECK (call_key <> ''),
    -- The session, the parent's for a call inside a subagent.
    session_id TEXT    NOT NULL,
    skill      TEXT    NOT NULL CHECK (skill <> ''),
    -- How it was called: the agent's tool, a typed command, or inside a subagent.
    call_path  TEXT    NOT NULL CHECK (call_path IN ('tool', 'command', 'subagent')),
    -- The session's git remote in its canonical https form, and its branch.
    remote     TEXT,
    branch     TEXT,
    called_at  INTEGER NOT NULL,
    -- The latest outcome reported for this call (see skill_outcomes); NULL for none.
    outcome    TEXT    CHECK (outcome IS NULL OR outcome IN ('success', 'error', 'abandoned')),
    outcome_at INTEGER,
    CHECK ((outcome IS NULL) = (outcome_at IS NULL)),
    UNIQUE (agent, call_key)
) STRICT;

-- `usage.skills` reads a time window, optionally for one agent.
CREATE INDEX skill_calls_called_at ON skill_calls (called_at, agent);
-- Outcomes are tied to the latest call of the skill in the session.
CREATE INDEX skill_calls_session ON skill_calls (agent, session_id, skill, called_at);

-- Every outcome a skill reported, kept apart from the calls so one read before its call (another
-- file of the session, a later scan) still finds it. skill_calls.outcome is derived from these.
CREATE TABLE skill_outcomes (
    id          INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    agent       TEXT    NOT NULL CHECK (agent <> ''),
    -- The transcript's id for the command that reported it; the dedupe key within an agent.
    outcome_key TEXT    NOT NULL CHECK (outcome_key <> ''),
    session_id  TEXT    NOT NULL,
    skill       TEXT    NOT NULL CHECK (skill <> ''),
    outcome     TEXT    NOT NULL CHECK (outcome IN ('success', 'error', 'abandoned')),
    at          INTEGER NOT NULL,
    UNIQUE (agent, outcome_key)
) STRICT;

CREATE INDEX skill_outcomes_session ON skill_outcomes (agent, session_id, skill, at);

-- Read every transcript again from the start, once: the first scan with skill usage is its
-- backfill. Usage entries already stored are skipped by their unique key.
DELETE FROM usage_scan_cursors;
