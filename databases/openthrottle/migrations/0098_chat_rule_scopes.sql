-- "Always allow" picks a scope (plan threads-chat-ui-revamp): a rule may now also be a `prefix`
-- (a simple command starting with given words), a `folder` (any clean path under it) or a `site`
-- (any https URL of one host), besides `command`, `exactCommand`, `target` and `input`
-- (`ot_domain::RuleKind`). SQLite cannot alter a CHECK, so `chat_rules` is rebuilt; nothing
-- refers to it, so the copy keeps every row and id as it was.

CREATE TABLE chat_rules_new (
    id         TEXT    PRIMARY KEY NOT NULL CHECK (length(id) = 36),
    chat_id    TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    tool       TEXT    NOT NULL CHECK (length(tool) > 0),
    kind       TEXT    NOT NULL CHECK (kind IN (
        'command', 'exactCommand', 'target', 'input', 'prefix', 'folder', 'site'
    )),
    value      TEXT    NOT NULL CHECK (length(value) > 0),
    created_at INTEGER NOT NULL,
    -- Allowing the same thing twice is one rule.
    UNIQUE (chat_id, tool, kind, value)
) STRICT;

INSERT INTO chat_rules_new (id, chat_id, tool, kind, value, created_at)
SELECT id, chat_id, tool, kind, value, created_at FROM chat_rules;

DROP TABLE chat_rules;
ALTER TABLE chat_rules_new RENAME TO chat_rules;

CREATE INDEX chat_rules_chat ON chat_rules (chat_id, created_at);
