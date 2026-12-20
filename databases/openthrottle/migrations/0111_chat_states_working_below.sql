-- A chat that waits on a delegated chat is working (plan 01a29439, decision 1).
--
-- `chat_states` (last built by 0106) read a chat's own turns only, so a chat whose turn ended
-- while a chat it delegated still runs read as idle. It is now `working` when a chat below it, at
-- any depth up to 32, has a running turn or a queued one with its job written. `needs_you` still
-- wins. A view holds no data, so it is dropped and recreated, as 0106 did.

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
    ),
    running_chats (chat_id) AS (
        SELECT DISTINCT t.chat_id
        FROM chat_turns t
        WHERE t.status = 'RUNNING' OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL)
    ),
    running_up (chat_id, depth) AS (
        SELECT c.parent_chat_id, 1
        FROM running_chats r
        JOIN chats c ON c.id = r.chat_id
        WHERE c.parent_chat_id IS NOT NULL
        UNION
        SELECT c.parent_chat_id, running_up.depth + 1
        FROM running_up
        JOIN chats c ON c.id = running_up.chat_id
        WHERE c.parent_chat_id IS NOT NULL AND running_up.depth < 32
    )
SELECT
    c.id AS chat_id,
    CASE
        WHEN c.id IN (SELECT chat_id FROM waiting_up) THEN 'needs_you'
        WHEN EXISTS (SELECT 1 FROM chat_turns t
                     WHERE t.chat_id = c.id
                       AND (t.status = 'RUNNING' OR (t.status = 'QUEUED' AND t.job_id IS NOT NULL)))
            THEN 'working'
        WHEN c.id IN (SELECT chat_id FROM running_up) THEN 'working'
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
