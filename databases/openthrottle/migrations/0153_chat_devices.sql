-- `devices`: whether the thread's agent may use simulators, emulators and phones (plan 01a2a1bd;
-- `ot-mcp --devices`, `ot device`). Off by default: only the user turns it on, per thread, and it does
-- nothing while the setting `devices.agentsAllowed` is off. Never moves `updated_at`.
ALTER TABLE chats ADD COLUMN devices INTEGER NOT NULL DEFAULT 0 CHECK (devices IN (0, 1));
