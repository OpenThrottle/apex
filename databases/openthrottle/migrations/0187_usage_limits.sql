-- How much of each subscription is left, as its agent CLI last reported it (plan 01a2d21c). One row per
-- account. A failed read sets `failure` and `asked_at` and leaves the last good reading, with its
-- `read_at`, as it was. Only what is named here is kept of a CLI's answer.
CREATE TABLE usage_limits (
    account_id              TEXT    PRIMARY KEY NOT NULL REFERENCES agent_accounts (id) ON DELETE CASCADE,
    asked_at                INTEGER NOT NULL,
    -- Why the last read failed; NULL when it did not.
    failure                 TEXT,
    read_at                 INTEGER,
    -- A JSON list of ot_domain's LimitWindow.
    windows                 TEXT    CHECK (windows IS NULL OR json_valid(windows)),
    reset_credits           INTEGER,
    reset_credits_expire_at INTEGER,
    CHECK ((read_at IS NULL) = (windows IS NULL)),
    CHECK (read_at IS NOT NULL OR failure IS NOT NULL)
) STRICT;
