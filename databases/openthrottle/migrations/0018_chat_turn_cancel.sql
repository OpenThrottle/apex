-- Chat cancel (ADR-24): `chat.cancel` stamps the running turn; the runner polls the flag and kills
-- the agent's child process. The jobs table has no cancel flag of its own, and a chat turn is the
-- one thing that needs one, so the flag lives on the turn. First request wins, as on `plan_runs`.

ALTER TABLE chat_turns ADD COLUMN cancel_requested_at INTEGER;
