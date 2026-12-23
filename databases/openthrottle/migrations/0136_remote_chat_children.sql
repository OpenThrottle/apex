-- Chats a parent delegated to a linked machine (OT plan 01a2a1cb, R11): the parent, the machine's
-- name and the chat's id on that machine. The child itself lives in the other daemon.

CREATE TABLE remote_chat_children (
    parent_chat_id TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    machine        TEXT    NOT NULL,
    remote_chat_id TEXT    NOT NULL,
    title          TEXT    NOT NULL,
    created_at     INTEGER NOT NULL,
    PRIMARY KEY (parent_chat_id, machine, remote_chat_id)
);
