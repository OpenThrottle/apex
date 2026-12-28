-- The Simlock pools otd leases devices from (alpha, plan 01a2a1bd), added on Settings › Devices. The agent
-- token of each is in the secret store (`devices/simlock/<address>`), never here.

CREATE TABLE device_pools (
    -- <host>[:<port>] of the gateway, always spoken to over HTTPS, as `devices.*` ids name it.
    address    TEXT    NOT NULL PRIMARY KEY CHECK (address <> ''),
    created_at INTEGER NOT NULL
) STRICT;
