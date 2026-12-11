-- One skill's calls per day and its recent calls (plan 01a256a6), and what each call links to.

-- `usage.skill` and `usage.skillCalls` read one skill's calls, newest first.
CREATE INDEX skill_calls_skill ON skill_calls (skill, called_at DESC, id DESC);

-- A call's session to the chat it belongs to.
CREATE INDEX chat_sessions_by_session ON chat_sessions (session_id) WHERE session_id IS NOT NULL;

-- The agent sessions a plan run's loop started, by the agent CLI's own session id, so a transcript
-- leads back to its run. Runs from before this have none.
CREATE TABLE run_agent_sessions (
    run_id     TEXT    NOT NULL REFERENCES plan_runs (id) ON DELETE CASCADE,
    session_id TEXT    NOT NULL CHECK (session_id <> ''),
    started_at INTEGER NOT NULL,
    PRIMARY KEY (run_id, session_id)
) STRICT;

CREATE INDEX run_agent_sessions_by_session ON run_agent_sessions (session_id, started_at DESC);
