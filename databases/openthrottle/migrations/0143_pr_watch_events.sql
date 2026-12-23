-- Watching a pull request for activity (OT plan 01a2a1b0): a check that newly failed, a review or
-- comment from someone else, a new conflict.
--
-- `pr_watch_events`: one row per distinct event seen on a watched pull request, so each is acted on
-- once. `subject` is `chat:<chat id>:<url>` or `run:<run id>`; `key` names the event (the check
-- and the head it failed on, the review's id, the head a conflict is on); `kind` is `check`,
-- `review` or `conflict`. `silent` marks what was already there when the watch first looked (the
-- `baseline` row of the subject), which is not news. `woke` is whether it sent the thread a
-- message.
--
-- `chat_pr_wake_off`: a thread whose "Wake on PR activity" switch is off. No row means on.

CREATE TABLE pr_watch_events (
    subject TEXT    NOT NULL,
    key     TEXT    NOT NULL,
    kind    TEXT    NOT NULL,
    silent  INTEGER NOT NULL DEFAULT 0 CHECK (silent IN (0, 1)),
    woke    INTEGER NOT NULL DEFAULT 0 CHECK (woke IN (0, 1)),
    at      INTEGER NOT NULL,
    PRIMARY KEY (subject, key)
);

CREATE TABLE chat_pr_wake_off (
    chat_id TEXT PRIMARY KEY NOT NULL REFERENCES chats (id) ON DELETE CASCADE
);
