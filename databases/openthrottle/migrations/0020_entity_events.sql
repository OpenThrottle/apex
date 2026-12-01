-- Project and repository change events (ADR-25) share the durable `events` table, but `plan_id`
-- means "plan" and is indexed for replay by plan, so they get a column of their own: `entity_id`.
-- `plan_id` becomes nullable; a row names a plan, an entity, or both.
--
-- SQLite cannot drop NOT NULL in place, so `events` is rebuilt. Nothing references it and it
-- references nothing, so a plain create-copy-drop-rename is safe inside sqlx's transaction.

CREATE TABLE events_new (
    id        INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    kind      TEXT    NOT NULL,
    plan_id   TEXT,
    task_id   TEXT,
    -- A project's or repository's id (kinds 'project.*' and 'repository.*').
    entity_id TEXT,
    payload   TEXT    NOT NULL CHECK (json_valid(payload)),
    at        INTEGER NOT NULL,
    CHECK (plan_id IS NOT NULL OR entity_id IS NOT NULL)
) STRICT;

INSERT INTO events_new (id, kind, plan_id, task_id, payload, at)
SELECT id, kind, plan_id, task_id, payload, at FROM events;

-- Carry the AUTOINCREMENT high-water mark over, so an id pruned earlier is never reused.
DELETE FROM sqlite_sequence WHERE name = 'events_new';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'events_new', seq FROM sqlite_sequence WHERE name = 'events';

DROP TABLE events;
ALTER TABLE events_new RENAME TO events;

CREATE INDEX events_by_plan ON events (plan_id, id);
CREATE INDEX events_by_time ON events (at);
CREATE INDEX events_by_entity ON events (entity_id, id) WHERE entity_id IS NOT NULL;
