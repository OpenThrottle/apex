-- Clarifying questions of a chat turn (plan 01a2344c: agents may always ask questions).
--
-- A question is a request of the same lifecycle as a tool-permission request: pending while the
-- agent waits, answered once, resolved as `cancel` or `interrupted` when nobody answers. So it is a
-- row of `chat_permission_requests`, told apart by `questions_json` (the questions asked; NULL for
-- a tool prompt). An answered question is decision `allow` with `answers_json` (question text to
-- answer); a declined or unanswered one is `deny` with none. Its chat events are
-- `questionAsked` / `questionAnswered`.

ALTER TABLE chat_permission_requests
    ADD COLUMN questions_json TEXT CHECK (questions_json IS NULL OR json_valid(questions_json));

ALTER TABLE chat_permission_requests
    ADD COLUMN answers_json TEXT CHECK (answers_json IS NULL OR json_valid(answers_json));
