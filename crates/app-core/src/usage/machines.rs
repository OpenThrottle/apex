//! The machines the Usage page adds up (plan 01a2d21c): this app's own otd and every linked one. Each is
//! asked by itself and keeps its own answer, so a slow or offline one never holds up the others, and
//! [`Machine::note`] names every one whose usage is missing from the total.

use ot_client::UsageSummary;

use crate::client::{ClientFailure, FailureKind};
use crate::common::Tone;
use crate::environment_set::State;
use crate::subscription_limits::{LimitsNoteView, capitalised, sentence};

/// The key of every machine at once.
pub(super) const ALL: &str = "all";
/// The key of this app's own otd.
pub(super) const THIS: &str = "this";
pub(super) const HELP: &str = "All machines adds up this one and those linked to it. A transcript \
                               folder synced between two machines is counted twice.";

/// Which machines the page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Choice {
    #[default]
    All,
    This,
    Linked(String),
}

/// One choice of the machine picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageMachineChoiceView {
    /// What `Intent::SetUsageMachine` takes.
    pub key: String,
    /// "All machines", "This computer", "studio (offline)".
    pub label: String,
    pub selected: bool,
}

/// The machine picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageMachinesView {
    pub choices: Vec<UsageMachineChoiceView>,
    /// What a total over several machines counts.
    pub help: String,
}

/// A chosen machine, as the Model prices sheet needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChosenMachine {
    /// `None` is this app's own otd.
    pub(crate) id: Option<String>,
    pub(crate) name: String,
    pub(crate) online: bool,
}

#[derive(Debug)]
pub(super) struct Machine {
    /// `None` is this app's own otd.
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) state: State,
    /// Of its newest request; no two requests have the same. An answer to another is dropped.
    pub(super) generation: u64,
    pub(super) reading: bool,
    /// The request under way scans.
    pub(super) scanning: bool,
    /// A Rescan it missed: done once it answers.
    pub(super) owes_scan: bool,
    /// It may be read from here and not rescanned.
    pub(super) looks_only: bool,
    pub(super) summary: Option<UsageSummary>,
    /// `summary` is of the range and provider on screen.
    pub(super) fresh: bool,
    pub(super) failure: Option<ClientFailure>,
    /// No agent's history may be read there.
    pub(super) history_off: bool,
}

impl Machine {
    pub(super) fn new(id: Option<String>, name: String, state: State) -> Self {
        Self {
            id,
            name,
            state,
            generation: 0,
            reading: false,
            scanning: false,
            owes_scan: false,
            looks_only: false,
            summary: None,
            fresh: false,
            failure: None,
            history_off: false,
        }
    }

    pub(super) fn is_online(&self) -> bool {
        self.state == State::Online
    }

    pub(super) fn is_chosen(&self, choice: &Choice) -> bool {
        match choice {
            Choice::All => true,
            Choice::This => self.id.is_none(),
            Choice::Linked(id) => self.id.as_ref() == Some(id),
        }
    }

    /// What was read is of another range or provider, and so is what is still to come.
    pub(super) const fn forget(&mut self) {
        self.fresh = false;
        self.reading = false;
        self.generation = 0;
    }

    pub(super) fn answer(&self) -> Option<&UsageSummary> {
        self.summary.as_ref().filter(|_| self.fresh)
    }

    /// Why its usage is missing, old or still to come. With `partial` the page shows the total of
    /// others, so the note says whether this one is in it.
    pub(super) fn note(&self, partial: bool) -> Option<LimitsNoteView> {
        let name = &self.name;
        let neutral = |text: String| LimitsNoteView {
            text: capitalised(&text),
            tone: Tone::Neutral,
        };
        let warning = |text: String| {
            let counted = match (partial, self.fresh) {
                (false, _) => "",
                (true, true) => " Its last reading is counted.",
                (true, false) => " Its usage is not in this total.",
            };
            LimitsNoteView {
                text: capitalised(&format!("{text}{counted}")),
                tone: Tone::Warning,
            }
        };
        match (&self.state, &self.failure) {
            (State::Offline(why), _) if why.is_empty() => {
                Some(warning(format!("{name} is offline.")))
            }
            (State::Offline(why), _) => {
                Some(warning(format!("{name} is offline: {}", sentence(why))))
            }
            (State::Connecting, _) => Some(neutral(format!("Connecting to {name}…"))),
            (State::Online, _) if self.reading && !self.fresh => {
                Some(neutral(format!("Reading {name}…")))
            }
            (State::Online, Some(failure)) => Some(warning(match failure.kind {
                FailureKind::MethodNotFound => format!(
                    "{name}: its OpenThrottle is too old to show usage here. Update it there."
                ),
                FailureKind::Forbidden => format!("{name}: this device may not see its usage."),
                FailureKind::Unreachable | FailureKind::TimedOut => {
                    format!("{name} did not answer.")
                }
                _ => format!(
                    "{name} could not show its usage: {}",
                    sentence(&failure.message)
                ),
            })),
            (State::Online, None) if self.history_off => Some(neutral(format!(
                "Usage history is off on {name}, so nothing new is read there. Turn it on there in \
                 Settings › Agent CLIs."
            ))),
            (State::Online, None) if self.looks_only => Some(neutral(format!(
                "{name} was not rescanned: this device may only look there."
            ))),
            (State::Online, None) => None,
        }
    }
}
