-- When a usage-limited thread resumes by itself (plan 01a29ab9, decision 7): the daemon sends the
-- resume text as a new turn at this time, once, and clears it. Any send, an archive or a delete
-- clears it first; null when no resume is pending.
ALTER TABLE chats ADD COLUMN resume_at INTEGER;

CREATE INDEX chats_resume_at ON chats (resume_at) WHERE resume_at IS NOT NULL;
