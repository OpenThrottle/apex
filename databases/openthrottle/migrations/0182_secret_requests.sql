-- A secret an agent asked its user for (plan 01a2c5bb) is a request of a turn, like a tool prompt or a
-- question. Neither column ever holds the value.
-- What was asked: {name, reason, destination}. Null for a tool prompt and a question.
ALTER TABLE chat_permission_requests ADD COLUMN secret_json TEXT;
-- The chat_secret_files row the value went to, when it went to a file.
ALTER TABLE chat_permission_requests ADD COLUMN secret_file_id TEXT;
