-- The Welcome page (plan 01a2a1c2) is for a new data folder: one that already has work in it
-- never sees it by itself.
INSERT OR IGNORE INTO settings (scope, key, value_json, updated_at)
SELECT 'global', 'app.welcomeDone', 'true', 0
WHERE EXISTS (SELECT 1 FROM repositories)
   OR EXISTS (SELECT 1 FROM projects)
   OR EXISTS (SELECT 1 FROM plans)
   OR EXISTS (SELECT 1 FROM chats);
