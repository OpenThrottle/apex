-- One turn's events: a tool call and its result (`chat.appResolve`) and the running turn's tool
-- calls (the session drawer). `chat_events_by_chat` serves only a read by chat, so these scanned
-- every event of the chat (plan f7745a8b).

CREATE INDEX chat_events_by_turn ON chat_events (chat_id, turn_id, id);
