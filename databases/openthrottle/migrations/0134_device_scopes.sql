-- What a paired device may do (OT plan 01a2a1cb, R5): a comma-separated list of the scopes
-- `read`, `operate`, `terminal` and `admin`. A device paired before this column existed had every
-- method, so its rows become Full.

ALTER TABLE devices ADD COLUMN scopes TEXT NOT NULL DEFAULT 'read,operate,terminal,admin';
