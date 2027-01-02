-- HTTP endpoints of the user's that report quotas (plan 01a2d21c), and what each last answered. The
-- bearer token is in the secret store under `token_ref`; only its masked hint is here. A failed try sets
-- `failure` and `asked_at` and leaves the last good answer, with its `read_at`, as it was.
CREATE TABLE usage_sources (
    id         TEXT    PRIMARY KEY NOT NULL,
    label      TEXT    NOT NULL CHECK (label <> ''),
    url        TEXT    NOT NULL CHECK (url <> ''),
    token_ref  TEXT,
    token_hint TEXT,
    created_at INTEGER NOT NULL,
    -- Goes up with each edit: an answer to an older one is not kept.
    revision   INTEGER NOT NULL DEFAULT 0,
    asked_at   INTEGER,
    failure    TEXT,
    read_at    INTEGER,
    -- A JSON list of ot_domain's SourceAccount.
    accounts   TEXT    CHECK (accounts IS NULL OR json_valid(accounts)),
    CHECK ((token_ref IS NULL) = (token_hint IS NULL)),
    CHECK ((read_at IS NULL) = (accounts IS NULL)),
    CHECK (failure IS NULL OR asked_at IS NOT NULL)
) STRICT;
