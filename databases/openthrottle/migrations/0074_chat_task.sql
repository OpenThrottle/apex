-- The OT task a delegated chat works (OT plan 01a25266, decision 7): `delegate_task` binds the
-- child chat it starts to a task. The task goes IN_PROGRESS when the child starts and COMPLETED
-- when one of the child's turns finishes cleanly. A chat with no row here is bound to nothing.
-- Deleting the chat or the task drops the binding.
CREATE TABLE chat_tasks (
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL
);
