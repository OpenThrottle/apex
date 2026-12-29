-- The price table the stored usage was last checked against (plan 01a2c09a). When the shipped table
-- differs, the usage scan reads transcripts again for the calls it can now price, then records the
-- new fingerprint here. At most one row; none before the first check.

CREATE TABLE usage_pricing (
    id          INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    fingerprint TEXT    NOT NULL CHECK (fingerprint <> ''),
    checked_at  INTEGER NOT NULL
) STRICT;
