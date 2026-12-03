-- One chat per plan, shared by the plan screen and all its task screens: the plan a chat belongs
-- to. NULL for every chat that is not a plan's. Deleting a plan for good leaves its chat as an
-- ordinary one.

ALTER TABLE chats ADD COLUMN plan_id TEXT REFERENCES plans (id) ON DELETE SET NULL;

-- A plan's chats, newest first (the lookup behind `chat.forPlan`).
CREATE INDEX chats_by_plan ON chats (plan_id, created_at DESC, id DESC)
    WHERE plan_id IS NOT NULL;
