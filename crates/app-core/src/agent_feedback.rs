//! Agents' reports about OpenThrottle (plan 01a2d21b): the card in the thread that made one, and
//! Settings › Diagnostics' Agent feedback list and setting.
//!
//! Both draw the one list held here, so answering in either changes the other. It is read when the
//! daemon is reached, when it says a report changed, and when the page opens.

use std::collections::BTreeSet;

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use ot_client::domain::{
    AgentFeedback, AgentFeedbackId, AgentFeedbackMode, AgentFeedbackState, ChatId, FEEDBACK_REPO,
};

use crate::client::{ClientFailure, FailureKind};
use crate::common::Tone;
use crate::effect::Effect;
use crate::toasts::Toast;

const LOCAL_ONLY: &str = "Only on the computer OpenThrottle runs on.";

/// What the user does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentFeedbackInput {
    /// "File issue", or "Retry" after a failed filing.
    File { id: String },
    /// "Don't send".
    Decline { id: String },
    /// The setting, by its [`AgentFeedbackModeView::key`].
    SetMode { key: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(AgentFeedbackInput),
    Loaded {
        generation: u64,
        result: Result<Vec<AgentFeedback>, ClientFailure>,
    },
    ModeLoaded(Result<AgentFeedbackMode, ClientFailure>),
    /// Approving or declining ended.
    Answered {
        id: AgentFeedbackId,
        result: Result<Box<AgentFeedback>, ClientFailure>,
    },
    ModeSaved(Result<(), ClientFailure>),
}

/// A report as a card. app-core decides every word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFeedbackCardView {
    pub id: String,
    /// "Send this to OpenThrottle?", or how it ended.
    pub heading: String,
    /// Where it came from and when: "claude, from a thread · Jan 2, 14:05".
    pub origin: String,
    /// The issue's title and body, exactly as filing sends them.
    pub title: String,
    pub body: String,
    /// It waits for an answer: the text and the buttons are drawn.
    pub open: bool,
    /// That the issue is public and filed from the user's account; while `open`.
    pub note: Option<String>,
    /// How it ended, or why filing failed.
    pub status: Option<String>,
    pub tone: Tone,
    /// The filed issue.
    pub url: Option<String>,
    /// "File issue" or "Retry".
    pub file_label: String,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
}

/// A report's card in its thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFeedbackThreadCard {
    /// The turn it is drawn under; `None` at the end of the thread.
    pub after_turn: Option<String>,
    pub card: AgentFeedbackCardView,
}

/// One choice of the setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFeedbackModeView {
    pub key: String,
    pub label: String,
    pub selected: bool,
}

/// Settings › Diagnostics' Agent feedback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFeedbackPanelView {
    pub modes: Vec<AgentFeedbackModeView>,
    /// What the chosen mode does.
    pub explanation: String,
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
    /// Newest first.
    pub reports: Vec<AgentFeedbackCardView>,
    /// In place of an empty list.
    pub empty: Option<String>,
    pub error: Option<String>,
}

/// What the views need to know of where they are drawn.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Drawing<'a> {
    /// The app runs on the daemon's own machine, which alone may answer.
    pub local: bool,
    pub offline_reason: Option<&'a str>,
    pub utc_offset_secs: i32,
}

#[derive(Debug, Default)]
pub(crate) struct AgentFeedbackReports {
    /// `None` until read, and for a daemon that has none.
    reports: Option<Vec<AgentFeedback>>,
    mode: Option<AgentFeedbackMode>,
    /// Reads of an earlier generation are dropped.
    generation: u64,
    /// Answers in flight.
    answering: BTreeSet<AgentFeedbackId>,
    saving: Option<AgentFeedbackMode>,
    shown: bool,
    error: Option<String>,
}

impl AgentFeedbackReports {
    /// Read the list again.
    pub(crate) fn reload(&mut self) -> Vec<Effect> {
        self.generation += 1;
        vec![Effect::LoadAgentFeedback {
            generation: self.generation,
        }]
    }

    /// Whether Settings › Diagnostics is on screen: opening it reads the list and the setting.
    pub(crate) fn set_shown(&mut self, shown: bool, online: bool) -> Vec<Effect> {
        let shown = shown && online;
        let opened = shown && !self.shown;
        self.shown = shown;
        if !opened {
            return Vec::new();
        }
        self.error = None;
        let mut effects = self.reload();
        effects.push(Effect::LoadAgentFeedbackMode);
        effects
    }

    pub(crate) fn offline(&mut self) {
        self.generation += 1;
        self.answering.clear();
        self.saving = None;
    }

    /// `local`: the app runs on the daemon's own machine.
    pub(crate) fn update(&mut self, event: Event, online: bool, local: bool) -> Vec<Effect> {
        match event {
            Event::Input(input) => {
                if online && local {
                    self.input(input)
                } else {
                    Vec::new()
                }
            }
            Event::Loaded { generation, result } => {
                if generation != self.generation {
                    return Vec::new();
                }
                match result {
                    Ok(reports) => self.reports = Some(reports),
                    // An otd from before agent feedback: nothing to show.
                    Err(failure) if failure.kind == FailureKind::MethodNotFound => {
                        self.reports = None;
                    }
                    Err(failure) => self.error = failure.display(),
                }
                Vec::new()
            }
            Event::ModeLoaded(result) => {
                match result {
                    Ok(mode) => self.mode = Some(mode),
                    Err(failure) => self.error = failure.display(),
                }
                Vec::new()
            }
            Event::Answered { id, result } => {
                self.answering.remove(&id);
                match result {
                    Ok(report) => {
                        if let Some(held) =
                            self.reports.iter_mut().flatten().find(|held| held.id == id)
                        {
                            *held = *report;
                        }
                        Vec::new()
                    }
                    // Answered somewhere else, or the daemon did not say: read what stands.
                    Err(failure) => {
                        let mut effects = self.reload();
                        effects.push(Effect::Toast(Toast::error_from(
                            "Could not answer the report",
                            &failure,
                        )));
                        effects
                    }
                }
            }
            Event::ModeSaved(result) => {
                let saved = self.saving.take();
                match result {
                    Ok(()) => self.mode = saved.or(self.mode),
                    Err(failure) => self.error = failure.display(),
                }
                Vec::new()
            }
        }
    }

    fn input(&mut self, input: AgentFeedbackInput) -> Vec<Effect> {
        self.error = None;
        match input {
            AgentFeedbackInput::File { id } => self.answer(&id, true),
            AgentFeedbackInput::Decline { id } => self.answer(&id, false),
            AgentFeedbackInput::SetMode { key } => {
                let Some(mode) = AgentFeedbackMode::parse(&key) else {
                    return Vec::new();
                };
                if self.saving.is_some() || self.mode.is_none_or(|now| now == mode) {
                    return Vec::new();
                }
                self.saving = Some(mode);
                vec![Effect::SetAgentFeedbackMode { mode }]
            }
        }
    }

    fn answer(&mut self, id: &str, file: bool) -> Vec<Effect> {
        let Some(report) = self
            .reports
            .iter()
            .flatten()
            .find(|report| report.id.to_string() == id && is_open(&report.state))
        else {
            return Vec::new();
        };
        let id = report.id;
        if !self.answering.insert(id) {
            return Vec::new();
        }
        vec![if file {
            Effect::ApproveAgentFeedback { id }
        } else {
            Effect::DeclineAgentFeedback { id }
        }]
    }

    /// The cards of `chat`'s reports, oldest first, each under the turn that made it when that
    /// turn is among `turns`.
    pub(crate) fn thread_cards(
        &self,
        chat: ChatId,
        turns: &BTreeSet<String>,
        drawing: Drawing<'_>,
    ) -> Vec<AgentFeedbackThreadCard> {
        self.reports
            .iter()
            .flatten()
            .rev()
            .filter(|report| report.chat_id == Some(chat))
            .map(|report| AgentFeedbackThreadCard {
                after_turn: report
                    .turn_id
                    .map(|turn| turn.to_string())
                    .filter(|turn| turns.contains(turn)),
                card: self.card(report, drawing),
            })
            .collect()
    }

    pub(crate) fn panel(&self, drawing: Drawing<'_>) -> Option<AgentFeedbackPanelView> {
        let reports = self.reports.as_ref()?;
        let mode = self.saving.or(self.mode);
        let change_disabled_reason = self
            .blocked(drawing)
            .or_else(|| self.saving.map(|_| "Saving…".to_owned()))
            .or_else(|| self.mode.is_none().then(|| "Loading…".to_owned()));
        Some(AgentFeedbackPanelView {
            modes: AgentFeedbackMode::ALL
                .into_iter()
                .map(|choice| AgentFeedbackModeView {
                    key: choice.as_str().to_owned(),
                    label: label(choice).to_owned(),
                    selected: mode == Some(choice),
                })
                .collect(),
            explanation: mode.map(explanation).unwrap_or_default().to_owned(),
            can_change: change_disabled_reason.is_none(),
            change_disabled_reason,
            reports: reports
                .iter()
                .map(|report| self.card(report, drawing))
                .collect(),
            empty: reports
                .is_empty()
                .then(|| "No reports from agents yet.".to_owned()),
            error: self.error.clone(),
        })
    }

    /// Why nothing can be answered or changed here.
    fn blocked(&self, drawing: Drawing<'_>) -> Option<String> {
        drawing
            .offline_reason
            .map(str::to_owned)
            .or_else(|| (!drawing.local).then(|| LOCAL_ONLY.to_owned()))
    }

    fn card(&self, report: &AgentFeedback, drawing: Drawing<'_>) -> AgentFeedbackCardView {
        let answering = self.answering.contains(&report.id);
        let open = is_open(&report.state);
        let disabled_reason = self
            .blocked(drawing)
            .or_else(|| answering.then(|| "Sending your answer…".to_owned()));
        let (heading, status, tone, url) = match &report.state {
            AgentFeedbackState::Pending => {
                ("Send this to OpenThrottle?", None, Tone::Neutral, None)
            }
            AgentFeedbackState::Filing => (
                "Sending to OpenThrottle",
                Some("Filing the issue…".to_owned()),
                Tone::Neutral,
                None,
            ),
            AgentFeedbackState::Filed { number, url } => (
                "Sent to OpenThrottle",
                Some(format!("Filed as issue #{number}.")),
                Tone::Success,
                Some(url.clone()),
            ),
            AgentFeedbackState::Declined => (
                "Not sent to OpenThrottle",
                Some("Nothing was sent.".to_owned()),
                Tone::Neutral,
                None,
            ),
            AgentFeedbackState::Failed { reason } => (
                "Send this to OpenThrottle?",
                Some(format!("Could not file it: {reason}")),
                Tone::Danger,
                None,
            ),
        };
        let (owner, name) = FEEDBACK_REPO;
        let failed = matches!(report.state, AgentFeedbackState::Failed { .. });
        AgentFeedbackCardView {
            id: report.id.to_string(),
            heading: heading.to_owned(),
            origin: origin(report, drawing.utc_offset_secs),
            title: report.title.clone(),
            body: report.body.clone(),
            open,
            note: open.then(|| {
                format!(
                    "This will be a public issue on github.com/{owner}/{name}, filed from your \
                     GitHub account. Nothing else from the conversation is sent."
                )
            }),
            status,
            tone,
            url,
            file_label: if failed { "Retry" } else { "File issue" }.to_owned(),
            can_answer: open && disabled_reason.is_none(),
            disabled_reason,
        }
    }
}

/// Whether the report still waits for the user.
const fn is_open(state: &AgentFeedbackState) -> bool {
    matches!(
        state,
        AgentFeedbackState::Pending | AgentFeedbackState::Failed { .. }
    )
}

fn origin(report: &AgentFeedback, utc_offset_secs: i32) -> String {
    let from = if report.run_id.is_some() {
        "from a plan run"
    } else if report.chat_id.is_some() {
        "from a thread"
    } else {
        "from the command line"
    };
    let who = report.driver.as_deref().unwrap_or("An agent");
    let zone = TimeZone::fixed(Offset::from_seconds(utc_offset_secs).unwrap_or(Offset::UTC));
    let when = Timestamp::from_millisecond(report.created_at.0)
        .map(|at| zone.to_datetime(at).strftime("%b %-d, %H:%M").to_string())
        .unwrap_or_default();
    format!("{who}, {from} · {when}")
}

const fn label(mode: AgentFeedbackMode) -> &'static str {
    match mode {
        AgentFeedbackMode::Off => "Off",
        AgentFeedbackMode::WhenAsked => "When I ask",
        AgentFeedbackMode::OnProblems => "Also on problems",
    }
}

const fn explanation(mode: AgentFeedbackMode) -> &'static str {
    match mode {
        AgentFeedbackMode::Off => "Agents cannot write reports about OpenThrottle.",
        AgentFeedbackMode::WhenAsked => {
            "An agent writes a report when you ask it to. Nothing is filed until you approve it."
        }
        AgentFeedbackMode::OnProblems => {
            "An agent may also write one when it hits a problem. Nothing is filed until you approve it."
        }
    }
}

#[cfg(test)]
#[path = "agent_feedback/tests.rs"]
mod tests;
