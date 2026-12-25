-- otd's end of the webhook relay (plan 01a2a1b8, W4 to W6): the account it registered, the deliveries
-- it pulled and wrote down before acknowledging them, and which senders need a new URL.

-- The one relay account this otd holds: the hash of its Ed25519 key and the relay it registered on.
-- The key itself is in the Keychain. `expired_seen` and `dropped_seen` are the relay's cumulative
-- counts as of the last pull; what grew since is a gap, kept in `gap_*` until the user dismisses it.
CREATE TABLE webhook_relay_account (
    id            INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    account       TEXT    NOT NULL,
    url           TEXT    NOT NULL,
    registered_at INTEGER NOT NULL,
    last_pull_at  INTEGER,
    expired_seen  INTEGER NOT NULL DEFAULT 0,
    dropped_seen  INTEGER NOT NULL DEFAULT 0,
    gap_expired   INTEGER NOT NULL DEFAULT 0,
    gap_dropped   INTEGER NOT NULL DEFAULT 0,
    gap_at        INTEGER
) STRICT;

-- A pulled delivery, decrypted, written before the relay is told to drop its copy. The key is the
-- relay's: a pull repeated after a lost acknowledgement inserts nothing the second time, so the
-- intake pipeline sees each delivery once. `handled_at` is set by the intake that consumes it.
CREATE TABLE webhook_inbox (
    relay_url         TEXT    NOT NULL,
    account           TEXT    NOT NULL,
    relay_delivery_id INTEGER NOT NULL,
    token_hash        TEXT    NOT NULL,
    received_at       INTEGER NOT NULL,
    status            TEXT    NOT NULL CHECK (status IN ('accepted', 'tooLarge', 'rateLimited')),
    size              INTEGER NOT NULL,
    -- The SealedRequest as JSON: method, headers, base64 body.
    request           BLOB    NOT NULL,
    created_at        INTEGER NOT NULL,
    handled_at        INTEGER,
    PRIMARY KEY (relay_url, account, relay_delivery_id)
) STRICT;

CREATE INDEX webhook_inbox_unhandled ON webhook_inbox (created_at) WHERE handled_at IS NULL;

-- A re-registered otd gives every webhook schedule a new URL and secret: the sender must be updated
-- until the user dismisses the notice.
ALTER TABLE schedule_webhooks
    ADD COLUMN sender_update_needed INTEGER NOT NULL DEFAULT 0 CHECK (sender_update_needed IN (0, 1));
