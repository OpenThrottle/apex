-- "Looked at" marks on a thread's changed files, and the To review state they feed (plan
-- threads-ux-round).
--
-- `chat_review_files` is what the daemon last saw a thread change: one row per changed file of a
-- checkout (the merge-base diff `chat.changes` answers by default), with a fingerprint of the file's
-- diff. Git computes a diff at read time, so SQL cannot derive "has unreviewed changes" alone; the
-- daemon refreshes this snapshot when a turn ends and whenever the changes are read.
--
-- `chat_file_marks` is the user's "looked at" mark, stored with the fingerprint of the diff they
-- looked at. A mark whose fingerprint differs from the file's current one is stale: the file
-- changed again, so it counts as not looked at (and is pruned when the snapshot next drops it).
CREATE TABLE chat_review_files (
    chat_id     TEXT NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    checkout_id TEXT NOT NULL REFERENCES repository_checkouts (id) ON DELETE CASCADE,
    path        TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    PRIMARY KEY (chat_id, checkout_id, path)
) STRICT;

CREATE TABLE chat_file_marks (
    chat_id     TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    checkout_id TEXT    NOT NULL REFERENCES repository_checkouts (id) ON DELETE CASCADE,
    path        TEXT    NOT NULL,
    fingerprint TEXT    NOT NULL,
    marked_at   INTEGER NOT NULL,
    PRIMARY KEY (chat_id, checkout_id, path)
) STRICT;

-- The files of a thread the user has not looked at: in the snapshot, with no mark of the same
-- fingerprint.
CREATE VIEW chat_unreviewed_files AS
SELECT f.chat_id, f.checkout_id, f.path
FROM chat_review_files f
WHERE NOT EXISTS (
    SELECT 1 FROM chat_file_marks m
    WHERE m.chat_id = f.chat_id AND m.checkout_id = f.checkout_id AND m.path = f.path
      AND m.fingerprint = f.fingerprint
);

-- `chat_states` (0063) with a fourth state:
--
--   to_review  nothing needs you and nothing is working, the chat is not settled, its latest prompt
--              turn finished (completed or cancelled), and it has changed files the user has not
--              looked at (`chat_unreviewed_files`).
--
-- The other three are unchanged.
DROP VIEW chat_states;
CREATE VIEW chat_states AS
WITH RECURSIVE
    open_requests (chat_id) AS (
        SELECT DISTINCT t.chat_id
        FROM chat_permission_requests r
        JOIN chat_turns t ON t.id = r.turn_id
        WHERE r.decision IS NULL AND t.status = 'RUNNING'
    ),
    waiting_up (chat_id, depth) AS (
        SELECT chat_id, 0 FROM open_requests
        UNION
        SELECT c.parent_chat_id, waiting_up.depth + 1
        FROM waiting_up
        JOIN chats c ON c.id = waiting_up.chat_id
        WHERE c.parent_chat_id IS NOT NULL AND waiting_up.depth < 32
    )
SELECT
    c.id AS chat_id,
    CASE
        WHEN c.id IN (SELECT chat_id FROM waiting_up) THEN 'needs_you'
        WHEN EXISTS (SELECT 1 FROM chat_turns t
                     WHERE t.chat_id = c.id
                       AND (t.status = 'RUNNING' OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL)))
            THEN 'working'
        WHEN c.unread
             AND (SELECT t.status FROM chat_turns t
                  WHERE t.chat_id = c.id AND t.kind = 'prompt'
                  ORDER BY t.seq DESC LIMIT 1) IN ('FAILED', 'INTERRUPTED')
            THEN 'needs_you'
        WHEN c.settled_at IS NULL
             AND (SELECT t.status FROM chat_turns t
                  WHERE t.chat_id = c.id AND t.kind = 'prompt'
                  ORDER BY t.seq DESC LIMIT 1) IN ('COMPLETED', 'CANCELLED')
             AND EXISTS (SELECT 1 FROM chat_unreviewed_files u WHERE u.chat_id = c.id)
            THEN 'to_review'
        ELSE 'idle'
    END AS state
FROM chats c;
