-- The files the user saved through `chat.files.write` since the thread's last turn started (plan
-- 01a29eaa, decision 12). The next turn start takes the rows and tells the agent, once, whatever
-- its driver.
CREATE TABLE chat_user_edits (
    chat_id     TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    checkout_id TEXT    NOT NULL,
    path        TEXT    NOT NULL,
    edited_at   INTEGER NOT NULL,
    PRIMARY KEY (chat_id, checkout_id, path)
) STRICT;
