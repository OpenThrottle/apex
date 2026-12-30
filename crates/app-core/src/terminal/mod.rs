//! The terminals of project actions (plan 69db36ec) and shell terminals (plan 74423800): the
//! bottom panel's model and each terminal's view model.
//!
//! The daemon owns the terminals, so they survive the app closing. [`Terminals`] keeps the list
//! fresh (`terminals.list`, then `terminals.subscribe`: started, exited and dismissed events),
//! knows which tab is in focus and whether the panel shows, and follows the focused terminal's
//! output while the panel is open. Its parts:
//!
//! - [`buffer`]: the bounded byte buffer a terminal's output goes into, and the registry a UI
//!   reads the bytes from (the view carries offsets, not bytes).
//! - [`view_model`]: one terminal's status, buffer, input, resize, stop and restart.
//! - [`key_row`]: the keys a phone's keyboard lacks, and what each sends.
//! - [`touch_menu`]: what a long-press on a touch screen's terminal offers.
//! - [`search`]: the find bar (⌘F) over the focused terminal's history and screen.

pub mod buffer;
pub mod key_row;
pub mod search;
pub mod touch_menu;
pub mod view_model;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ot_client::{
    TerminalEvent, TerminalExit, TerminalForeground, TerminalId, TerminalOutput, TerminalStatus,
    TerminalSummary,
};

pub use buffer::{BUFFER_CAP, ByteBuffer, TerminalBuffers, TerminalBytes};
pub use key_row::{KeyRowKey, apply_sticky_control, key_row, with_control};
pub use search::{TerminalSearch, TerminalSearchHit, TerminalSearchView, find_shortcut};
pub use touch_menu::{TerminalMenuAction, TerminalMenuItem, paste_disabled_reason, terminal_menu};
pub use view_model::{STOPPING_LABEL, TerminalView, TerminalViewModel, exit_label, status_text};

use crate::app::CommandPage;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::task::StepDirection;
use crate::toasts::Toast;
use ot_client::domain::{ChatId, CheckoutId, ProjectActionId};

/// The label of the panel's + button, the empty state's button and the palette's command.
pub const NEW_TERMINAL_LABEL: &str = "New terminal";

/// What the empty panel says.
pub const EMPTY_PANEL_TEXT: &str =
    "No terminals. Open one, or run an action from the palette or a thread's details.";

/// Why terminals and project actions are off on a paired device without the `terminal` scope.
pub const NO_ACCESS_REASON: &str =
    "This device needs Full access to use terminals and run project actions";

/// The New terminal shortcut (⌃⇧`), as written on `mac` or elsewhere.
#[must_use]
pub fn new_terminal_shortcut(mac: bool) -> String {
    if mac {
        "⌃⇧`".to_owned()
    } else {
        "Ctrl+Shift+`".to_owned()
    }
}

/// The shortcut that selects a terminal's whole scrollback and screen (⌘A), as written on `mac` or
/// elsewhere (Ctrl+Shift+A: Ctrl+A belongs to the shell there).
#[must_use]
pub fn select_all_shortcut(mac: bool) -> String {
    if mac {
        "⌘A".to_owned()
    } else {
        "Ctrl+Shift+A".to_owned()
    }
}

/// A key a line-editing chord is made on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordKey {
    Left,
    Right,
    Up,
    Down,
    Backspace,
}

impl ChordKey {
    /// The DOM `KeyboardEvent.key` the Dioxus widget sees.
    #[must_use]
    pub fn dom_key(self) -> &'static str {
        match self {
            Self::Left => "ArrowLeft",
            Self::Right => "ArrowRight",
            Self::Up => "ArrowUp",
            Self::Down => "ArrowDown",
            Self::Backspace => "Backspace",
        }
    }
}

/// What a line-editing chord does in a terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChordAction {
    /// Send these bytes to the shell.
    Send { bytes: Vec<u8> },
    /// Scroll the scrollback to its oldest line. Sends nothing.
    ScrollToTop,
    /// Scroll the scrollback to the prompt. Sends nothing.
    ScrollToBottom,
}

/// A macOS line-editing chord: ⌘ or ⌥ held with `key`, and no other modifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalChord {
    pub key: ChordKey,
    /// ⌘ held. Only on macOS: elsewhere the meta key is not a chord modifier.
    pub meta: bool,
    /// ⌥ held.
    pub alt: bool,
    pub action: ChordAction,
}

/// The line-editing chords of both terminals (plan a80e5bd0), as Terminal.app and iTerm2's natural
/// text editing map them: readline and zle control bytes, not new features. ⌘← is ^A, ⌘→ is ^E,
/// ⌘⌫ is ^U and ⌥⌫ is ^W; ⌥← and ⌥→ move by word (ESC b, ESC f); ⌘↑ and ⌘↓ scroll to the top and
/// the bottom. Every other ⌘ chord belongs to the app (⌘C, ⌘V, ⌘W, ⌘J, …), which gives ⌘K back to
/// the Dioxus terminal to clear its screen and scrollback. The Dioxus and
/// SwiftUI terminals both read this, so they cannot drift.
#[must_use]
pub fn terminal_chords() -> Vec<TerminalChord> {
    let send = |key, meta, alt, bytes: &[u8]| TerminalChord {
        key,
        meta,
        alt,
        action: ChordAction::Send {
            bytes: bytes.to_vec(),
        },
    };
    let scroll = |key, action| TerminalChord {
        key,
        meta: true,
        alt: false,
        action,
    };
    vec![
        send(ChordKey::Left, true, false, b"\x01"),
        send(ChordKey::Right, true, false, b"\x05"),
        send(ChordKey::Backspace, true, false, b"\x15"),
        send(ChordKey::Backspace, false, true, b"\x17"),
        send(ChordKey::Left, false, true, b"\x1bb"),
        send(ChordKey::Right, false, true, b"\x1bf"),
        scroll(ChordKey::Up, ChordAction::ScrollToTop),
        scroll(ChordKey::Down, ChordAction::ScrollToBottom),
    ]
}

/// The action of the chord made of `key` with exactly `meta` and `alt` held (and no Ctrl or
/// Shift, which the caller checks); `None` when the chord is not in [`terminal_chords`].
#[must_use]
pub fn terminal_chord(key: ChordKey, meta: bool, alt: bool) -> Option<ChordAction> {
    terminal_chords()
        .into_iter()
        .find(|chord| chord.key == key && chord.meta == meta && chord.alt == alt)
        .map(|chord| chord.action)
}

/// The close confirm's question (decision 6 of plan 01a2445b), as Terminal.app asks it.
pub const CLOSE_CONFIRM_TITLE: &str = "Terminate the running process in this tab?";

/// The close confirm's destructive, default button.
pub const CLOSE_CONFIRM_LABEL: &str = "Terminate";

/// The close confirm's Cancel button (Esc).
pub const CLOSE_CANCEL_LABEL: &str = "Cancel";

/// What the close confirm says closing ends: the job by name (`vim`), else generically.
#[must_use]
pub fn close_confirm_message(process: Option<&str>) -> String {
    match process.map(str::trim).filter(|p| !p.is_empty()) {
        Some(process) => format!("Closing it will end {process}."),
        None => "Closing it will end the process running in it.".to_owned(),
    }
}

/// How long before the terminal list resubscribes after its stream ended on its own.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

/// What can happen to the terminals.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `terminals.list` answered.
    Loaded(Vec<TerminalSummary>),
    LoadFailed(ClientFailure),
    /// The list stream `generation` is established: read the list now, so nothing between the
    /// list and the stream is missed.
    Subscribed {
        generation: u64,
    },
    SubscribeFailed {
        generation: u64,
        failure: ClientFailure,
    },
    Changed {
        generation: u64,
        event: TerminalEvent,
    },
    StreamEnded {
        generation: u64,
    },
    /// `actions.run` from thread `chat_id` answered: the terminal to show.
    Ran {
        chat_id: Option<ChatId>,
        outcome: Result<TerminalSummary, ClientFailure>,
    },
    /// `terminals.open` answered: the new shell to show.
    Opened(Result<TerminalSummary, ClientFailure>),
    /// `terminals.restart` answered with the terminal that replaced `old`.
    Restarted {
        old: TerminalId,
        outcome: Result<TerminalSummary, ClientFailure>,
    },
    /// `terminals.stop` answered: the daemon has signalled the terminal, which has not ended yet.
    Stopped {
        id: TerminalId,
        outcome: Result<TerminalSummary, ClientFailure>,
    },
    Dismissed {
        id: TerminalId,
        outcome: Result<(), ClientFailure>,
    },
    /// `terminals.foreground` answered, for closing shell `id`.
    Foreground {
        id: TerminalId,
        outcome: Result<TerminalForeground, ClientFailure>,
    },
    /// Typing or resizing was refused.
    WriteFailed(ClientFailure),
    /// One item of terminal `terminal_id`'s output, from attach number `generation`.
    Output {
        terminal_id: TerminalId,
        generation: u64,
        item: TerminalOutput,
    },
    OutputFailed {
        terminal_id: TerminalId,
        generation: u64,
        failure: ClientFailure,
    },
    OutputEnded {
        terminal_id: TerminalId,
        generation: u64,
    },
    /// The find bar's typing paused (`Effect::TerminalSearchDebounce`).
    SearchDebounced {
        token: u64,
    },
    /// `terminals.search` answered search number `generation`.
    Searched {
        generation: u64,
        outcome: Result<ot_client::TerminalSearchResult, ClientFailure>,
    },
}

/// One tab of the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalTabView {
    pub terminal_id: String,
    /// The action's name (the command's first line when the action is gone), or the shell's title:
    /// what its program set, else `zsh · apex`.
    pub title: String,
    /// The checkout it runs in.
    pub subtitle: Option<String>,
    /// The program in the foreground of a shell (`vim`), drawn beside the title; none while the
    /// shell is idle.
    pub program: Option<String>,
    pub running: bool,
    /// Something is running in it: the dot pulses (an idle shell is `running` but not `busy`).
    pub busy: bool,
    /// "Running", "Open", "Stopping…", "Done", "Failed (2)" or "Stopped".
    pub status_label: String,
    pub tone: Tone,
    pub focused: bool,
    /// The tab's close button works (it stops a running terminal and removes the tab).
    pub can_dismiss: bool,
}

/// The confirm before closing a shell whose foreground job is not the shell (plan 01a2445b), ready
/// to draw as a modal: Terminate (destructive, the default: `Intent::ConfirmCloseTerminal`) and
/// Cancel (Esc: `Intent::CancelCloseTerminal`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCloseConfirmView {
    /// The shell it would close, echoed back by both intents.
    pub terminal_id: String,
    /// "Terminate the running process in this tab?"
    pub title: String,
    /// "Closing it will end vim.", or a generic line when the job has no name.
    pub message: String,
    /// The tab it is about, by its title (`zsh · apex`).
    pub detail: String,
    /// The job's name (`vim`), when the daemon knows it.
    pub process: Option<String>,
    /// "Terminate".
    pub confirm_label: String,
    /// "Cancel".
    pub cancel_label: String,
}

/// The bottom panel, ready to draw (`AppView::terminal_panel`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalPanelView {
    /// The panel is shown (`Intent::ToggleTerminalPanel`).
    pub open: bool,
    /// A thread is on screen, so a selection can go to its message
    /// (`Intent::AddTerminalExcerpt`).
    pub can_add_to_chat: bool,
    /// One per terminal, in start order.
    pub tabs: Vec<TerminalTabView>,
    /// The focused tab's terminal id.
    pub focused: Option<String>,
    /// The focused terminal.
    pub terminal: Option<TerminalView>,
    /// How many terminals are busy (a shell sitting at its prompt is not), for a badge on the panel's toggle.
    pub running_count: u32,
    /// The terminal list could not be read.
    pub banner: Option<String>,
    /// The terminal list is from the cache or the daemon is unreachable.
    pub stale: bool,
    /// What the empty panel says beside its New terminal button.
    pub empty_text: String,
    /// The + button's and the empty state's label, "New terminal".
    pub new_terminal_label: String,
    /// The New terminal shortcut on macOS, "⌃⇧`", for the button's tooltip.
    pub new_terminal_shortcut: String,
    /// New terminal works (`Intent::NewTerminal`); it is off while offline and on a paired device
    /// without Full access.
    pub can_new_terminal: bool,
    pub new_terminal_disabled_reason: Option<String>,
    /// A terminal tab is focused, so ⌘W in a terminal closes it (`Intent::CloseFocusedTerminal`).
    pub can_close_focused: bool,
    /// There is another tab to move to (`Intent::StepTerminal`).
    pub can_step: bool,
    /// A terminal is focused, so the find bar can open (`Intent::OpenTerminalSearch`).
    pub can_find: bool,
    /// The find shortcut on macOS, "⌘F", for the find button's tooltip.
    pub find_shortcut: String,
    /// The find bar, while it is open.
    pub search: Option<TerminalSearchView>,
    /// Closing a busy shell waits on this answer, while it is asked.
    pub close_confirm: Option<TerminalCloseConfirmView>,
}

/// A close waiting on the user's answer: the shell and its foreground job's name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingClose {
    id: TerminalId,
    process: Option<String>,
}

/// What names a terminal's tab: the action and the checkout, when the app knows them.
pub(crate) struct Labels<'a> {
    pub title: &'a dyn Fn(&TerminalSummary) -> String,
    pub subtitle: &'a dyn Fn(&TerminalSummary) -> Option<String>,
}

/// Events seen on the list stream before the list itself arrived: they are newer than the list
/// when they name a terminal it still shows.
#[derive(Debug, Default)]
struct Seen {
    exits: HashMap<TerminalId, TerminalExit>,
    dismissed: HashSet<TerminalId>,
    /// Those whose preview answered.
    previews: HashSet<TerminalId>,
}

/// A run from this app whose preview opens here once it answers (plan 01a2bf50): `actions.run` was
/// sent by this app, so no other one opens it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AwaitedPreview {
    terminal_id: TerminalId,
    pub action_id: ProjectActionId,
    pub checkout_id: CheckoutId,
    /// The thread it was run from.
    pub chat_id: Option<ChatId>,
    pub url: String,
    /// It did not answer yet when the run did: a tab that shows it holds what was there before.
    pub fresh: bool,
}

/// The shell a panel starts by itself when its toggle opens it with no terminal to show (plan
/// 01a25804), so nobody lands on the empty panel and has to press +.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum FirstShell {
    #[default]
    No,
    /// Owed, once the list is known to be empty: the panel may have opened before the list came.
    Wanted,
    /// Asked of the daemon and not answered yet: closing and reopening the panel asks no second.
    Asked,
}

/// The panel and its terminals.
#[derive(Debug)]
pub struct Terminals {
    buffers: Arc<TerminalBuffers>,
    /// In start order.
    models: Vec<TerminalViewModel>,
    loaded: bool,
    open: bool,
    focused: Option<TerminalId>,
    online: bool,
    /// Counts list streams, so an event of an older one is dropped.
    list_generation: u64,
    /// Counts output attaches.
    attach_generation: u64,
    /// The model whose output is being followed.
    attached: Option<TerminalId>,
    seen: Option<Seen>,
    banner: Option<String>,
    search: TerminalSearch,
    /// The close confirm on screen (plan 01a2445b).
    pending_close: Option<PendingClose>,
    first_shell: FirstShell,
    /// What to type at the prompt of the shell being opened (Open in Terminal), once it is.
    typing: Option<String>,
    /// The runs whose previews open here.
    previews: Vec<AwaitedPreview>,
    /// The daemon is reached as a paired device, whose access may leave terminals out.
    remote: bool,
    /// The daemon refused this device its terminals: nothing is asked again until the next
    /// connection (changing a device's access closes the one it has).
    no_access: bool,
}

impl Terminals {
    #[must_use]
    pub fn new(buffers: Arc<TerminalBuffers>) -> Self {
        Self {
            buffers,
            models: Vec::new(),
            loaded: false,
            open: false,
            focused: None,
            first_shell: FirstShell::No,
            online: false,
            list_generation: 0,
            attach_generation: 0,
            attached: None,
            seen: None,
            banner: None,
            search: TerminalSearch::default(),
            pending_close: None,
            typing: None,
            previews: Vec::new(),
            remote: false,
            no_access: false,
        }
    }

    /// Whether the app is a paired client of its daemon.
    pub(crate) const fn set_remote(&mut self, remote: bool) {
        self.remote = remote;
    }

    /// Why nothing can be opened or run now: the daemon is away, or this device may not.
    pub(crate) fn unavailable(&self) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if self.no_access {
            Some(NO_ACCESS_REASON)
        } else {
            None
        }
    }

    /// Connected as a paired device that may not use terminals or change and run actions.
    pub(crate) const fn is_refused(&self) -> bool {
        self.online && self.no_access
    }

    /// Whether `failure` is the daemon leaving terminals out of what this paired device may do. A
    /// local client has every method, so for it a missing one means an older daemon.
    fn is_no_access(&self, failure: &ClientFailure) -> bool {
        self.remote && failure.kind == FailureKind::MethodNotFound
    }

    /// The daemon has no terminals for this device: forget those shown, and ask for none.
    fn lose_access(&mut self) {
        self.no_access = true;
        self.loaded = true;
        self.seen = None;
        self.first_shell = FirstShell::No;
        self.typing = None;
        let ids: Vec<TerminalId> = self.models.iter().map(|m| m.id().clone()).collect();
        for id in ids {
            self.drop_model(&id);
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            // An answer that was owed may never come, and a shell is not started on reconnect.
            self.first_shell = FirstShell::No;
        }
        for model in &mut self.models {
            model.set_online(online);
        }
    }

    /// Every terminal's summary, in start order.
    pub(crate) fn summaries(&self) -> impl Iterator<Item = &TerminalSummary> {
        self.models.iter().map(TerminalViewModel::summary)
    }

    /// The terminal model of `id`.
    #[must_use]
    pub fn model(&self, id: &TerminalId) -> Option<&TerminalViewModel> {
        self.models.iter().find(|m| m.id() == id)
    }

    fn model_mut(&mut self, id: &TerminalId) -> Option<&mut TerminalViewModel> {
        self.models.iter_mut().find(|m| m.id() == id)
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    #[must_use]
    pub const fn focused(&self) -> Option<&TerminalId> {
        self.focused.as_ref()
    }

    /// A new connection: follow the list afresh and attach the focused terminal again.
    pub(crate) fn reconnect(&mut self) -> Vec<Effect> {
        self.list_generation += 1;
        self.seen = Some(Seen::default());
        self.no_access = false;
        self.attached = None;
        for model in &mut self.models {
            model.detach();
            model.forget_size();
        }
        let mut effects = vec![Effect::SubscribeTerminals {
            generation: self.list_generation,
            delay: Duration::ZERO,
        }];
        effects.extend(self.follow());
        effects
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = match event {
            Event::Loaded(list) => {
                self.loaded = true;
                self.reconcile(list);
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                self.banner = failure.display();
                Vec::new()
            }
            Event::Subscribed { generation } => {
                if generation == self.list_generation {
                    vec![Effect::LoadTerminals]
                } else {
                    Vec::new()
                }
            }
            Event::SubscribeFailed {
                generation,
                failure,
            } => {
                if generation != self.list_generation {
                    Vec::new()
                } else if self.is_no_access(&failure) {
                    // Asking again would be refused again.
                    self.lose_access();
                    Vec::new()
                } else if !failure.is_unanswered() {
                    // Not the connection: try the stream again.
                    self.list_generation += 1;
                    vec![Effect::SubscribeTerminals {
                        generation: self.list_generation,
                        delay: RESUBSCRIBE_DELAY,
                    }]
                } else {
                    Vec::new()
                }
            }
            Event::Changed { generation, event } => {
                if generation == self.list_generation {
                    self.changed(event)
                } else {
                    Vec::new()
                }
            }
            Event::StreamEnded { generation } => {
                if generation == self.list_generation && self.online {
                    self.list_generation += 1;
                    self.seen = Some(Seen::default());
                    vec![Effect::SubscribeTerminals {
                        generation: self.list_generation,
                        delay: RESUBSCRIBE_DELAY,
                    }]
                } else {
                    Vec::new()
                }
            }
            Event::Ran { chat_id, outcome } => {
                if let Ok(summary) = &outcome {
                    self.await_preview(summary, chat_id);
                }
                self.shown(outcome, "Could not run the action")
            }
            Event::Opened(outcome) => {
                self.first_shell = FirstShell::No;
                let opened = outcome.as_ref().ok().map(|summary| summary.id.clone());
                let typing = self.typing.take();
                let mut effects = self.shown(outcome, "Could not open a terminal");
                // The command goes to the prompt without a newline: the user runs it.
                if let (Some(id), Some(command)) = (opened, typing) {
                    effects.extend(self.input(&id, command.into_bytes()));
                }
                effects
            }
            Event::Restarted { old, outcome } => {
                let replaced = outcome.is_ok();
                let effects = self.shown(outcome, "Could not restart the terminal");
                // The replaced one is dismissed by the daemon's own event too.
                if replaced {
                    self.drop_model(&old);
                }
                effects
            }
            Event::Stopped { id, outcome } => match outcome {
                Ok(summary) => {
                    self.upsert(summary);
                    Vec::new()
                }
                Err(failure) => {
                    // The terminal runs on: bring input and Stop back.
                    if let Some(model) = self.model_mut(&id) {
                        model.stop_failed();
                    }
                    Toast::action_failed("Could not stop the terminal", &failure)
                }
            },
            Event::Dismissed { id, outcome } => match outcome {
                Ok(()) => {
                    self.drop_model(&id);
                    Vec::new()
                }
                // Already gone (the daemon closes a clean shell itself): nothing to say.
                Err(failure) if failure.kind == FailureKind::NotFound => {
                    self.drop_model(&id);
                    Vec::new()
                }
                Err(failure) => Toast::action_failed("Could not close the terminal", &failure),
            },
            Event::Foreground { id, outcome } => self.foreground_answered(id, outcome),
            // Typing or resizing again would fail the same way: one toast, replaced in place.
            Event::WriteFailed(failure) => {
                if failure.is_unreachable() {
                    Vec::new()
                } else {
                    vec![Effect::Toast(
                        Toast::error_from("Could not write to the terminal", &failure)
                            .with_key("terminal-write"),
                    )]
                }
            }
            Event::Output {
                terminal_id,
                generation,
                item,
            } => {
                if let Some(model) = self.model_mut(&terminal_id) {
                    model.output(generation, item);
                }
                Vec::new()
            }
            Event::OutputFailed {
                terminal_id,
                generation,
                failure,
            } => {
                if let Some(model) = self.model_mut(&terminal_id) {
                    model.output_failed(generation, &failure);
                }
                Vec::new()
            }
            Event::OutputEnded {
                terminal_id,
                generation,
            } => {
                let resume = self
                    .model_mut(&terminal_id)
                    .is_some_and(|model| model.output_ended(generation));
                if resume && self.attached.as_ref() == Some(&terminal_id) {
                    // Follow it again from what the buffer holds, as a fresh attach.
                    self.attached = None;
                    return self.follow_output();
                }
                Vec::new()
            }
            Event::SearchDebounced { token } => {
                let mark = self.focused_mark();
                self.search.debounced(token, mark)
            }
            Event::Searched {
                generation,
                outcome,
            } => {
                self.search.answered(generation, outcome);
                Vec::new()
            }
        };
        effects.extend(self.close_ended_shells());
        self.drop_stale_close();
        effects.extend(self.follow());
        effects
    }

    /// `terminals.foreground` answered for closing `id`: close an idle shell at once, ask about a
    /// busy one, and ask too when the daemon could not say (decision 5 of plan 01a2445b). A shell
    /// that ended or went away meanwhile needs neither.
    fn foreground_answered(
        &mut self,
        id: TerminalId,
        outcome: Result<TerminalForeground, ClientFailure>,
    ) -> Vec<Effect> {
        if !self.model(&id).is_some_and(TerminalViewModel::is_running) {
            return Vec::new();
        }
        match outcome {
            Ok(foreground) if !foreground.busy => {
                if self.pending_close.as_ref().is_some_and(|p| p.id == id) {
                    self.pending_close = None;
                }
                self.dismiss_now(&id)
            }
            Ok(foreground) => {
                self.pending_close = Some(PendingClose {
                    id,
                    process: foreground.process,
                });
                Vec::new()
            }
            Err(_) => {
                self.pending_close = Some(PendingClose { id, process: None });
                Vec::new()
            }
        }
    }

    /// Forget the close confirm when its shell has ended or gone.
    fn drop_stale_close(&mut self) {
        let stale = self
            .pending_close
            .as_ref()
            .is_some_and(|p| !self.model(&p.id).is_some_and(TerminalViewModel::is_running));
        if stale {
            self.pending_close = None;
        }
    }

    /// Close the tab of every shell that has ended, by Stop, `exit`, ⌃D or a crash (plan a80e5bd0):
    /// the tab goes at once, the neighbour takes the focus, and the daemon is told to forget it
    /// (it already did for a clean exit). A project action keeps its tab and its output.
    fn close_ended_shells(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let ended: Vec<TerminalId> = self
            .models
            .iter()
            .filter(|m| m.is_shell() && !m.is_running())
            .map(|m| m.id().clone())
            .collect();
        ended
            .into_iter()
            .map(|id| {
                self.drop_model(&id);
                Effect::DismissTerminal { terminal_id: id }
            })
            .collect()
    }

    /// Replace the list with the daemon's, keeping what the stream said since.
    fn reconcile(&mut self, list: Vec<TerminalSummary>) {
        let seen = self.seen.take().unwrap_or_default();
        let ids: HashSet<TerminalId> = list.iter().map(|s| s.id.clone()).collect();
        let gone: Vec<TerminalId> = self
            .models
            .iter()
            .map(|m| m.id().clone())
            .filter(|id| !ids.contains(id))
            .collect();
        for id in gone {
            self.drop_model(&id);
        }
        for mut summary in list {
            if seen.dismissed.contains(&summary.id) {
                continue;
            }
            summary.preview_ready |= seen.previews.contains(&summary.id);
            if let Some(exit) = seen.exits.get(&summary.id) {
                summary.status = TerminalStatus::Exited { exit: exit.clone() };
            }
            self.upsert(summary);
        }
        // Those the stream already dropped before the list arrived stay dropped.
        for id in &seen.dismissed {
            self.drop_model(id);
        }
        // Start order, whatever order the events came in.
        self.models.sort_by_key(|m| m.summary().started_at);
    }

    fn changed(&mut self, event: TerminalEvent) -> Vec<Effect> {
        match event {
            TerminalEvent::Started { terminal } => {
                if let Some(seen) = &mut self.seen {
                    seen.dismissed.remove(&terminal.id);
                }
                self.upsert(terminal);
            }
            TerminalEvent::Exited { id, exit } => {
                if let Some(seen) = &mut self.seen {
                    seen.exits.insert(id.clone(), exit.clone());
                }
                if let Some(model) = self.model_mut(&id) {
                    model.set_exit(exit);
                }
            }
            TerminalEvent::Busy { id, busy } => {
                if let Some(model) = self.model_mut(&id) {
                    model.set_busy(busy);
                }
            }
            TerminalEvent::Retitled { id, title, program } => {
                if let Some(model) = self.model_mut(&id) {
                    model.set_title(title, program);
                }
            }
            TerminalEvent::Urls { id, urls } => {
                if let Some(model) = self.model_mut(&id) {
                    model.set_urls(urls);
                }
            }
            TerminalEvent::Preview { id, ready } => {
                if let Some(seen) = &mut self.seen {
                    if ready {
                        seen.previews.insert(id.clone());
                    } else {
                        seen.previews.remove(&id);
                    }
                }
                if let Some(model) = self.model_mut(&id) {
                    model.set_preview_ready(ready);
                }
                if !ready {
                    self.previews.retain(|preview| preview.terminal_id != id);
                }
            }
            TerminalEvent::OpenedUrl {
                id,
                chat_id,
                tab_id,
                url,
            } => {
                return vec![Effect::RouteCommandPage(CommandPage {
                    terminal_id: id,
                    chat_id,
                    tab_id,
                    url,
                })];
            }
            TerminalEvent::Dismissed { id } => {
                if let Some(seen) = &mut self.seen {
                    seen.dismissed.insert(id.clone());
                }
                self.drop_model(&id);
            }
        }
        Vec::new()
    }

    fn await_preview(&mut self, summary: &TerminalSummary, chat_id: Option<ChatId>) {
        self.previews
            .retain(|preview| preview.terminal_id != summary.id);
        if let (Some(url), Some(action_id), Some(checkout_id)) = (
            summary.preview_url.as_deref(),
            summary.action_id,
            summary.checkout_id,
        ) {
            self.previews.push(AwaitedPreview {
                terminal_id: summary.id.clone(),
                action_id,
                checkout_id,
                chat_id,
                url: crate::dev_servers::browsable_url(url),
                fresh: !summary.preview_ready,
            });
        }
    }

    /// The previews to open now: those that answered, from no thread or from `focused`. One of
    /// another thread waits until that thread is on screen again. Each is given once.
    pub(crate) fn take_previews(&mut self, focused: Option<ChatId>) -> Vec<AwaitedPreview> {
        let models = &self.models;
        let model = |id: &TerminalId| models.iter().find(|m| m.id() == id);
        self.previews.retain(|preview| {
            model(&preview.terminal_id)
                .is_some_and(|m| crate::dev_servers::preview_action(m.summary()).is_some())
        });
        self.previews
            .extract_if(.., |preview| {
                (preview.chat_id.is_none() || preview.chat_id == focused)
                    && model(&preview.terminal_id).is_some_and(|m| m.summary().preview_ready)
            })
            .collect()
    }

    /// A run or restart answered: show that terminal.
    fn shown(
        &mut self,
        outcome: Result<TerminalSummary, ClientFailure>,
        failed: &str,
    ) -> Vec<Effect> {
        match outcome {
            Ok(summary) => {
                let id = summary.id.clone();
                if let Some(seen) = &mut self.seen {
                    seen.dismissed.remove(&id);
                }
                self.upsert(summary);
                self.banner = None;
                self.focused = Some(id);
                self.open = true;
                Vec::new()
            }
            // Asked before the list stream's own refusal arrived.
            Err(failure) if self.is_no_access(&failure) => {
                self.lose_access();
                vec![Effect::Toast(Toast::error(
                    failed,
                    NO_ACCESS_REASON.to_owned(),
                ))]
            }
            Err(failure) => Toast::action_failed(failed, &failure),
        }
    }

    fn upsert(&mut self, summary: TerminalSummary) {
        let online = self.online;
        if let Some(model) = self.model_mut(&summary.id.clone()) {
            model.set_summary(summary);
            return;
        }
        let mut model = TerminalViewModel::new(summary, &self.buffers);
        model.set_online(online);
        self.models.push(model);
    }

    /// Forget a terminal. When it was in focus, the tab beside it takes the focus.
    fn drop_model(&mut self, id: &TerminalId) {
        let Some(at) = self.models.iter().position(|m| m.id() == id) else {
            return;
        };
        let model = self.models.remove(at);
        model.close();
        if self.pending_close.as_ref().is_some_and(|p| p.id == *id) {
            self.pending_close = None;
        }
        if self.attached.as_ref() == Some(id) {
            self.attached = None;
        }
        if self.focused.as_ref() == Some(id) {
            self.focused = self
                .models
                .get(at)
                .or_else(|| self.models.last())
                .map(|m| m.id().clone());
        }
    }

    /// Follow the output of the focused terminal while the panel is open, and of no other; and
    /// point an open find bar at it.
    fn follow(&mut self) -> Vec<Effect> {
        let mut effects = self.follow_output();
        let focused = self.focused.clone().filter(|id| self.model(id).is_some());
        let mark = self.focused_mark();
        effects.extend(self.search.retarget(focused.as_ref(), mark));
        effects
    }

    /// Where the focused terminal's buffer stands, for the find bar.
    fn focused_mark(&self) -> Option<search::Mark> {
        self.focused
            .as_ref()
            .and_then(|id| self.model(id))
            .map(TerminalViewModel::mark)
    }

    fn follow_output(&mut self) -> Vec<Effect> {
        let want = (self.open && self.online && self.loaded)
            .then(|| self.focused.clone())
            .flatten()
            .filter(|id| self.model(id).is_some());
        let mut effects = Vec::new();
        if self.attached != want {
            if let Some(old) = self.attached.take() {
                if let Some(model) = self.model_mut(&old) {
                    model.detach();
                }
                effects.push(Effect::UnsubscribeTerminalOutput);
            }
            if let Some(id) = want {
                self.attach_generation += 1;
                let generation = self.attach_generation;
                if let Some(model) = self.model_mut(&id) {
                    effects.extend(model.attach(generation));
                }
                self.attached = Some(id);
            }
        }
        effects
    }

    // ----- what the user does -----

    /// Show or hide the panel. Showing it with no terminal owes a shell: see
    /// [`Self::take_first_shell`].
    pub(crate) fn toggle(&mut self) -> Vec<Effect> {
        self.open = !self.open;
        self.banner = None;
        if !self.open {
            self.search.close();
        }
        if self.first_shell != FirstShell::Asked {
            self.first_shell =
                if self.open && self.unavailable().is_none() && self.models.is_empty() {
                    FirstShell::Wanted
                } else {
                    FirstShell::No
                };
        }
        if self.open && self.focused.is_none() {
            self.focused = self.models.last().map(|m| m.id().clone());
        }
        self.follow()
    }

    /// Whether to start the shell the toggle owes, now: the panel is still open, and the list is
    /// current (read since the last connect) and empty. True once per shell; a terminal that
    /// showed up meanwhile settles the debt instead. The caller opens the shell, since it knows
    /// which folder "current" is.
    pub(crate) fn take_first_shell(&mut self) -> bool {
        if self.first_shell != FirstShell::Wanted {
            return false;
        }
        if !self.open || !self.models.is_empty() {
            self.first_shell = FirstShell::No;
            return false;
        }
        if !(self.online && self.loaded && self.seen.is_none()) {
            return false;
        }
        self.first_shell = FirstShell::Asked;
        true
    }

    pub(crate) fn focus(&mut self, id: &TerminalId) -> Vec<Effect> {
        if self.model(id).is_some() {
            self.focused = Some(id.clone());
        }
        self.follow()
    }

    /// Focus a terminal with the panel open.
    pub(crate) fn show(&mut self, id: &TerminalId) -> Vec<Effect> {
        self.open = true;
        self.focus(id)
    }

    /// Open a new shell in `checkout_id`'s folder (the home folder without one) from thread
    /// `chat_id`, showing the panel.
    pub(crate) fn open_shell(
        &mut self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> Vec<Effect> {
        if let Some(reason) = self.unavailable() {
            let mut effects = vec![Effect::Toast(Toast::error(
                "Could not open a terminal",
                reason.to_owned(),
            ))];
            self.open = true;
            effects.extend(self.follow());
            return effects;
        }
        self.open = true;
        self.banner = None;
        let mut effects = vec![Effect::OpenTerminal {
            checkout_id,
            chat_id,
        }];
        effects.extend(self.follow());
        effects
    }

    /// Open a new shell in `checkout_id`'s folder, as [`Self::open_shell`], and type `command` at
    /// its prompt once it is open, without running it.
    pub(crate) fn open_shell_typing(
        &mut self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
        command: String,
    ) -> Vec<Effect> {
        let effects = self.open_shell(checkout_id, chat_id);
        if effects
            .iter()
            .any(|e| matches!(e, Effect::OpenTerminal { .. }))
        {
            self.typing = Some(command);
        }
        effects
    }

    /// Focus the tab before or after the focused one, wrapping at both ends.
    pub(crate) fn step(&mut self, direction: StepDirection) -> Vec<Effect> {
        let count = self.models.len();
        if count < 2 {
            return Vec::new();
        }
        let at = self
            .focused
            .as_ref()
            .and_then(|id| self.models.iter().position(|m| m.id() == id))
            .unwrap_or(0);
        let next = match direction {
            StepDirection::Previous => (at + count - 1) % count,
            StepDirection::Next => (at + 1) % count,
        };
        self.focused = Some(self.models[next].id().clone());
        self.follow()
    }

    /// ⌘F: open the find bar over the focused terminal (the panel opens with it), or bring the
    /// keyboard back to the field when it is open.
    pub(crate) fn open_search(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        if !self.open {
            effects.extend(self.toggle());
        }
        let focused = self.focused.clone().filter(|id| self.model(id).is_some());
        let Some(focused) = focused else {
            return effects;
        };
        let mark = self.focused_mark();
        effects.extend(self.search.open(Some(&focused), mark));
        effects
    }

    /// Esc in the find bar.
    pub(crate) fn close_search(&mut self) {
        self.search.close();
    }

    pub(crate) fn set_search_query(&mut self, query: String) -> Vec<Effect> {
        self.search.set_query(query)
    }

    pub(crate) fn set_search_case_sensitive(&mut self, on: bool) -> Vec<Effect> {
        self.search.set_case_sensitive(on)
    }

    /// Enter or ⇧Enter in the find bar.
    pub(crate) fn step_search(&mut self, direction: StepDirection) -> Vec<Effect> {
        let mark = self.focused_mark();
        self.search.step(direction, mark)
    }

    /// Close the focused terminal's tab.
    pub(crate) fn close_focused(&self) -> Vec<Effect> {
        self.focused
            .as_ref()
            .map_or_else(Vec::new, |id| self.dismiss(id))
    }

    pub(crate) fn input(&self, id: &TerminalId, data: Vec<u8>) -> Vec<Effect> {
        self.model(id).map_or_else(Vec::new, |m| m.input(data))
    }

    pub(crate) fn resize(&mut self, id: &TerminalId, rows: u16, cols: u16) -> Vec<Effect> {
        self.model_mut(id)
            .map_or_else(Vec::new, |m| m.resize(rows, cols))
    }

    /// See [`TerminalViewModel::claim_size`].
    pub(crate) fn claim_size(&mut self, id: &TerminalId, rows: u16, cols: u16) -> Vec<Effect> {
        self.model_mut(id)
            .map_or_else(Vec::new, |m| m.claim_size(rows, cols))
    }

    /// Clear `id` (⌘K) on the daemon, so every widget showing it redraws from the cleared screen.
    pub(crate) fn clear(&self, id: &TerminalId) -> Vec<Effect> {
        self.model(id)
            .map_or_else(Vec::new, TerminalViewModel::clear)
    }

    /// Stop `id`: it reads "Stopping…" and takes no input from this moment, before the daemon
    /// answers (plan a80e5bd0).
    pub(crate) fn stop(&mut self, id: &TerminalId) -> Vec<Effect> {
        self.model_mut(id)
            .map_or_else(Vec::new, TerminalViewModel::stop)
    }

    pub(crate) fn restart(&self, id: &TerminalId) -> Vec<Effect> {
        self.model(id)
            .map_or_else(Vec::new, TerminalViewModel::restart)
    }

    /// Close `id`'s tab. A running shell asks the daemon what holds its foreground first, and
    /// closes once that says idle or the user confirms (plan 01a2445b); an action, a shell already
    /// stopping and an ended shell close at once.
    pub(crate) fn dismiss(&self, id: &TerminalId) -> Vec<Effect> {
        let Some(model) = self.model(id) else {
            return Vec::new();
        };
        if self.online && model.is_shell() && model.is_running() && !model.is_stopping() {
            vec![Effect::CheckTerminalForeground {
                terminal_id: id.clone(),
            }]
        } else {
            self.dismiss_now(id)
        }
    }

    fn dismiss_now(&self, id: &TerminalId) -> Vec<Effect> {
        if self.online && self.model(id).is_some() {
            vec![Effect::DismissTerminal {
                terminal_id: id.clone(),
            }]
        } else {
            Vec::new()
        }
    }

    /// Terminate in the close confirm: close the shell it asked about.
    pub(crate) fn confirm_close(&mut self, id: &TerminalId) -> Vec<Effect> {
        if self.pending_close.as_ref().is_none_or(|p| p.id != *id) {
            return Vec::new();
        }
        self.pending_close = None;
        self.dismiss_now(id)
    }

    /// Cancel (or Esc) in the close confirm: the shell runs on.
    pub(crate) fn cancel_close(&mut self, id: &TerminalId) {
        if self.pending_close.as_ref().is_some_and(|p| p.id == *id) {
            self.pending_close = None;
        }
    }

    /// A run could not start: say why, with the panel open.
    pub(crate) fn refuse(&mut self, message: String) -> Vec<Effect> {
        self.open = true;
        let mut effects = vec![Effect::Toast(Toast::error(
            "Could not run the action",
            message,
        ))];
        effects.extend(self.follow());
        effects
    }

    // ----- the view -----

    /// The panel, with `labels` naming each tab.
    pub(crate) fn view(&self, labels: &Labels<'_>) -> TerminalPanelView {
        let tabs = self
            .models
            .iter()
            .map(|model| {
                let summary = model.summary();
                let (status_label, tone) = model.status();
                TerminalTabView {
                    terminal_id: summary.id.to_string(),
                    title: (labels.title)(summary),
                    subtitle: (labels.subtitle)(summary),
                    program: summary.program.clone(),
                    running: model.is_running(),
                    busy: model.is_busy(),
                    status_label,
                    tone,
                    focused: self.focused.as_ref() == Some(&summary.id),
                    can_dismiss: self.online,
                }
            })
            .collect();
        let terminal = self
            .focused
            .as_ref()
            .and_then(|id| self.model(id))
            .map(|model| {
                let summary = model.summary();
                model.view(
                    &(labels.title)(summary),
                    (labels.subtitle)(summary).as_deref(),
                )
            });
        TerminalPanelView {
            can_add_to_chat: false,
            open: self.open,
            tabs,
            focused: self.focused.as_ref().map(ToString::to_string),
            terminal,
            running_count: u32::try_from(self.models.iter().filter(|m| m.is_busy()).count())
                .unwrap_or(u32::MAX),
            banner: self.banner.clone(),
            stale: !self.online || !self.loaded,
            empty_text: if self.no_access {
                NO_ACCESS_REASON
            } else {
                EMPTY_PANEL_TEXT
            }
            .to_owned(),
            new_terminal_label: NEW_TERMINAL_LABEL.to_owned(),
            new_terminal_shortcut: new_terminal_shortcut(true),
            can_new_terminal: self.unavailable().is_none(),
            new_terminal_disabled_reason: self.unavailable().map(str::to_owned),
            can_close_focused: self.online
                && self
                    .focused
                    .as_ref()
                    .is_some_and(|id| self.model(id).is_some()),
            can_step: self.models.len() > 1,
            can_find: self
                .focused
                .as_ref()
                .is_some_and(|id| self.model(id).is_some()),
            find_shortcut: find_shortcut(true),
            search: self.search.view(),
            close_confirm: self.close_confirm_view(labels),
        }
    }

    fn close_confirm_view(&self, labels: &Labels<'_>) -> Option<TerminalCloseConfirmView> {
        let pending = self.pending_close.as_ref()?;
        let summary = self.model(&pending.id)?.summary();
        Some(TerminalCloseConfirmView {
            terminal_id: pending.id.to_string(),
            title: CLOSE_CONFIRM_TITLE.to_owned(),
            message: close_confirm_message(pending.process.as_deref()),
            detail: (labels.title)(summary),
            process: pending.process.clone(),
            confirm_label: CLOSE_CONFIRM_LABEL.to_owned(),
            cancel_label: CLOSE_CANCEL_LABEL.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(key: ChordKey, meta: bool, alt: bool) -> Option<Vec<u8>> {
        match terminal_chord(key, meta, alt) {
            Some(ChordAction::Send { bytes }) => Some(bytes),
            _ => None,
        }
    }

    #[test]
    fn the_line_editing_chords_send_readline_bytes() {
        assert_eq!(bytes(ChordKey::Left, true, false), Some(vec![0x01]));
        assert_eq!(bytes(ChordKey::Right, true, false), Some(vec![0x05]));
        assert_eq!(bytes(ChordKey::Backspace, true, false), Some(vec![0x15]));
        assert_eq!(bytes(ChordKey::Backspace, false, true), Some(vec![0x17]));
        assert_eq!(bytes(ChordKey::Left, false, true), Some(b"\x1bb".to_vec()));
        assert_eq!(bytes(ChordKey::Right, false, true), Some(b"\x1bf".to_vec()));
    }

    #[test]
    fn command_up_and_down_scroll_and_send_nothing() {
        assert_eq!(
            terminal_chord(ChordKey::Up, true, false),
            Some(ChordAction::ScrollToTop)
        );
        assert_eq!(
            terminal_chord(ChordKey::Down, true, false),
            Some(ChordAction::ScrollToBottom)
        );
    }

    #[test]
    fn the_close_confirm_names_the_job_or_says_it_generically() {
        assert_eq!(
            close_confirm_message(Some("vim")),
            "Closing it will end vim."
        );
        assert_eq!(
            close_confirm_message(None),
            "Closing it will end the process running in it."
        );
        assert_eq!(
            close_confirm_message(Some("  ")),
            close_confirm_message(None)
        );
    }

    #[test]
    fn other_chords_are_not_in_the_table() {
        assert_eq!(terminal_chord(ChordKey::Left, false, false), None);
        assert_eq!(terminal_chord(ChordKey::Left, true, true), None);
        assert_eq!(terminal_chord(ChordKey::Up, false, true), None);
        assert_eq!(terminal_chord(ChordKey::Backspace, false, false), None);
    }

    #[test]
    fn no_two_chords_share_a_key_and_modifiers() {
        let chords = terminal_chords();
        for (i, a) in chords.iter().enumerate() {
            for b in &chords[i + 1..] {
                assert!(
                    (a.key, a.meta, a.alt) != (b.key, b.meta, b.alt),
                    "{a:?} and {b:?}"
                );
            }
        }
    }
}
