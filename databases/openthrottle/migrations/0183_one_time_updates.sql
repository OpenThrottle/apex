-- `one_time_updates`: a change to stored data that needs more than SQL (the agent drivers, say),
-- so otd makes it at a start. Its row says it was made, and it is never made again.
CREATE TABLE one_time_updates (
    name TEXT    NOT NULL PRIMARY KEY,
    at   INTEGER NOT NULL
);
