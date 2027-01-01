//! Side chats in the app (plan 01a29ab9, [`crate::side_chat`]): `/side` or `/btw` sent from a
//! thread forks it, sends the fork its first message and shows the fork beside its parent.

use ot_client::domain::{Chat, ChatId};

use super::{App, Effect, TabTarget};
use crate::chat_list;
use crate::conversation::{APP_MESSAGE_TOKEN, ConversationScreen};
use crate::side_chat::{self, SideChatOfView, SideMessage};

impl App {
    /// The draft is `/side <text>` or `/btw <text>`: fork the thread on screen. Nothing else
    /// changes until the fork is made, so a refusal loses nothing.
    pub(super) fn side_chat(&mut self, draft: &str, text: &str) -> Vec<Effect> {
        let Some(chat_id) = self.conversation_chat_id() else {
            return Vec::new();
        };
        match self.composer.side_message(text) {
            Err(None) => Vec::new(),
            Err(Some(reason)) => {
                self.composer.side_chat_refused(chat_id, reason);
                Vec::new()
            }
            Ok(message) => vec![Effect::ForkSideChat {
                chat_id,
                typed: draft.to_owned(),
                message,
            }],
        }
    }

    /// The side chat was made: the command leaves the parent's composer, the fork opens beside
    /// the parent with its composer focused, and the message goes to it. The parent's turn and
    /// queue are not touched.
    pub(super) fn side_chat_forked(
        &mut self,
        chat: Chat,
        typed: &str,
        message: Option<SideMessage>,
    ) -> Vec<Effect> {
        let fork = chat.id;
        if let Some(source) = chat.forked_from_chat_id {
            self.composer.side_chat_made(source, typed);
        }
        let mut effects = self.chat_list.update(chat_list::Event::Forked { chat });
        effects.extend(self.show_thread_beside(fork));
        self.composer_focus += 1;
        self.composer_focus_epoch = self.conversation_epoch;
        if let Some(message) = message {
            effects.push(Effect::SendChat {
                token: APP_MESSAGE_TOKEN,
                chat_id: Some(fork),
                prompt: message.prompt,
                driver: None,
                settings: message.settings,
                attachments: message.attachments,
                secrets: Vec::new(),
                environment: None,
            });
        }
        effects
    }

    /// `Intent::OpenParentChat`: the tab or pane already showing the thread comes forward, else
    /// this tab opens it.
    pub(super) fn open_parent_chat(&mut self, chat_id: String) -> Vec<Effect> {
        let target = TabTarget::Thread {
            chat_id: Some(chat_id.clone()),
        };
        if let Some(effects) = self.go_to_shown(&target) {
            return effects;
        }
        self.open_chat_focused(Some(chat_id), true)
    }

    /// "Side chat of <parent>" for the conversation on screen, when it is a fork.
    pub(super) fn side_chat_of(&self, conversation: &ConversationScreen) -> Option<SideChatOfView> {
        let chat = conversation.chat()?;
        let parent: ChatId = chat.forked_from_chat_id?;
        let title = self
            .chat_list
            .chat(parent)
            .map(|item| item.chat.title.as_str());
        side_chat::side_chat_of(chat, title)
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{Chat, ChatAttention, ChatId, ChatListItem, TurnStatus};
    use ot_client::{ChatTurnEvents, ChatTurnsPage};

    use crate::app::{App, AppConfig, Event, Intent, Tab};
    use crate::connection::ConnectionEvent;
    use crate::conversation::{self, APP_MESSAGE_TOKEN};
    use crate::effect::Effect;
    use crate::side_chat::SideMessage;

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app.update(Event::Intent(Intent::OpenTab { tab: Tab::Chats }));
        app
    }

    fn intent(app: &mut App, intent: Intent) -> Vec<Effect> {
        app.update(Event::Intent(intent))
    }

    /// Open `chat` with a completed turn and, when `running`, one running.
    fn open(app: &mut App, chat: &Chat, running: bool) {
        let effects = intent(
            app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let Some(Effect::LoadConversation { generation, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::LoadConversation { .. }))
            .cloned()
        else {
            panic!("expected a load, got {effects:?}");
        };
        let mut statuses = vec![(1, TurnStatus::Completed)];
        if running {
            statuses.push((2, TurnStatus::Running));
        }
        let turns = statuses
            .into_iter()
            .map(|(seq, status)| ChatTurnEvents {
                turn: conversation::tests::turn(chat.id, seq, status, "hi"),
                events: Vec::new(),
            })
            .collect();
        app.update(Event::Conversation(conversation::Event::Loaded {
            generation,
            before: None,
            chat: Some(Box::new(ChatListItem {
                detail: Default::default(),
                chat: chat.clone(),
                running,
                attention: ChatAttention::Idle,
            })),
            page: ChatTurnsPage {
                undo_edit: None,
                turns,
                earlier: None,
                last_event_id: 1,
                agent_sessions: Vec::new(),
                goal: None,
            },
        }));
    }

    fn fork_of(parent: &Chat) -> Chat {
        let mut fork =
            crate::chat_list::tests::chat(&format!("Fork of {}", parent.title), 2, false);
        fork.forked_from_chat_id = Some(parent.id);
        fork
    }

    fn send(app: &mut App, draft: &str) -> Vec<Effect> {
        intent(
            app,
            Intent::SetChatDraft {
                text: draft.to_owned(),
            },
        );
        intent(app, Intent::SendChat)
    }

    #[test]
    fn side_forks_a_running_thread_and_sends_the_question_to_the_fork_beside_it() {
        let mut app = app();
        let parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        open(&mut app, &parent, true);
        let typed = "/side what does this function return?";

        let effects = send(&mut app, typed);

        let Some(Effect::ForkSideChat {
            chat_id,
            typed: sent_typed,
            message: Some(SideMessage { prompt, .. }),
        }) = effects
            .iter()
            .find(|e| matches!(e, Effect::ForkSideChat { .. }))
            .cloned()
        else {
            panic!("expected a fork, got {effects:?}");
        };
        assert_eq!(chat_id, parent.id);
        assert_eq!(sent_typed, typed);
        assert_eq!(prompt, "what does this function return?");
        assert!(
            !effects.iter().any(|e| matches!(
                e,
                Effect::SendChat { .. }
                    | Effect::CancelChat { .. }
                    | Effect::RunSessionCommand { .. }
            )),
            "the parent's turn is left alone: {effects:?}"
        );
        assert_eq!(app.composer.draft(), typed, "kept until the fork is made");

        let fork = fork_of(&parent);
        let message = SideMessage {
            prompt: prompt.clone(),
            settings: ot_client::TurnSettings::default(),
            attachments: Vec::new(),
        };
        let effects = app.update(Event::SideChatForked {
            chat: Box::new(fork.clone()),
            typed: typed.to_owned(),
            message: Some(message),
        });

        assert_eq!(
            app.conversation_chat_id(),
            Some(fork.id),
            "the fork has focus"
        );
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::SendChat { token, chat_id: Some(id), prompt: p, .. }
                    if *token == APP_MESSAGE_TOKEN && *id == fork.id && *p == prompt
            )),
            "the question goes to the fork: {effects:?}"
        );
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::CancelChat { .. })),
            "{effects:?}"
        );
        let split = app
            .view()
            .open_tabs
            .split
            .expect("the fork beside its parent");
        assert_eq!(split.focused, split.second);
        assert_eq!(app.composer.draft(), "");

        // Back on the parent: the command has left its composer.
        intent(
            &mut app,
            Intent::OpenParentChat {
                chat_id: parent.id.to_string(),
            },
        );
        assert_eq!(app.conversation_chat_id(), Some(parent.id));
        let split = app.view().open_tabs.split.expect("still split");
        assert_eq!(split.focused, split.first, "the parent's pane took focus");
        assert_eq!(app.composer.draft(), "");
    }

    #[test]
    fn btw_alone_opens_an_empty_fork_beside_with_its_composer_focused() {
        let mut app = app();
        let parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        open(&mut app, &parent, false);

        let effects = send(&mut app, "/btw");
        assert!(
            effects.contains(&Effect::ForkSideChat {
                chat_id: parent.id,
                typed: "/btw".to_owned(),
                message: None,
            }),
            "{effects:?}"
        );
        let focus = app.composer_focus;
        let fork = fork_of(&parent);
        let effects = app.update(Event::SideChatForked {
            chat: Box::new(fork.clone()),
            typed: "/btw".to_owned(),
            message: None,
        });
        assert!(!effects.iter().any(|e| matches!(e, Effect::SendChat { .. })));
        assert_eq!(app.conversation_chat_id(), Some(fork.id));
        assert!(
            app.composer_focus > focus,
            "the fork's composer takes focus"
        );
        assert!(app.view().open_tabs.split.is_some());
    }

    #[test]
    fn a_draft_changed_while_forking_stays_in_the_parent() {
        let mut app = app();
        let parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        open(&mut app, &parent, false);
        send(&mut app, "/side why");
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "something else".to_owned(),
            },
        );
        app.update(Event::SideChatForked {
            chat: Box::new(fork_of(&parent)),
            typed: "/side why".to_owned(),
            message: None,
        });
        intent(
            &mut app,
            Intent::OpenParentChat {
                chat_id: parent.id.to_string(),
            },
        );
        assert_eq!(app.composer.draft(), "something else");
    }

    #[test]
    fn a_refusal_shows_under_the_composer_and_keeps_the_draft() {
        let mut app = app();
        let parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        open(&mut app, &parent, false);
        send(&mut app, "/side why");
        app.update(Event::SideChatRefused {
            chat_id: parent.id,
            message: "the chat has no turns to carry into a fork yet".to_owned(),
        });
        let view = app.conversation_view().expect("a thread");
        assert_eq!(
            view.composer.error.as_deref(),
            Some("the chat has no turns to carry into a fork yet")
        );
        assert_eq!(app.composer.draft(), "/side why");
        assert!(app.view().open_tabs.split.is_none());
    }

    #[test]
    fn a_fork_names_its_parent_and_a_plain_thread_does_not() {
        let mut app = app();
        let parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        app.chat_list.upsert_chat(parent.clone(), false);
        open(&mut app, &parent, false);
        assert_eq!(app.conversation_view().and_then(|v| v.side_chat_of), None);

        let mut fork = fork_of(&parent);
        fork.id = ChatId::new_v7();
        open(&mut app, &fork, false);
        let of = app
            .conversation_view()
            .and_then(|v| v.side_chat_of)
            .expect("a fork");
        assert_eq!(of.label, "Side chat of");
        assert_eq!(of.parent_title, "Fix the lexer");
        assert_eq!(of.parent_chat_id, parent.id.to_string());
    }
}
