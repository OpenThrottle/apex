//! Whether each agent's usage may be read (plan 01a2d21c): its history (the transcripts) and its
//! subscription limits, two switches per agent that `otd` keeps.
//!
//! One model behind three places: the Usage page asks about each installed agent nobody answered
//! for yet ([`UsageConsentCardView`]), Settings › Agent CLIs shows every switch
//! ([`UsageConsentSettingsView`]), and a Usage or Skills screen with nothing to show says when that
//! is because history is off ([`HistorySwitches`]). The limits are asked about on the Usage page's Limits
//! view ([`crate::subscription_limits`]), on every machine.

use ot_client::domain::{AgentStatus, UsageConsent, UsageConsentAnswer, UsageConsentKind};

use crate::client::{ClientFailure, FailureKind};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;

/// Said instead of the switches when `otd` has no such method.
const TOO_OLD: &str =
    "The OpenThrottle on this computer is too old to ask. Update it to choose what it reads.";
const NO_ACCESS: &str = "This device needs full access to change what is read.";

/// What the user can do about an agent's usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageConsentInput {
    /// Allow and Not now on the Usage page's card, or a switch in Settings.
    Answered {
        agent: String,
        kind: UsageConsentKind,
        allowed: bool,
    },
}

/// What can happen to the switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(UsageConsentInput),
    Loaded(Vec<UsageConsent>),
    LoadFailed(ClientFailure),
    /// An answer was stored; `consents` is every agent's since.
    Written {
        kind: UsageConsentKind,
        allowed: bool,
        consents: Vec<UsageConsent>,
    },
    WriteFailed(ClientFailure),
}

/// The Usage page's question about one agent's history. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageConsentCardView {
    pub agent: String,
    /// "Read Claude Code's usage history?"
    pub title: String,
    pub message: String,
    /// Sends `Answered { allowed: true }` for [`UsageConsentKind::History`].
    pub allow_label: String,
    /// Sends `Answered { allowed: false }`.
    pub deny_label: String,
    /// The buttons can be pressed.
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// One switch in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageConsentRowView {
    /// `usage-history-claude`, `usage-limits-codex`.
    pub id: String,
    pub agent: String,
    pub kind: UsageConsentKind,
    /// "Claude Code usage history".
    pub label: String,
    pub description: String,
    pub on: bool,
}

/// The card in Settings › Agent CLIs. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageConsentSettingsView {
    /// "Usage".
    pub heading: String,
    pub description: String,
    pub rows: Vec<UsageConsentRowView>,
    /// In place of the rows: still reading, or `otd` is too old.
    pub empty_label: Option<String>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// Which agents' history is read, for a screen drawn from it. Empty while that is not known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HistorySwitches(Vec<HistorySwitch>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct HistorySwitch {
    agent: String,
    installed: bool,
    allowed: bool,
}

/// Some history is not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryOff {
    /// "Usage history is off for Codex. Turn it on in Settings › Agent CLIs."
    pub(crate) note: String,
    /// None of the agents in question is read.
    pub(crate) all: bool,
}

impl HistorySwitches {
    /// Whose history is off: of `agent`, or of the installed agents. `None` when all of it is read
    /// or nothing is known.
    pub(crate) fn off(&self, agent: Option<&str>) -> Option<HistoryOff> {
        let asked: Vec<&HistorySwitch> = self
            .0
            .iter()
            .filter(|switch| agent.map_or(switch.installed, |agent| switch.agent == agent))
            .collect();
        let off: Vec<String> = asked
            .iter()
            .filter(|switch| !switch.allowed)
            .map(|switch| agent_label(&switch.agent))
            .collect();
        (!off.is_empty()).then(|| HistoryOff {
            note: format!(
                "Usage history is off for {}. Turn it on in Settings › Agent CLIs.",
                off.join(" and ")
            ),
            all: off.len() == asked.len(),
        })
    }

    #[cfg(test)]
    pub(crate) fn of(switches: &[(&str, bool)]) -> Self {
        let switch = |(agent, allowed): &(&str, bool)| HistorySwitch {
            agent: (*agent).to_owned(),
            installed: true,
            allowed: *allowed,
        };
        Self(switches.iter().map(switch).collect())
    }
}

/// The model.
#[derive(Debug, Default)]
pub(crate) struct UsageConsents {
    online: bool,
    /// `None` until read.
    consents: Option<Vec<UsageConsent>>,
    /// `otd` has no such method.
    unsupported: bool,
    /// The ids of the installed agents, once known.
    installed: Option<Vec<String>>,
    /// The answer being stored, shown at once.
    writing: Option<(String, UsageConsentKind, bool)>,
    load_error: Option<String>,
    /// Why the last answer was not stored, and the agent it was about.
    write_error: Option<(String, String)>,
}

impl UsageConsents {
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.writing = None;
        }
    }

    pub(crate) fn set_agents(&mut self, agents: &[AgentStatus]) {
        let installed = agents.iter().filter(|agent| agent.installed);
        self.installed = Some(installed.map(|agent| agent.id.clone()).collect());
    }

    /// Read the switches, for a screen that shows something of them.
    pub(crate) fn load(&self) -> Vec<Effect> {
        if self.online {
            vec![Effect::LoadUsageConsent]
        } else {
            Vec::new()
        }
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(UsageConsentInput::Answered {
                agent,
                kind,
                allowed,
            }) => {
                let stored = self
                    .consents
                    .iter()
                    .flatten()
                    .find(|consent| consent.agent == agent)
                    .map(|consent| answer(consent, kind));
                // A refusal is stored too, though nothing is read without one: it ends the question.
                if !self.can_write() || stored.is_none_or(|stored| stored == allowed.into()) {
                    return Vec::new();
                }
                self.write_error = None;
                self.writing = Some((agent.clone(), kind, allowed));
                vec![Effect::SetUsageConsent {
                    agent,
                    kind,
                    allowed,
                }]
            }
            Event::Loaded(consents) => {
                self.unsupported = false;
                self.load_error = None;
                // A read that started before a write does not undo what is shown of it.
                if self.writing.is_none() {
                    self.consents = Some(consents);
                }
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                if failure.kind == FailureKind::MethodNotFound {
                    self.unsupported = true;
                    self.consents = None;
                    self.load_error = None;
                } else {
                    self.load_error = failure.display();
                }
                Vec::new()
            }
            Event::Written { consents, .. } => {
                self.writing = None;
                self.consents = Some(consents);
                Vec::new()
            }
            Event::WriteFailed(failure) => {
                let agent = self.writing.take().map(|(agent, ..)| agent);
                let message = match failure.kind {
                    FailureKind::MethodNotFound | FailureKind::Forbidden => {
                        Some(NO_ACCESS.to_owned())
                    }
                    _ => failure.display(),
                };
                self.write_error = agent.zip(message);
                Vec::new()
            }
        }
    }

    const fn can_write(&self) -> bool {
        self.online && self.consents.is_some() && self.writing.is_none()
    }

    fn disabled_reason(&self) -> Option<String> {
        (!self.online).then(|| OFFLINE_REASON.to_owned())
    }

    /// An agent's answer, the one being stored included.
    fn shown(&self, consent: &UsageConsent, kind: UsageConsentKind) -> UsageConsentAnswer {
        match &self.writing {
            Some((agent, written, allowed)) if *agent == consent.agent && *written == kind => {
                (*allowed).into()
            }
            _ => answer(consent, kind),
        }
    }

    pub(crate) fn history_switches(&self) -> HistorySwitches {
        HistorySwitches(
            self.consents
                .iter()
                .flatten()
                .map(|consent| HistorySwitch {
                    agent: consent.agent.clone(),
                    installed: self
                        .installed
                        .as_ref()
                        .is_none_or(|installed| installed.contains(&consent.agent)),
                    allowed: consent.history.is_allowed(),
                })
                .collect(),
        )
    }

    /// The Usage page's questions: an installed agent whose history nobody answered for. One whose
    /// answer is being stored stays, disabled, until it is.
    pub(crate) fn cards(&self) -> Vec<UsageConsentCardView> {
        let installed = self.installed.as_deref().unwrap_or_default();
        self.consents
            .iter()
            .flatten()
            .filter(|consent| consent.history == UsageConsentAnswer::Unanswered)
            .filter(|consent| installed.contains(&consent.agent))
            .map(|consent| {
                let name = agent_label(&consent.agent);
                UsageConsentCardView {
                    title: format!("Read {name}\u{2019}s usage history?"),
                    message: format!(
                        "OpenThrottle would read {name}\u{2019}s transcripts ({}) to show tokens, \
                         cost and skill calls. It keeps counts and names, not what was said, and \
                         everything stays on this machine.",
                        transcripts(&consent.agent)
                    ),
                    allow_label: "Allow".to_owned(),
                    deny_label: "Not now".to_owned(),
                    enabled: self.can_write(),
                    disabled_reason: self.disabled_reason(),
                    error: self
                        .write_error
                        .as_ref()
                        .filter(|(agent, _)| *agent == consent.agent)
                        .map(|(_, message)| message.clone()),
                    agent: consent.agent.clone(),
                }
            })
            .collect()
    }

    pub(crate) fn settings_view(&self) -> UsageConsentSettingsView {
        let rows: Vec<UsageConsentRowView> = self
            .consents
            .iter()
            .flatten()
            .flat_map(|consent| {
                [UsageConsentKind::History, UsageConsentKind::Limits]
                    .map(|kind| self.row(consent, kind))
            })
            .collect();
        let error = self
            .write_error
            .as_ref()
            .map(|(_, message)| message.clone())
            .or_else(|| self.load_error.clone());
        UsageConsentSettingsView {
            heading: "Usage".to_owned(),
            description: "What OpenThrottle may read about each agent. Nothing is read until you \
                          turn it on, and it stays on this machine."
                .to_owned(),
            empty_label: if self.unsupported {
                Some(TOO_OLD.to_owned())
            } else if self.consents.is_none() && error.is_none() {
                Some(
                    if self.online {
                        "Loading\u{2026}"
                    } else {
                        OFFLINE_REASON
                    }
                    .to_owned(),
                )
            } else {
                None
            },
            rows,
            enabled: self.can_write(),
            disabled_reason: self.disabled_reason(),
            error,
        }
    }

    fn row(&self, consent: &UsageConsent, kind: UsageConsentKind) -> UsageConsentRowView {
        let name = agent_label(&consent.agent);
        let (label, description) = match kind {
            UsageConsentKind::History => (
                format!("{name} usage history"),
                format!(
                    "Read its transcripts ({}) for the Usage page and skill calls. Turning this \
                     off keeps what was already read.",
                    transcripts(&consent.agent)
                ),
            ),
            UsageConsentKind::Limits => (
                format!("{name} subscription limits"),
                format!("Ask {name} how much of your subscription is left."),
            ),
        };
        UsageConsentRowView {
            id: format!("usage-{}-{}", kind.as_str(), consent.agent),
            agent: consent.agent.clone(),
            kind,
            label,
            description,
            on: self.shown(consent, kind).is_allowed(),
        }
    }
}

const fn answer(consent: &UsageConsent, kind: UsageConsentKind) -> UsageConsentAnswer {
    match kind {
        UsageConsentKind::History => consent.history,
        UsageConsentKind::Limits => consent.limits,
    }
}

/// "Claude Code" for `claude`; an unknown agent is its id.
pub(crate) fn agent_label(agent: &str) -> String {
    match agent {
        "claude" => "Claude Code",
        "codex" => "Codex",
        other => other,
    }
    .to_owned()
}

/// Where an agent keeps its transcripts, unless its own variable says otherwise.
fn transcripts(agent: &str) -> &'static str {
    match agent {
        "claude" => "~/.claude/projects",
        "codex" => "~/.codex/sessions",
        _ => "its session files",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consent(agent: &str, history: UsageConsentAnswer) -> UsageConsent {
        UsageConsent {
            agent: agent.to_owned(),
            history,
            limits: UsageConsentAnswer::Unanswered,
        }
    }

    fn answered(agent: &str, allowed: bool) -> Event {
        Event::Input(UsageConsentInput::Answered {
            agent: agent.to_owned(),
            kind: UsageConsentKind::History,
            allowed,
        })
    }

    fn loaded(installed: &[&str]) -> UsageConsents {
        let mut model = UsageConsents::default();
        model.set_online(true);
        model.installed = Some(installed.iter().map(|id| (*id).to_owned()).collect());
        model.update(Event::Loaded(vec![
            consent("claude", UsageConsentAnswer::Unanswered),
            consent("codex", UsageConsentAnswer::Unanswered),
        ]));
        model
    }

    fn cards(model: &UsageConsents) -> Vec<String> {
        model.cards().into_iter().map(|card| card.agent).collect()
    }

    #[test]
    fn an_installed_agent_is_asked_about_until_it_is_answered_either_way() {
        let mut model = loaded(&["claude"]);
        assert_eq!(cards(&model), ["claude"]);
        for allowed in [true, false] {
            let mut model = loaded(&["claude", "codex"]);
            assert_eq!(
                model.update(answered("codex", allowed)),
                [Effect::SetUsageConsent {
                    agent: "codex".to_owned(),
                    kind: UsageConsentKind::History,
                    allowed,
                }]
            );
            assert!(model.cards().iter().all(|card| !card.enabled));
            assert_eq!(model.update(answered("claude", true)), [], "one at a time");
            model.update(Event::Written {
                kind: UsageConsentKind::History,
                allowed,
                consents: vec![
                    consent("claude", UsageConsentAnswer::Unanswered),
                    consent("codex", allowed.into()),
                ],
            });
            assert_eq!(cards(&model), ["claude"]);
        }
        // Which agents are installed is not known yet: nothing to ask about.
        model.installed = None;
        assert!(model.cards().is_empty());
    }

    #[test]
    fn a_refused_write_shows_on_its_card_and_puts_the_switch_back() {
        let mut model = loaded(&["claude", "codex"]);
        model.update(answered("claude", true));
        assert!(model.settings_view().rows[0].on, "shown at once");
        let failure = ClientFailure::new(FailureKind::Forbidden, "no");
        model.update(Event::WriteFailed(failure));
        let shown = model.cards();
        assert_eq!(shown[0].error.as_deref(), Some(NO_ACCESS));
        assert_eq!(shown[1].error, None);
        let settings = model.settings_view();
        assert!(!settings.rows[0].on && settings.enabled);
        assert_eq!(settings.error.as_deref(), Some(NO_ACCESS));
    }

    #[test]
    fn settings_has_both_switches_of_every_agent() {
        let model = loaded(&["claude"]);
        let labels: Vec<String> = model
            .settings_view()
            .rows
            .into_iter()
            .map(|row| row.label)
            .collect();
        assert_eq!(
            labels,
            [
                "Claude Code usage history",
                "Claude Code subscription limits",
                "Codex usage history",
                "Codex subscription limits",
            ]
        );
    }

    #[test]
    fn an_older_daemon_asks_nothing_and_says_why_there_is_no_switch() {
        let mut model = loaded(&["claude"]);
        let failure = ClientFailure::new(FailureKind::MethodNotFound, "no such method");
        model.update(Event::LoadFailed(failure));
        assert!(model.cards().is_empty());
        assert_eq!(model.history_switches().off(None), None);
        let view = model.settings_view();
        assert_eq!(view.empty_label.as_deref(), Some(TOO_OLD));
        assert_eq!(view.error, None);
    }

    #[test]
    fn history_is_off_for_the_installed_agents_nobody_allowed() {
        let mut model = loaded(&["claude"]);
        let off = model.history_switches().off(None).expect("off");
        assert!(off.all);
        assert_eq!(
            off.note,
            "Usage history is off for Claude Code. Turn it on in Settings › Agent CLIs."
        );
        model.installed = Some(vec!["claude".to_owned(), "codex".to_owned()]);
        model.update(Event::Loaded(vec![
            consent("claude", UsageConsentAnswer::Allowed),
            consent("codex", UsageConsentAnswer::Refused),
        ]));
        let switches = model.history_switches();
        assert_eq!(switches.off(None).map(|off| off.all), Some(false));
        assert_eq!(switches.off(Some("codex")).map(|off| off.all), Some(true));
        assert_eq!(switches.off(Some("claude")), None);
    }
}
