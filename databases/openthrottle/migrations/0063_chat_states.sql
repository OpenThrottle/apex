-- The state a thread list row shows, derived and never stored: `chat_states` is a view over the
-- turns and the open permission requests, so `chat.list` can filter by it and `chat.counts` can
-- count it with the same rule the daemon's `ChatAttention` uses (ot-domain `ChatState`).
--
--   needs_you  a running turn of the chat, or of a chat it delegated (at any depth), waits on an
--              open tool prompt or question; or no turn is in flight and the latest prompt turn
--              failed or was interrupted while the chat is still unread (a turn that ends always
--              marks the chat unread, and looking at it clears that, so the state clears itself).
--   working    a turn is running, or queued with its job written, and nothing waits.
--   idle       everything else, settled chats included.
--
-- Archived is not a state: it is `archived_at`. The view lists every chat; callers filter.
CREATE VIEW chat_states AS
WITH RECURSIVE
    open_requests (chat_id) AS (
        SELECT DISTINCT t.chat_id
        FROM chat_permission_requests r
        JOIN chat_turns t ON t.id = r.turn_id
        WHERE r.decision IS NULL AND t.status = 'RUNNING'
    ),
    -- Each chat that waits and every chat above it, so a parent shows what its children need.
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
        ELSE 'idle'
    END AS state
FROM chats c;
