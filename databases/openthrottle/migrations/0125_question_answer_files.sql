-- Files attached to a question's answer (plan 01a29437). Such an attachment belongs to its turn,
-- so it is kept, but it is not one the turn's prompt sent: `answer_request_id` tells them apart.
-- The request keeps each question's files, as the transcript shows them.

ALTER TABLE attachments ADD COLUMN answer_request_id TEXT;
ALTER TABLE chat_permission_requests ADD COLUMN answer_files_json TEXT;
