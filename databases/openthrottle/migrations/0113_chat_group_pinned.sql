-- A pinned group (plan 01a29439, task 3): pinned groups sort before the others, and `sort_order`
-- orders within each part.
ALTER TABLE chat_groups ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
