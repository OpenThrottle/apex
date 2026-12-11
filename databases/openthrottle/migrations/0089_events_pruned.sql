-- How far status events were pruned (plan 01a22f2f): one row, the highest event id ever deleted.
-- `task.subscribeStatus` refuses a `since` below it, since the events after such a cursor are
-- partly gone. No row means nothing was pruned yet.
CREATE TABLE events_pruned (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    through INTEGER NOT NULL
) STRICT;
