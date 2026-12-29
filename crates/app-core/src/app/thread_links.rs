//! Thread links the system hands the app (`openthrottle://chat/<uuid>`, registered by the macOS
//! and iOS bundles): what Copy Link puts on the clipboard, opened from Terminal, another app or a
//! tap on the phone.
//!
//! Such a link follows the window group's "Going to something" rule: the tab that already shows
//! the thread comes forward (in this window, else in the other window that has it), and with none
//! it opens in a new tab of this window, the front one the launcher handed it to. A link to a
//! linked machine's thread (`?machine=<name>`) opens the same way, on a screen that says where the
//! thread is; so does a thread this daemon has not got ([`crate::missing_thread`]).

use ot_client::domain::ChatId;

use super::{App, Effect, Intent, TabTarget, WindowTabInput};
use crate::missing_thread::{self, MissingThreadView};

impl App {
    /// Open the thread a link the system handed over names, on `machine` when it said one.
    pub(super) fn open_thread_link(
        &mut self,
        chat_id: ChatId,
        machine: Option<String>,
    ) -> Vec<Effect> {
        let mut effects: Vec<Effect> = self
            .note_thread_elsewhere(chat_id, machine)
            .into_iter()
            .collect();
        let target = TabTarget::Thread {
            chat_id: Some(chat_id.to_string()),
        };
        if let Some(more) = self.go_to_shown(&target) {
            effects.extend(more);
            return effects;
        }
        if let Some((window, _)) = self.window_showing(&target) {
            effects.push(Effect::ShowInWindow { window, target });
            return effects;
        }
        effects.extend(self.intent(Intent::WindowTab {
            input: WindowTabInput::Open {
                target,
                background: false,
            },
        }));
        effects
    }

    /// A link clicked inside the app to a linked machine's thread: open it in this tab, as a
    /// thread link opens, on the screen that says where it is.
    pub(super) fn open_thread_elsewhere(
        &mut self,
        chat_id: ChatId,
        machine: String,
    ) -> Vec<Effect> {
        let mut effects: Vec<Effect> = self
            .note_thread_elsewhere(chat_id, Some(machine))
            .into_iter()
            .collect();
        effects.extend(self.intent(Intent::OpenChat {
            chat_id: Some(chat_id.to_string()),
        }));
        effects
    }

    /// Remember which linked machine a link said `chat_id` is on; a plain link to it forgets that.
    /// A machine this app is connected to (plan 01a2a1cb, R12) needs no such screen: the thread
    /// opens in place, and the effect says which connection it goes over.
    fn note_thread_elsewhere(
        &mut self,
        chat_id: ChatId,
        machine: Option<String>,
    ) -> Option<Effect> {
        match machine {
            Some(machine) => {
                if let Some(environment_id) = self.environments.online_named(&machine) {
                    let effect = Effect::RouteChat {
                        chat_id,
                        environment_id: environment_id.to_owned(),
                    };
                    self.threads_elsewhere.remove(&chat_id);
                    return Some(effect);
                }
                self.threads_elsewhere.insert(chat_id, machine);
            }
            None => {
                self.threads_elsewhere.remove(&chat_id);
            }
        }
        None
    }

    /// The screen in place of the thread on screen, when this app cannot show it.
    pub(super) fn missing_thread(&self) -> Option<MissingThreadView> {
        let conversation = self.conversation.as_ref()?;
        let chat_id = conversation.chat_id()?;
        missing_thread::view(
            &chat_id,
            conversation.is_not_found(),
            self.threads_elsewhere.get(&chat_id).map(String::as_str),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{App, AppConfig, Event, Intent, ScreenView, TabTarget, WindowTabInput};
    use crate::client::{ClientFailure, FailureKind};
    use crate::connection::ConnectionEvent;
    use crate::conversation::ChatView;
    use crate::effect::Effect;
    use crate::window_tabs_file::{SavedRoute, SavedTab, SavedThread, SavedWindow};

    const CHAT: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn opened(app: &mut App, url: &str) -> Vec<Effect> {
        app.update(Event::Intent(Intent::OpenOpenedLink {
            url: url.to_owned(),
        }))
    }

    fn thread_link() -> String {
        format!("openthrottle://chat/{CHAT}")
    }

    fn tab_count(app: &App) -> usize {
        app.view().open_tabs.tabs.len()
    }

    fn shown(app: &App) -> Option<ChatView> {
        match app.view().screen {
            ScreenView::Chat { view, .. } => Some(view),
            ScreenView::ChatList { selected, .. } => selected,
            _ => None,
        }
    }

    fn shown_chat(app: &App) -> Option<String> {
        shown(app).and_then(|chat| chat.chat_id)
    }

    /// The generation of the conversation's last read, from the effect that asked for it.
    fn load_generation(effects: &[Effect]) -> u64 {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadConversation {
                    before: None,
                    generation,
                    ..
                } => Some(*generation),
                _ => None,
            })
            .expect("the thread read")
    }

    #[test]
    fn a_thread_link_opens_the_thread_in_a_new_tab() {
        let mut app = app();
        let before = tab_count(&app);
        let effects = opened(&mut app, &thread_link());
        assert_eq!(tab_count(&app), before + 1);
        assert_eq!(shown_chat(&app).as_deref(), Some(CHAT));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::LoadConversation { .. })),
            "{effects:?}"
        );
    }

    /// The Threads list was never opened here, so the thread cannot count on its reload.
    #[test]
    fn a_reconnect_reloads_a_thread_opened_from_a_link() {
        let mut app = app();
        opened(&mut app, &thread_link());
        let reconnect = |app: &mut App| {
            app.update(Event::Connection(ConnectionEvent::Lost {
                reason: "gone".to_owned(),
            }));
            app.update(Event::Connection(ConnectionEvent::Connected));
            app.update(Event::StatusSubscribed)
        };
        let reads_thread = |effects: &[Effect]| {
            effects.iter().any(|effect| {
                matches!(effect, Effect::LoadConversation { chat_id, before: None, .. }
                    if chat_id.to_string() == CHAT)
            })
        };
        let effects = reconnect(&mut app);
        assert!(reads_thread(&effects), "{effects:?}");
        assert!(effects.contains(&Effect::LoadChatSetup), "{effects:?}");

        // Behind another tab too: coming back to it does not read it again.
        app.update(Event::Intent(Intent::WindowTab {
            input: WindowTabInput::SelectAt { position: 1 },
        }));
        assert_ne!(shown_chat(&app).as_deref(), Some(CHAT));
        let effects = reconnect(&mut app);
        assert!(reads_thread(&effects), "{effects:?}");
    }

    #[test]
    fn a_link_to_a_thread_already_in_a_tab_brings_that_tab_forward() {
        let mut app = app();
        opened(&mut app, &thread_link());
        let tabs = tab_count(&app);
        // Away to another tab, then the same link again.
        app.update(Event::Intent(Intent::WindowTab {
            input: WindowTabInput::SelectAt { position: 1 },
        }));
        assert_ne!(shown_chat(&app).as_deref(), Some(CHAT));
        opened(&mut app, &thread_link());
        assert_eq!(tab_count(&app), tabs);
        assert_eq!(shown_chat(&app).as_deref(), Some(CHAT));
        // And again while it shows: nothing moves.
        opened(&mut app, &thread_link());
        assert_eq!(tab_count(&app), tabs);
    }

    #[test]
    fn a_thread_shown_in_another_window_brings_that_window_forward() {
        let mut app = app();
        let thread = SavedTab {
            stack: vec![SavedRoute::Threads, SavedRoute::Thread],
            thread: Some(SavedThread {
                chat_id: Some(CHAT.to_owned()),
            }),
            ..SavedTab::default()
        };
        app.update(Event::Window(
            crate::window_group::WindowEvent::OtherWindows(vec![(
                7,
                SavedWindow {
                    tabs: vec![thread],
                    ..SavedWindow::default()
                },
            )]),
        ));
        let before = tab_count(&app);
        assert_eq!(
            opened(&mut app, &thread_link()),
            [Effect::ShowInWindow {
                window: 7,
                target: TabTarget::Thread {
                    chat_id: Some(CHAT.to_owned())
                },
            }]
        );
        assert_eq!(tab_count(&app), before);
    }

    #[test]
    fn a_linked_machines_thread_says_where_it_is() {
        let mut app = app();
        opened(&mut app, &format!("{}?machine=studio", thread_link()));
        let chat = shown(&app).expect("a thread on screen");
        let missing = chat.missing.expect("the screen");
        assert_eq!(missing.title, "This thread is on studio");
        assert_eq!(
            missing.copy.map(|copy| copy.text),
            Some(format!("{}?machine=studio", thread_link()))
        );
    }

    #[test]
    fn a_linked_machines_thread_opens_in_place_while_that_machine_is_connected() {
        let mut app = App::new(
            AppConfig {
                linked_environments: vec![("remote:studio".to_owned(), "studio".to_owned())],
                ..AppConfig::default()
            },
            None,
            0,
        );
        app.update(Event::Connection(ConnectionEvent::Connected));
        // Not connected yet: the screen that says where it is.
        opened(&mut app, &format!("{}?machine=studio", thread_link()));
        assert!(shown(&app).expect("a thread").missing.is_some());

        app.update(Event::Environment(crate::environment_set::Event::State {
            id: "remote:studio".to_owned(),
            state: crate::environment_set::State::Online,
        }));
        let effects = opened(&mut app, &format!("{}?machine=studio", thread_link()));
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::RouteChat { environment_id, .. } if environment_id == "remote:studio"
            )),
            "{effects:?}"
        );
        assert_eq!(shown(&app).expect("a thread").missing, None);
    }

    #[test]
    fn a_thread_the_daemon_has_not_got_says_it_is_not_here() {
        let mut app = app();
        let generation = load_generation(&opened(&mut app, &thread_link()));
        app.update(Event::Conversation(
            crate::conversation::Event::LoadFailed {
                generation,
                failure: ClientFailure::new(FailureKind::NotFound, "no such chat"),
            },
        ));
        let chat = shown(&app).expect("a thread on screen");
        assert_eq!(
            chat.missing.map(|missing| missing.title).as_deref(),
            Some("This thread is not here")
        );
    }
}
