-- The pull request a chat's agent opened (plan 15cbc0a0): the URL
-- (`https://github.com/<owner>/<repo>/pull/<n>`) detected in a turn's stored events when the turn
-- settles. The latest turn that opens one replaces it; a turn that opens none leaves it. A fork
-- copies it, as it copies the source's turns. NULL for a chat that has opened no pull request, and
-- for every chat from before this migration.

ALTER TABLE chats ADD COLUMN pr_url TEXT;
