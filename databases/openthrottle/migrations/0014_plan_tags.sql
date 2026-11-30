-- Plan tags, v1's `plan_tags` minus what the core loop does not use (the surrogate id, model
-- confidence, updated_at; task tags, the tag vocabulary and tag-action rules are out of scope).
-- One row per (plan, tag). `dimension` and `source` keep v1's values so imported tags round-trip:
-- v1 denormalizes the dimension from the caller's vocabulary, apex has none and defaults it to
-- 'domain'; `source` is the writing identity (human > agent > server-llm). `ot import v1`
-- (ADR-18) replaces the tags of each plan it imports and never touches any other plan's.

CREATE TABLE plan_tags (
    plan_id    TEXT    NOT NULL REFERENCES plans (id) ON DELETE CASCADE,
    tag        TEXT    NOT NULL CHECK (
                   length(tag) > 0
                   AND tag NOT GLOB '*[^a-z0-9-]*'
                   AND tag NOT GLOB '-*'
                   AND tag NOT GLOB '*-'
                   AND tag NOT GLOB '*--*'),
    dimension  TEXT    NOT NULL CHECK (dimension IN ('domain', 'phase')),
    source     TEXT    NOT NULL CHECK (source IN ('human', 'agent', 'server-llm')),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (plan_id, tag)
) STRICT, WITHOUT ROWID;
