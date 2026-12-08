-- The access cap of delegated loops and chains (OT plan 01a25266, decision 11).
--
-- access_cap   the most a delegated loop's (or a delegated chain's loops') agents may do: the
--              parent loop's access when it delegated, as a chat access mode (`supervised`,
--              `autoAcceptEdits`, `fullAccess`). An attempt's permission is its plan's run config
--              `permissionMode` lowered to it. NULL for a user's loop or chain: no cap.
ALTER TABLE loops ADD COLUMN access_cap TEXT
    CHECK (access_cap IN ('supervised', 'autoAcceptEdits', 'fullAccess'));
ALTER TABLE chains ADD COLUMN access_cap TEXT
    CHECK (access_cap IN ('supervised', 'autoAcceptEdits', 'fullAccess'));
