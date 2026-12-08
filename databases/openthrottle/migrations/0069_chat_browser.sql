-- `browser`: whether the thread has the browser toolset (`ot-mcp --browser`, the dedicated browser
-- profile). Off by default: only the user turns it on, per thread. Never moves `updated_at`.
ALTER TABLE chats ADD COLUMN browser INTEGER NOT NULL DEFAULT 0 CHECK (browser IN (0, 1));
