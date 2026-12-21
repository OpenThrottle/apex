-- What is typed in a composer and not sent (plan 01a29437, decision 3): one row per thread, and
-- one per place a new thread is written (a plan's chat dock, or none for the Chats tab). `key` is
-- `chat:<id>`, `plan:<id>` or `new`; `chat_id` and `plan_id` only let a row go with its owner.
-- `items` is the JSON array of the draft's chips: `{attachmentId, page}`. An attachment named
-- here is not deleted as unsent.

CREATE TABLE composer_drafts (
    key        TEXT PRIMARY KEY NOT NULL,
    chat_id    TEXT REFERENCES chats (id) ON DELETE CASCADE,
    plan_id    TEXT REFERENCES plans (id) ON DELETE CASCADE,
    text       TEXT NOT NULL,
    items      TEXT NOT NULL CHECK (json_valid(items)),
    updated_at INTEGER NOT NULL
);
