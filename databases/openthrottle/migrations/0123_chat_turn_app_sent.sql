-- Whether otd or an agent wrote a turn's prompt rather than the user (plan 01a29437): a
-- compaction, a delegated, native-subagent or scheduled run, a send by an agent caller. Recalling
-- sent prompts skips these.

ALTER TABLE chat_turns ADD COLUMN app_sent INTEGER NOT NULL DEFAULT 0 CHECK (app_sent IN (0, 1));

-- Turns made before the column, as far as they can still be told apart.
UPDATE chat_turns SET app_sent = 1
 WHERE prompt = '/compact'
    OR EXISTS (SELECT 1 FROM chat_sessions s
                WHERE s.chat_id = chat_turns.chat_id AND s.compact_turn_seq = chat_turns.seq)
    OR id IN (SELECT turn_id FROM schedule_runs WHERE turn_id IS NOT NULL)
    OR EXISTS (SELECT 1 FROM chats c
                WHERE c.id = chat_turns.chat_id
                  AND (c.native_subagent = 1
                       OR (c.parent_chat_id IS NOT NULL AND chat_turns.seq = 1)));

-- "The most recent prompts across threads".
CREATE INDEX chat_turns_sent_by_user ON chat_turns (created_at) WHERE app_sent = 0 AND kind = 'prompt';
