-- The durable event log. A change and its event are written in one transaction, so a subscriber
-- that was offline (or lagged) replays what it missed with `WHERE id > <last seen id>`; the
-- in-process broadcast is only the live wake-up. No foreign keys: history outlives its rows, and
-- old events are pruned by age. `id` is AUTOINCREMENT so an id is never reused after a prune.

CREATE TABLE events (
    id      INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    kind    TEXT    NOT NULL,
    plan_id TEXT    NOT NULL,
    task_id TEXT,
    payload TEXT    NOT NULL CHECK (json_valid(payload)),
    at      INTEGER NOT NULL
) STRICT;

-- "Events for a plan after id N".
CREATE INDEX events_by_plan ON events (plan_id, id);
-- Pruning by age.
CREATE INDEX events_by_time ON events (at);
