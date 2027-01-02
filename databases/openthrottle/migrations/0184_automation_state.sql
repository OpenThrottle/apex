-- What an automation's scripts keep from one run to the next (`ot state`, plan 01a2cfe3, B4 and B5). Stored
-- as it is, so not for secrets. Deleted with its automation, which is a soft delete, so by hand.
CREATE TABLE automation_state (
    automation_id TEXT    NOT NULL REFERENCES automations (id) ON DELETE CASCADE,
    key           TEXT    NOT NULL,
    value         TEXT    NOT NULL,
    updated_at    INTEGER NOT NULL,
    PRIMARY KEY (automation_id, key)
) STRICT, WITHOUT ROWID;
