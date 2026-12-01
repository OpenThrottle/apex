-- Agent accounts: which agent-CLI login (a subscription or an API key) a chat turn or a plan-run
-- task session was billed to. One row per (provider, external_account_id), mirroring v1's
-- `agent_accounts` (without its user: apex is single-user). The account is stamped when the turn
-- or session starts, never resolved at read time, because a user can log out and back in.
-- Nothing here is a credential: only what each CLI reports about itself (an email is stored on
-- purpose, since who is spending, on which plan, is the point). A turn or session whose login
-- could not be told keeps NULL.

CREATE TABLE agent_accounts (
    id                  TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    -- The driver id: claude, codex, antigravity.
    provider            TEXT    NOT NULL,
    -- Stable per login: `<orgId>:<email>` for Claude, the account id for Codex, the email for
    -- Antigravity, 'api_key' for a key.
    external_account_id TEXT    NOT NULL,
    credential_kind     TEXT    NOT NULL DEFAULT 'unknown' CHECK (credential_kind IN (
                            'subscription', 'api_key', 'unknown')),
    email               TEXT,
    org_id              TEXT,
    org_name            TEXT,
    plan                TEXT,
    first_seen_at       INTEGER NOT NULL,
    last_seen_at        INTEGER NOT NULL,
    UNIQUE (provider, external_account_id)
) STRICT;

-- ON DELETE SET NULL: usage history survives an account row being removed.
ALTER TABLE chat_turns
    ADD COLUMN agent_account_id TEXT REFERENCES agent_accounts (id) ON DELETE SET NULL;
ALTER TABLE work_sessions
    ADD COLUMN agent_account_id TEXT REFERENCES agent_accounts (id) ON DELETE SET NULL;

CREATE INDEX chat_turns_by_account ON chat_turns (agent_account_id)
    WHERE agent_account_id IS NOT NULL;
CREATE INDEX work_sessions_by_account ON work_sessions (agent_account_id)
    WHERE agent_account_id IS NOT NULL;
