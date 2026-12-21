-- A queued message being handed to the running turn (plan 01a29437): the id of that turn, until
-- the agent takes the message (the row then goes) or the turn ends (the mark is cleared).

ALTER TABLE chat_turns ADD COLUMN steer_into TEXT;
