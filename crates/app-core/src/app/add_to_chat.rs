//! Add to chat in the app (plan 01a29ab9, [`crate::add_to_chat`]): a side chat's or subagent's
//! reply quoted into its parent's draft, with this thread's link chip, and the parent focused.

use ot_client::domain::{Chat, ChatId, ChatTurnId};

use super::{App, Effect, Intent, TabTarget, WindowTabInput};
use crate::add_to_chat::{self, AddToChatView, ParentState};
use crate::chat_ref;
use crate::context_chips::ReplyQuote;
use crate::conversation::{ChatView, ConversationScreen};
use crate::route_toolbar::ToolbarActionView;

impl App {
    /// The parent of `chat` as far as the app knows it: its row and whether it is gone.
    fn known_parent(&self, parent: ChatId) -> (Option<&Chat>, bool) {
        if let Some(item) = self.chat_list.chat(parent) {
            return (Some(&item.chat), false);
        }
        match self.parent_chats.get(&parent) {
            Some(ParentState::Found(chat)) => (Some(chat), false),
            Some(ParentState::Gone) => (None, true),
            Some(ParentState::Loading) | None => (None, false),
        }
    }

    /// Add to chat for the thread on screen, when it has a parent.
    pub(super) fn add_to_chat_view(
        &self,
        conversation: &ConversationScreen,
    ) -> Option<AddToChatView> {
        let parent = add_to_chat::parent_of(conversation.chat()?)?;
        let (row, gone) = self.known_parent(parent);
        let blocked = (!self.online()).then_some(crate::common::OFFLINE_REASON);
        let turns = conversation
            .replied_turns()
            .iter()
            .map(ToString::to_string)
            .collect();
        Some(add_to_chat::view(row, gone, blocked, turns))
    }

    /// Add to chat in the thread's menu: the latest reply.
    pub(super) fn add_to_chat_menu(&self, view: &mut ChatView) {
        let Some(add) = &view.add_to_chat else {
            return;
        };
        let mut action = ToolbarActionView::new(
            add.label.clone(),
            Intent::AddToParentChat {
                turn_id: None,
                text: None,
            },
        );
        match &add.disabled_reason {
            Some(reason) => action = action.disabled(reason.clone()),
            None => action = action.with_tooltip(add.tooltip.clone()),
        }
        view.toolbar.more.insert(0, action);
    }

    /// A thread opened: read its parent when the thread list does not hold it, so an archived or
    /// deleted parent disables Add to chat. Read again on every open, as it may have changed.
    pub(super) fn load_parent_chat(&mut self, chat: &Chat) -> Vec<Effect> {
        let Some(parent) = add_to_chat::parent_of(chat) else {
            return Vec::new();
        };
        if self.chat_list.chat(parent).is_some() || !self.online() {
            return Vec::new();
        }
        self.parent_chats
            .entry(parent)
            .or_insert(ParentState::Loading);
        vec![Effect::LoadParentChat { chat_id: parent }]
    }

    /// A chat's latest state from the thread list's feed: kept when it is the open thread's
    /// parent, so archiving the parent while its side chat is open disables Add to chat.
    pub(super) fn note_parent_chat(&mut self, chat: &Chat) {
        let parent = self
            .conversation
            .as_ref()
            .and_then(ConversationScreen::chat)
            .and_then(add_to_chat::parent_of);
        if parent == Some(chat.id) {
            self.parent_chats
                .insert(chat.id, ParentState::Found(Box::new(chat.clone())));
        }
    }

    /// `Event::ParentChatLoaded`.
    pub(super) fn parent_chat_loaded(&mut self, chat_id: ChatId, chat: Option<Chat>) {
        let state = chat.map_or(ParentState::Gone, |chat| ParentState::Found(Box::new(chat)));
        self.parent_chats.insert(chat_id, state);
    }

    /// `Intent::AddToParentChat`.
    pub(super) fn add_to_parent_chat(
        &mut self,
        turn_id: Option<String>,
        text: Option<String>,
    ) -> Vec<Effect> {
        let Some((parent, quote, link)) = self.reply_to_add(turn_id.as_deref(), text) else {
            return Vec::new();
        };
        let target = TabTarget::Thread {
            chat_id: Some(parent.to_string()),
        };
        let effects = match self.go_to_shown(&target) {
            Some(effects) => effects,
            None => self.intent(Intent::WindowTab {
                input: WindowTabInput::Open {
                    target,
                    background: false,
                },
            }),
        };
        if self.composer.open_chat_id() == Some(parent)
            && self.composer.add_reply_from(&quote, &link)
        {
            self.composer_focus += 1;
            self.composer_focus_epoch = self.conversation_epoch;
        }
        effects
    }

    /// The parent, the quote and the link chip Add to chat puts there, when it can now.
    fn reply_to_add(
        &self,
        turn_id: Option<&str>,
        text: Option<String>,
    ) -> Option<(ChatId, ReplyQuote, String)> {
        let conversation = self.conversation.as_ref()?;
        let view = self.add_to_chat_view(conversation)?;
        if view.disabled_reason.is_some() {
            return None;
        }
        let chat = conversation.chat()?;
        let parent = add_to_chat::parent_of(chat)?;
        let replied = conversation.replied_turns();
        let turn: ChatTurnId = match turn_id {
            Some(id) => id.parse().ok().filter(|id| replied.contains(id))?,
            None => *replied.last()?,
        };
        let reply = conversation.finished_reply(turn)?;
        // A selection inside the reply quotes only that.
        let quoted = text.filter(|t| !t.trim().is_empty()).unwrap_or(reply);
        let turn = turn.to_string();
        let message = conversation.turn_prompt(&turn).unwrap_or_default();
        let quote = ReplyQuote::new(&turn, message, &quoted)?;
        let title = self
            .chat_list
            .chat(chat.id)
            .map_or(chat.title.as_str(), |item| item.chat.title.as_str());
        Some((parent, quote, chat_ref::chip_markdown(&chat.id, title)))
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{
        Chat, ChatAttention, ChatListItem, ChatTurnId, TurnStatus, UnixMillis,
    };
    use ot_client::{ChatTurnEvents, ChatTurnsPage};

    use crate::app::{App, AppConfig, Event, Intent, Tab};
    use crate::chat_ref::chip_markdown;
    use crate::connection::ConnectionEvent;
    use crate::conversation;
    use crate::effect::Effect;

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app.update(Event::Intent(Intent::OpenTab { tab: Tab::Chats }));
        app
    }

    fn intent(app: &mut App, intent: Intent) -> Vec<Effect> {
        app.update(Event::Intent(intent))
    }

    /// Open `chat` with one finished turn replying `reply`; returns the turn's id.
    fn open(app: &mut App, chat: &Chat, reply: &str) -> (Vec<Effect>, ChatTurnId) {
        let mut effects = intent(
            app,
            Intent::SelectChat {
                chat_id: Some(chat.id.to_string()),
            },
        );
        let generation = effects
            .iter()
            .find_map(|e| match e {
                Effect::LoadConversation { generation, .. } => Some(*generation),
                _ => None,
            })
            .expect("a load");
        let turn = conversation::tests::turn(chat.id, 1, TurnStatus::Completed, "why?");
        let turn_id = turn.id;
        let events = if reply.is_empty() {
            Vec::new()
        } else {
            let payload = serde_json::json!({"kind": "text", "text": reply});
            vec![conversation::tests::event(1, &turn, "text", payload)]
        };
        effects.extend(app.update(Event::Conversation(conversation::Event::Loaded {
            generation,
            before: None,
            chat: Some(Box::new(ChatListItem {
                detail: Default::default(),
                chat: chat.clone(),
                running: false,
                attention: ChatAttention::Idle,
            })),
            page: ChatTurnsPage {
                undo_edit: None,
                turns: vec![ChatTurnEvents { turn, events }],
                earlier: None,
                last_event_id: 1,
                agent_sessions: Vec::new(),
                goal: None,
            },
        })));
        (effects, turn_id)
    }

    fn side_chat_of(parent: &Chat) -> Chat {
        let mut fork = crate::chat_list::tests::chat("Side question", 2, false);
        fork.forked_from_chat_id = Some(parent.id);
        fork
    }

    #[test]
    fn a_reply_goes_to_the_parent_as_a_quote_and_a_link_and_the_parent_takes_focus() {
        let mut app = app();
        let parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        app.chat_list.upsert_chat(parent.clone(), false);
        let fork = side_chat_of(&parent);
        app.chat_list.upsert_chat(fork.clone(), false);
        open(&mut app, &parent, "");
        intent(
            &mut app,
            Intent::SetChatDraft {
                text: "Here is what I found".to_owned(),
            },
        );
        let (effects, turn) = open(&mut app, &fork, "It returns the next token.");
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::LoadParentChat { .. })),
            "the list holds the parent"
        );
        let view = app
            .conversation_view()
            .and_then(|v| v.add_to_chat)
            .expect("a side chat offers it");
        assert_eq!(view.disabled_reason, None);
        assert_eq!(view.turn_ids, vec![turn.to_string()]);
        let menu = app.conversation_view().expect("a thread").toolbar.more;
        assert_eq!(menu[0].label, "Add to chat");

        intent(
            &mut app,
            Intent::AddToParentChat {
                turn_id: Some(turn.to_string()),
                text: None,
            },
        );
        assert_eq!(
            app.conversation_chat_id(),
            Some(parent.id),
            "the parent has focus"
        );
        let link = chip_markdown(&fork.id, "Side question");
        assert_eq!(
            app.composer.draft(),
            format!("Here is what I found [Quote 1] {link} ")
        );
        let chips = app
            .conversation_view()
            .expect("a thread")
            .composer
            .context_chips;
        assert_eq!(chips.len(), 1);
        assert!(chips[0].tip.contains("It returns the next token."));

        // From the menu, with a selection: only that part, and a second pair.
        open(&mut app, &fork, "It returns the next token.");
        intent(
            &mut app,
            Intent::AddToParentChat {
                turn_id: None,
                text: Some("next token".to_owned()),
            },
        );
        assert_eq!(app.conversation_chat_id(), Some(parent.id));
        let chips = app
            .conversation_view()
            .expect("a thread")
            .composer
            .context_chips;
        assert_eq!(chips.len(), 2, "adding twice adds two");
        assert_eq!(chips[1].title, "next token");
        assert!(
            app.composer
                .draft()
                .ends_with(&format!("[Quote 2] {link} ")),
            "{}",
            app.composer.draft()
        );
    }

    #[test]
    fn a_parent_not_open_anywhere_opens_in_a_new_tab() {
        let mut app = app();
        let parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        app.chat_list.upsert_chat(parent.clone(), false);
        let fork = side_chat_of(&parent);
        let (_, turn) = open(&mut app, &fork, "It returns.");
        let tabs = app.view().open_tabs.tabs.len();
        intent(
            &mut app,
            Intent::AddToParentChat {
                turn_id: Some(turn.to_string()),
                text: None,
            },
        );
        assert_eq!(app.view().open_tabs.tabs.len(), tabs + 1);
        assert_eq!(app.conversation_chat_id(), Some(parent.id));
        assert!(app.composer.draft().starts_with("[Quote 1] "));
    }

    #[test]
    fn an_archived_parent_disables_it_and_adds_nothing() {
        let mut app = app();
        let mut parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        let mut fork = crate::chat_list::tests::chat("Delegated", 2, false);
        fork.parent_chat_id = Some(parent.id);
        let (effects, turn) = open(&mut app, &fork, "Done.");
        assert!(
            effects.contains(&Effect::LoadParentChat { chat_id: parent.id }),
            "{effects:?}"
        );
        parent.archived_at = Some(UnixMillis(5));
        app.update(Event::ParentChatLoaded {
            chat_id: parent.id,
            chat: Some(Box::new(parent.clone())),
        });
        let view = app
            .conversation_view()
            .and_then(|v| v.add_to_chat)
            .expect("offered");
        assert_eq!(
            view.disabled_reason.as_deref(),
            Some("\u{201c}Fix the lexer\u{201d} is archived: unarchive it first")
        );
        let menu = app.conversation_view().expect("a thread").toolbar.more;
        assert_eq!(menu[0].disabled_reason, view.disabled_reason);
        intent(
            &mut app,
            Intent::AddToParentChat {
                turn_id: Some(turn.to_string()),
                text: None,
            },
        );
        assert_eq!(app.conversation_chat_id(), Some(fork.id), "nothing moved");

        app.update(Event::ParentChatLoaded {
            chat_id: parent.id,
            chat: None,
        });
        assert_eq!(
            app.conversation_view()
                .and_then(|v| v.add_to_chat)
                .and_then(|v| v.disabled_reason)
                .as_deref(),
            Some("The thread this came from was deleted")
        );
    }

    #[test]
    fn archiving_the_parent_while_its_side_chat_is_open_disables_it() {
        let mut app = app();
        let mut parent = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        app.chat_list.upsert_chat(parent.clone(), false);
        open(&mut app, &side_chat_of(&parent), "It returns.");
        parent.archived_at = Some(UnixMillis(5));
        app.update(Event::ChatList(crate::chat_list::Event::Archived {
            chat: parent.clone(),
        }));
        assert!(
            app.conversation_view()
                .and_then(|v| v.add_to_chat)
                .and_then(|v| v.disabled_reason)
                .is_some_and(|reason| reason.contains("is archived"))
        );
    }

    #[test]
    fn a_thread_with_no_parent_offers_nothing() {
        let mut app = app();
        let chat = crate::chat_list::tests::chat("Fix the lexer", 1, false);
        open(&mut app, &chat, "Hi.");
        let view = app.conversation_view().expect("a thread");
        assert_eq!(view.add_to_chat, None);
        assert!(view.toolbar.more.iter().all(|a| a.label != "Add to chat"));
    }
}
