//! "Continue on another machine…" (plan 01a2a1cb, R13, front end): the picker of linked
//! environments, its progress, and the read-only banner a moved thread shows.
//!
//! The model belongs to one conversation. The thread's menu and ⌘K send [`ContinueOnInput::Open`]
//! when the thread is idle and the daemon has a linked machine; the model asks the daemon which
//! machines could take it (`chat.continueTargets`: they answer, have the driver, have a checkout
//! of the repository) and the view becomes a picker, favorites first, each machine that cannot
//! take the thread saying why. Picking one runs `chat.continueOn` (the daemon packs, sends and
//! only then marks this thread read-only); the dialog shows the progress, then closes and the app
//! opens the new thread. A failure stays in the dialog with the daemon's reason and the thread
//! untouched.
//!
//! A thread that was moved keeps its worktree here and takes no new message: the conversation
//! swaps its composer for the banner [`ContinuedBarView`], with a link to the new thread.

use ot_client::domain::ChatId;
use ot_client::{ChatContinuation, ContinuationDirection, ContinueResult, ContinueTarget};

use crate::chat_ref::chat_link;
use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::toasts::{Toast, ToastLink};

/// The menu entry and the palette command.
pub const LABEL: &str = "Continue on another machine\u{2026}";

/// What the user can do in the picker. A UI sends these through `Intent::ContinueOn`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContinueOnInput {
    /// The menu entry or the palette command.
    Open,
    /// A machine's row (`ContinueTargetView::machine`).
    Pick { machine: String },
    /// Close the picker.
    Cancel,
}

/// What the daemon says about the thread's moves, read when the thread opens.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    /// Where the thread was moved to or came from.
    pub continuation: Option<ChatContinuation>,
    /// The linked machines, by name.
    pub machines: Vec<String>,
}

/// What can happen to the picker.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(ContinueOnInput),
    /// The thread's continuation and the linked machines were read. A failure changes nothing.
    Known(Result<Known, ClientFailure>),
    TargetsLoaded(Result<Vec<ContinueTarget>, ClientFailure>),
    Moved {
        machine: String,
        outcome: Result<ContinueResult, ClientFailure>,
    },
}

/// One machine of the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinueTargetView {
    /// Send it in [`ContinueOnInput::Pick`].
    pub machine: String,
    /// The environment's name, else the machine's.
    pub name: String,
    /// "Ready", "Does not answer", or why the thread cannot go there.
    pub detail: String,
    /// The thread can go there: the row can be picked.
    pub enabled: bool,
    pub favorite: bool,
    /// The thread is being sent to this machine.
    pub moving: bool,
}

/// The picker, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinueOnView {
    pub title: String,
    pub intro: String,
    pub targets: Vec<ContinueTargetView>,
    /// Asking the machines.
    pub loading: bool,
    /// The thread is being sent: the rows and Cancel wait. Says where, for the progress line.
    pub moving: Option<String>,
    /// What to say when no machine can be listed.
    pub empty: Option<String>,
    /// Why the last move failed, in the daemon's words.
    pub error: Option<String>,
}

/// The banner of a thread that was moved: it replaces the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuedBarView {
    /// "Continued on Studio".
    pub message: String,
    /// "Open the new thread".
    pub link_label: String,
    /// `openthrottle://chat/<id>?machine=<name>`: send it in `Intent::OpenLink`.
    pub url: String,
}

#[derive(Clone, Debug)]
enum Stage {
    Loading,
    Choosing,
    Moving(String),
}

#[derive(Clone, Debug)]
struct Open {
    stage: Stage,
    targets: Vec<ContinueTarget>,
    error: Option<String>,
}

/// The picker of one conversation.
#[derive(Clone, Debug, Default)]
pub struct ContinueOnModel {
    chat_id: Option<ChatId>,
    online: bool,
    machines: Vec<String>,
    continuation: Option<ChatContinuation>,
    /// Linked machines this device starred, by machine name.
    favorites: Vec<String>,
    open: Option<Open>,
    /// The link of a thread just made, which the app opens once.
    open_link: Option<String>,
}

impl ContinueOnModel {
    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        Self {
            chat_id,
            ..Self::default()
        }
    }

    pub(crate) const fn set_chat(&mut self, chat_id: ChatId) {
        if self.chat_id.is_none() {
            self.chat_id = Some(chat_id);
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub(crate) fn set_favorites(&mut self, favorites: Vec<String>) {
        self.favorites = favorites;
    }

    /// The link of the thread a move made, once.
    pub(crate) const fn take_open_link(&mut self) -> Option<String> {
        self.open_link.take()
    }

    /// Where this thread was moved to, when it was: it is read-only.
    #[must_use]
    pub fn moved_to(&self) -> Option<&ChatContinuation> {
        self.continuation
            .as_ref()
            .filter(|c| c.direction == ContinuationDirection::To)
    }

    /// Whether the thread's menu offers the move: the thread is idle and not archived, the daemon
    /// is there, a linked machine exists, and the thread did not just come from one or go to one.
    #[must_use]
    pub fn available(&self, idle: bool) -> bool {
        self.chat_id.is_some()
            && self.online
            && idle
            && self.continuation.is_none()
            && !self.machines.is_empty()
    }

    pub(crate) fn update(&mut self, event: Event, idle: bool) -> Vec<Effect> {
        match event {
            Event::Input(ContinueOnInput::Open) => {
                let (true, Some(chat_id)) = (self.available(idle), self.chat_id) else {
                    return Vec::new();
                };
                self.open = Some(Open {
                    stage: Stage::Loading,
                    targets: Vec::new(),
                    error: None,
                });
                vec![Effect::LoadContinueTargets { chat_id }]
            }
            Event::Input(ContinueOnInput::Pick { machine }) => {
                let (Some(chat_id), Some(open)) = (self.chat_id, self.open.as_mut()) else {
                    return Vec::new();
                };
                let can = matches!(open.stage, Stage::Choosing)
                    && open
                        .targets
                        .iter()
                        .any(|t| t.machine == machine && t.blocker.is_none());
                if !can {
                    return Vec::new();
                }
                open.stage = Stage::Moving(machine.clone());
                open.error = None;
                vec![Effect::ContinueOn { chat_id, machine }]
            }
            Event::Input(ContinueOnInput::Cancel) => {
                // A move under way finishes whatever the dialog does: it stays until it ends.
                if self
                    .open
                    .as_ref()
                    .is_some_and(|o| matches!(o.stage, Stage::Moving(_)))
                {
                    return Vec::new();
                }
                self.open = None;
                Vec::new()
            }
            Event::Known(Ok(known)) => {
                self.continuation = known.continuation;
                self.machines = known.machines;
                Vec::new()
            }
            Event::Known(Err(_)) => Vec::new(),
            Event::TargetsLoaded(outcome) => {
                let Some(open) = self.open.as_mut() else {
                    return Vec::new();
                };
                open.stage = Stage::Choosing;
                match outcome {
                    Ok(targets) => open.targets = targets,
                    Err(failure) => {
                        open.error = Some(
                            failure
                                .display()
                                .unwrap_or_else(|| "Could not ask the linked machines".to_owned()),
                        );
                    }
                }
                Vec::new()
            }
            Event::Moved { machine, outcome } => match outcome {
                Ok(result) => {
                    let environment = result.continuation.environment.clone();
                    let url = result.link.clone();
                    self.continuation = Some(result.continuation);
                    self.open = None;
                    self.open_link = Some(url);
                    vec![Effect::Toast(
                        Toast::success(format!("Continued on {environment}")).with_link(
                            "Open thread",
                            ToastLink::ChatOn {
                                chat_id: result.new_chat_id,
                                machine,
                            },
                        ),
                    )]
                }
                Err(failure) => {
                    if let Some(open) = self.open.as_mut() {
                        open.stage = Stage::Choosing;
                        open.error = Some(failure.message.clone());
                    }
                    vec![Effect::Toast(Toast::error_from(
                        "Could not continue the thread on another machine",
                        &failure,
                    ))]
                }
            },
        }
    }

    /// The picker, while one is open.
    #[must_use]
    pub fn view(&self) -> Option<ContinueOnView> {
        let open = self.open.as_ref()?;
        let moving = match &open.stage {
            Stage::Moving(machine) => Some(machine.as_str()),
            _ => None,
        };
        let mut targets: Vec<ContinueTargetView> = open
            .targets
            .iter()
            .map(|t| ContinueTargetView {
                machine: t.machine.clone(),
                name: t.environment.clone().unwrap_or_else(|| t.machine.clone()),
                detail: match (&t.blocker, t.reachable) {
                    (Some(why), true) => format!("Cannot take this thread: {why}"),
                    (Some(why), false) => format!("Not answering: {why}"),
                    (None, _) => "Ready".to_owned(),
                },
                enabled: t.blocker.is_none(),
                favorite: self.favorites.contains(&t.machine),
                moving: moving == Some(t.machine.as_str()),
            })
            .collect();
        // Favorites first; the daemon's order (by name) otherwise.
        targets.sort_by_key(|t| !t.favorite);
        let loading = matches!(open.stage, Stage::Loading);
        let progress = moving.map(|machine| {
            targets
                .iter()
                .find(|t| t.machine == machine)
                .map_or_else(|| machine.to_owned(), |t| t.name.clone())
        });
        Some(ContinueOnView {
            title: "Continue on another machine".to_owned(),
            intro: "Moves this thread to the machine you pick: its commits, uncommitted changes \
                    and history, or its folder. This thread stays here, read-only, with its \
                    worktree, until you remove it."
                .to_owned(),
            empty: (!loading && targets.is_empty() && open.error.is_none()).then(|| {
                "No machine is linked. Link one in Settings \u{203a} Machines.".to_owned()
            }),
            targets,
            loading,
            moving: progress,
            error: open.error.clone(),
        })
    }

    /// The banner of a thread that was moved.
    #[must_use]
    pub fn bar(&self) -> Option<ContinuedBarView> {
        let moved = self.moved_to()?;
        Some(ContinuedBarView {
            message: format!("Continued on {}", moved.environment),
            link_label: "Open the new thread".to_owned(),
            url: format!(
                "{}?machine={}",
                chat_link(&moved.other_chat_id),
                moved.machine
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;

    use super::*;

    fn target(machine: &str, blocker: Option<&str>) -> ContinueTarget {
        ContinueTarget {
            machine: machine.to_owned(),
            environment: Some(format!("{machine} Mac")),
            reachable: true,
            blocker: blocker.map(str::to_owned),
        }
    }

    fn moved_to(machine: &str, other: ChatId) -> ChatContinuation {
        ChatContinuation {
            chat_id: ChatId::new_v7(),
            direction: ContinuationDirection::To,
            machine: machine.to_owned(),
            environment: format!("{machine} Mac"),
            other_chat_id: other,
            at: UnixMillis(1),
        }
    }

    fn ready(machines: &[&str]) -> (ContinueOnModel, ChatId) {
        let chat = ChatId::new_v7();
        let mut model = ContinueOnModel::new(Some(chat));
        model.set_online(true);
        model.update(
            Event::Known(Ok(Known {
                continuation: None,
                machines: machines.iter().map(|m| (*m).to_owned()).collect(),
            })),
            true,
        );
        (model, chat)
    }

    #[test]
    fn it_is_offered_only_for_an_idle_thread_with_a_linked_machine() {
        let (model, _) = ready(&["studio"]);
        assert!(model.available(true));
        assert!(!model.available(false), "a running thread");
        let (none, _) = ready(&[]);
        assert!(!none.available(true), "no linked machine");
        let mut offline = ready(&["studio"]).0;
        offline.set_online(false);
        assert!(!offline.available(true));
    }

    #[test]
    fn a_moved_thread_is_not_offered_again_and_shows_its_banner() {
        let (mut model, _) = ready(&["studio"]);
        let new_chat = ChatId::new_v7();
        model.update(
            Event::Known(Ok(Known {
                continuation: Some(moved_to("studio", new_chat)),
                machines: vec!["studio".to_owned()],
            })),
            true,
        );
        assert!(!model.available(true));
        let bar = model.bar().expect("banner");
        assert_eq!(bar.message, "Continued on studio Mac");
        assert_eq!(
            bar.url,
            format!("openthrottle://chat/{new_chat}?machine=studio")
        );
    }

    #[test]
    fn the_picker_lists_favorites_first_and_says_why_a_machine_is_out() {
        let (mut model, chat) = ready(&["air", "studio"]);
        model.set_favorites(vec!["studio".to_owned()]);
        let effects = model.update(Event::Input(ContinueOnInput::Open), true);
        assert_eq!(effects, [Effect::LoadContinueTargets { chat_id: chat }]);
        assert!(model.view().is_some_and(|v| v.loading));
        model.update(
            Event::TargetsLoaded(Ok(vec![
                target("air", Some("it has no \"codex\" driver")),
                target("studio", None),
            ])),
            true,
        );
        let view = model.view().expect("open");
        assert_eq!(view.targets[0].machine, "studio");
        assert!(view.targets[0].enabled);
        assert!(!view.targets[1].enabled);
        assert!(view.targets[1].detail.contains("codex"));
        // A machine that cannot take it is not picked.
        assert!(
            model
                .update(
                    Event::Input(ContinueOnInput::Pick {
                        machine: "air".to_owned()
                    }),
                    true
                )
                .is_empty()
        );
    }

    #[test]
    fn a_move_shows_progress_then_opens_the_new_thread() {
        let (mut model, chat) = ready(&["studio"]);
        model.update(Event::Input(ContinueOnInput::Open), true);
        model.update(Event::TargetsLoaded(Ok(vec![target("studio", None)])), true);
        let effects = model.update(
            Event::Input(ContinueOnInput::Pick {
                machine: "studio".to_owned(),
            }),
            true,
        );
        assert_eq!(
            effects,
            [Effect::ContinueOn {
                chat_id: chat,
                machine: "studio".to_owned()
            }]
        );
        let view = model.view().expect("open");
        assert_eq!(view.moving.as_deref(), Some("studio Mac"));
        // Cancel waits while the move runs.
        model.update(Event::Input(ContinueOnInput::Cancel), true);
        assert!(model.view().is_some());

        let new_chat = ChatId::new_v7();
        let effects = model.update(
            Event::Moved {
                machine: "studio".to_owned(),
                outcome: Ok(ContinueResult {
                    continuation: moved_to("studio", new_chat),
                    new_chat_id: new_chat,
                    link: format!("openthrottle://chat/{new_chat}?machine=studio"),
                }),
            },
            true,
        );
        assert!(matches!(effects.as_slice(), [Effect::Toast(_)]));
        assert!(model.view().is_none());
        assert!(model.take_open_link().is_some_and(|u| u.contains("studio")));
        assert!(model.take_open_link().is_none());
        assert!(model.moved_to().is_some());
    }

    #[test]
    fn a_failed_move_keeps_the_dialog_with_the_reason() {
        let (mut model, _) = ready(&["studio"]);
        model.update(Event::Input(ContinueOnInput::Open), true);
        model.update(Event::TargetsLoaded(Ok(vec![target("studio", None)])), true);
        model.update(
            Event::Input(ContinueOnInput::Pick {
                machine: "studio".to_owned(),
            }),
            true,
        );
        model.update(
            Event::Moved {
                machine: "studio".to_owned(),
                outcome: Err(ClientFailure::new(
                    crate::client::FailureKind::Invalid,
                    "this machine has 1 MB free".to_owned(),
                )),
            },
            true,
        );
        let view = model.view().expect("still open");
        assert_eq!(view.error.as_deref(), Some("this machine has 1 MB free"));
        assert!(view.moving.is_none());
        assert!(model.moved_to().is_none());
    }
}
