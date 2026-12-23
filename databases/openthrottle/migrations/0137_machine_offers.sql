-- Which linked machines were offered to which paired device, and what it answered (OT plan
-- 01a2a1cb, R3). A machine with no row for a device is still on offer to it.

CREATE TABLE machine_offers (
    device_id  TEXT NOT NULL,
    machine_id TEXT NOT NULL,
    accepted   INTEGER NOT NULL,
    decided_at INTEGER NOT NULL,
    PRIMARY KEY (device_id, machine_id)
);
