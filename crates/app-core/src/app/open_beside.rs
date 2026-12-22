//! Subagents and delegated chats open beside their parent (plan 01a29ab9, decisions 3 and 9):
//! apex's split is T3's right panel, so a plain click on a subagent's card shows that chat in the
//! split's other pane. The pane's header has Promote (`WindowTabInput::Promote`) and Close.

use ot_client::domain::ChatId;

use super::{App, Effect, TabTarget, WindowTabInput};

impl App {
    /// `Intent::OpenChatBeside`: show `chat_id` beside the current tab, focused. A tab that
    /// already shows it is reused: moved right after the current one, so it is the right pane,
    /// or just focused when it is the split's other pane already. With `parent`, the current
    /// tab first shows the parent (`Intent::OpenParentChat`).
    pub(super) fn open_chat_beside(
        &mut self,
        chat_id: &str,
        parent: Option<String>,
    ) -> Vec<Effect> {
        let Ok(id) = chat_id.parse::<ChatId>() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if let Some(parent) = parent
            && parent
                .parse::<ChatId>()
                .is_ok_and(|p| !self.tab_shows_chat(p))
        {
            effects.extend(self.show_parent_here(parent));
        }
        if self.tab_shows_chat(id) {
            return effects;
        }
        let target = TabTarget::Thread {
            chat_id: Some(chat_id.to_owned()),
        };
        self.tab.thread = self.thread_on_show();
        let input = match self.tab_showing(&target) {
            Some((_, tab)) if self.window_tabs.split() == Some(tab) => WindowTabInput::FocusPane {
                id: tab.to_string(),
            },
            Some((position, tab)) => {
                let (at, active) = (position - 1, self.window_tabs.active_index());
                let to = if at < active { active } else { active + 1 };
                effects.extend(self.window_tab_intent(WindowTabInput::Move {
                    id: tab.to_string(),
                    to: u32::try_from(to).unwrap_or(u32::MAX),
                }));
                WindowTabInput::ShowBeside {
                    id: tab.to_string(),
                }
            }
            None => {
                effects.extend(self.show_thread_beside(id));
                return effects;
            }
        };
        effects.extend(self.window_tab_intent(input));
        effects
    }

    /// The parent of a chat about to open beside: the tab that already shows it comes forward,
    /// else this tab opens it.
    fn show_parent_here(&mut self, chat_id: String) -> Vec<Effect> {
        let target = TabTarget::Thread {
            chat_id: Some(chat_id.clone()),
        };
        if let Some(effects) = self.go_to_shown(&target) {
            return effects;
        }
        self.open_chat_focused(Some(chat_id), true)
    }

    /// The current tab shows the thread `chat_id`.
    fn tab_shows_chat(&self, chat_id: ChatId) -> bool {
        self.thread_on_show() == Some(Some(chat_id))
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::ChatId;

    use crate::app::{App, AppConfig, Event, Intent, Tab, WindowTabInput};
    use crate::connection::ConnectionEvent;

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app.update(Event::Intent(Intent::OpenTab { tab: Tab::Chats }));
        app
    }

    fn intent(app: &mut App, intent: Intent) {
        app.update(Event::Intent(intent));
    }

    fn tabs(app: &mut App, input: WindowTabInput) {
        intent(app, Intent::WindowTab { input });
    }

    fn open(app: &mut App, chat: ChatId) {
        intent(
            app,
            Intent::OpenChat {
                chat_id: Some(chat.to_string()),
            },
        );
    }

    fn beside(chat: ChatId, parent: Option<ChatId>) -> Intent {
        Intent::OpenChatBeside {
            chat_id: chat.to_string(),
            parent_chat_id: parent.map(|p| p.to_string()),
        }
    }

    /// (tab count, the focused tab's thread, the split's other tab's thread).
    fn state(app: &mut App) -> (usize, Option<ChatId>, Option<ChatId>) {
        let focused = app.thread_on_show().flatten();
        let other = app.window_tabs.split().and_then(|id| {
            app.window_tabs
                .others()
                .find(|t| t.id == id)
                .and_then(|t| t.thread.flatten())
        });
        (app.window_tabs.len(), focused, other)
    }

    fn split_ids(app: &App) -> Option<(String, String, String)> {
        app.open_tabs_view()
            .split
            .map(|s| (s.first, s.second, s.focused))
    }

    #[test]
    fn a_subagent_opens_beside_its_parent_and_is_reused() {
        let mut app = app();
        let (parent, child) = (ChatId::new_v7(), ChatId::new_v7());
        open(&mut app, parent);
        intent(&mut app, beside(child, None));
        assert_eq!(state(&mut app), (2, Some(child), Some(parent)));
        // The subagent is the right pane, and focused.
        let (first, second, focused) = split_ids(&app).expect("a split");
        assert_ne!(first, second);
        assert_eq!(second, focused);

        // From the parent again: the same tab comes back, no third one.
        tabs(&mut app, WindowTabInput::FocusOtherPane);
        assert_eq!(state(&mut app), (2, Some(parent), Some(child)));
        intent(&mut app, beside(child, None));
        assert_eq!(state(&mut app), (2, Some(child), Some(parent)));

        // Asking for the thread the tab shows does nothing.
        intent(&mut app, beside(child, None));
        assert_eq!(state(&mut app), (2, Some(child), Some(parent)));
    }

    #[test]
    fn a_tab_already_on_the_subagent_moves_beside_the_parent() {
        let mut app = app();
        let (parent, child) = (ChatId::new_v7(), ChatId::new_v7());
        open(&mut app, child);
        tabs(&mut app, WindowTabInput::New);
        open(&mut app, parent);
        // The child's tab is left of the parent's, not in a split.
        assert_eq!(app.window_tabs.split(), None);
        intent(&mut app, beside(child, None));
        assert_eq!(state(&mut app), (2, Some(child), Some(parent)));
        let (_, second, focused) = split_ids(&app).expect("a split");
        assert_eq!(second, focused, "the subagent's tab moved to the right");
    }

    #[test]
    fn promote_shows_the_beside_thread_alone_with_its_back() {
        let mut app = app();
        let (parent, child) = (ChatId::new_v7(), ChatId::new_v7());
        open(&mut app, parent);
        intent(&mut app, beside(child, None));
        let (_, second, _) = split_ids(&app).expect("a split");
        // Promote from the parent pane still promotes the subagent's.
        tabs(&mut app, WindowTabInput::FocusOtherPane);
        tabs(&mut app, WindowTabInput::Promote { id: second.clone() });
        assert_eq!(app.window_tabs.split(), None);
        assert_eq!(app.tab.id.to_string(), second);
        assert_eq!(state(&mut app), (2, Some(child), None));
        // Its own stack: Back goes up to the Threads list.
        assert!(app.view().can_go_back);

        // An id that is in no split does nothing.
        let before = app.tab.id;
        tabs(
            &mut app,
            WindowTabInput::Promote {
                id: "999".to_owned(),
            },
        );
        assert_eq!(app.tab.id, before);
    }

    #[test]
    fn close_in_the_beside_pane_leaves_the_parent_alone() {
        let mut app = app();
        let (parent, child) = (ChatId::new_v7(), ChatId::new_v7());
        open(&mut app, parent);
        intent(&mut app, beside(child, None));
        let (_, second, _) = split_ids(&app).expect("a split");
        tabs(&mut app, WindowTabInput::Close { id: Some(second) });
        assert_eq!(state(&mut app), (1, Some(parent), None));
    }

    #[test]
    fn with_a_parent_the_tab_shows_the_parent_first() {
        let mut app = app();
        let (parent, child) = (ChatId::new_v7(), ChatId::new_v7());
        intent(&mut app, beside(child, Some(parent)));
        assert_eq!(state(&mut app), (2, Some(child), Some(parent)));
    }

    #[test]
    fn command_click_opens_a_new_tab_instead() {
        let chat = ChatId::new_v7();
        let target = beside(chat, None).tab_target();
        assert_eq!(
            target,
            Some(crate::app::TabTarget::Thread {
                chat_id: Some(chat.to_string())
            })
        );
    }
}
