//! What is left of each subscription (plan 01a2d21c): the Usage page's Limits view, over this app's own
//! otd and every linked machine, and the parts the composer's `/usage-limits` card shares with it
//! ([`crate::composer`]).
//!
//! Each machine is read by itself ([`Reader`]): what it has stored first, then a fresh reading, so a
//! slow or offline one never holds up the others. The accounts are then put together
//! ([`accounts::merged`]): one signed in on two machines shows once, with the newest reading.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ot_client::UsageLimits;
use ot_client::domain::{
    AccountLimits, ChatId, LimitsGap, UsageConsent, UsageConsentAnswer, UsageConsentKind,
};

use crate::client::{ClientFailure, FailureKind};
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::environment_set::State;
use crate::session_commands::driver_label;
use crate::usage_prices::and_list;

mod accounts;

pub use accounts::{LimitWindowView, LimitsAccountView};
pub(crate) use accounts::{When, account_view, gap_note, merged};

/// How long until a machine whose agent is still answering is asked what it has by then.
const POLL: Duration = Duration::from_secs(5);
/// How often that is done: Claude Code may take a minute.
const POLLS: u8 = 18;

/// What the user does with the limits (`Intent::SubscriptionLimits`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubscriptionLimitsInput {
    /// The Usage page's Limits view, or back to its history.
    Show {
        limits: bool,
    },
    /// Read every machine again.
    Refresh,
    /// Allow or Not now on a question. `machine` is the question's own.
    Answered {
        machine: Option<String>,
        agent: String,
        allowed: bool,
    },
    /// Read again for the card above the composer.
    RefreshCard,
    CloseCard,
}

/// Who asks, and so who is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asker {
    /// The Limits view, about this app's own otd or the linked machine of this id.
    Page { machine: Option<String> },
    /// The composer's card: the thread's machine, or for a new thread the one it will run on.
    Thread { chat_id: Option<ChatId> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    /// `usage.limits.get`: what is stored. Starts nothing.
    Stored,
    /// `usage.limits.refresh`, of one agent or of everything.
    Fresh {
        agent: Option<String>,
    },
    /// `usage.limits.get` after a moment, as an agent was still answering.
    Later {
        delay: Duration,
    },
    Consents,
    /// Which agents are installed there: only those are asked about.
    Installed,
    /// `usage.consent.set` for the limits.
    Consent {
        agent: String,
        allowed: bool,
    },
}

/// One call to one otd (`Effect::AskLimits`). It comes back with its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub asker: Asker,
    /// Which reading it is part of: an answer to one that was started over is dropped.
    pub seq: u64,
    pub question: Question,
}

impl Ask {
    /// Sent to the machine it is for.
    fn effect(self) -> Effect {
        let machine = match &self.asker {
            Asker::Page { machine } => machine.clone(),
            Asker::Thread { .. } => None,
        };
        let effect = Effect::AskLimits { ask: self };
        match machine {
            Some(id) => Effect::OnEnvironment {
                id,
                effect: Box::new(effect),
            },
            None => effect,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Limits(UsageLimits),
    Consents(Vec<UsageConsent>),
    Installed(Vec<String>),
}

/// What can happen to the limits.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(SubscriptionLimitsInput),
    Answered {
        ask: Ask,
        answer: Result<Answer, ClientFailure>,
    },
}

fn next_seq() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// One otd's limits as they are read.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reader {
    /// The reading under way, or the last one. No two readings have the same.
    seq: u64,
    limits: Option<UsageLimits>,
    /// Some answer is still to come.
    reading: bool,
    polls: u8,
    failure: Option<ClientFailure>,
}

impl Reader {
    fn ask(&self, asker: &Asker, question: Question) -> Effect {
        Ask {
            asker: asker.clone(),
            seq: self.seq,
            question,
        }
        .effect()
    }

    /// Read what is stored, then a fresh reading.
    pub(crate) fn start(&mut self, asker: &Asker) -> Vec<Effect> {
        self.seq = next_seq();
        self.reading = true;
        self.polls = 0;
        self.failure = None;
        vec![self.ask(asker, Question::Stored)]
    }

    /// Nothing more will come: the otd went away.
    pub(crate) fn stop(&mut self) {
        self.seq = next_seq();
        self.reading = false;
    }

    pub(crate) const fn is_reading(&self) -> bool {
        self.reading
    }

    pub(crate) const fn limits(&self) -> Option<&UsageLimits> {
        self.limits.as_ref()
    }

    pub(crate) const fn failure(&self) -> Option<&ClientFailure> {
        self.failure.as_ref()
    }

    /// An answer to one of [`Self::start`]'s questions. `fresh` says what to read anew once the stored
    /// limits are here; `None` when nothing can be.
    pub(crate) fn answered(
        &mut self,
        ask: &Ask,
        answer: Result<UsageLimits, ClientFailure>,
        fresh: impl FnOnce(&UsageLimits) -> Option<Option<String>>,
    ) -> Vec<Effect> {
        if ask.seq != self.seq {
            return Vec::new();
        }
        self.reading = false;
        let limits = match answer {
            Ok(limits) => limits,
            Err(failure) => {
                // A device that may only look has no refresh: what is stored is all it gets.
                let looks_only = matches!(ask.question, Question::Fresh { .. })
                    && matches!(
                        failure.kind,
                        FailureKind::MethodNotFound | FailureKind::Forbidden
                    );
                if !looks_only {
                    self.failure = Some(failure);
                }
                return Vec::new();
            }
        };
        let answering = !limits.reading.is_empty();
        let next = match ask.question {
            Question::Stored => fresh(&limits).map(|agent| Question::Fresh { agent }),
            _ if answering && self.polls < POLLS => {
                self.polls += 1;
                Some(Question::Later { delay: POLL })
            }
            _ => None,
        };
        self.limits = Some(limits);
        self.reading = next.is_some();
        next.map(|question| self.ask(&ask.asker, question))
            .into_iter()
            .collect()
    }
}

/// A question about one agent's limits on one machine. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitsQuestionView {
    /// `claude`, or `claude@machine:studio` for a linked machine's.
    pub id: String,
    /// What `Answered` takes: `None` is this app's own otd.
    pub machine: Option<String>,
    pub agent: String,
    /// "Show what is left of Claude Code's limits on studio?"
    pub title: String,
    pub message: String,
    pub allow_label: String,
    pub deny_label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// A line about a machine or an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LimitsNoteView {
    pub text: String,
    pub tone: Tone,
}

/// An agent, or an HTTP quota source whose accounts name none, and its accounts.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitsGroupView {
    pub id: String,
    /// "Claude Code".
    pub label: String,
    pub accounts: Vec<LimitsAccountView>,
    /// Why a machine has nothing to show for it.
    pub notes: Vec<LimitsNoteView>,
}

/// The Limits view of the Usage page. Every string is final copy.
#[derive(Clone, Debug, PartialEq)]
pub struct SubscriptionLimitsView {
    /// Machines that do not answer, or are too old.
    pub machines: Vec<LimitsNoteView>,
    pub questions: Vec<LimitsQuestionView>,
    pub groups: Vec<LimitsGroupView>,
    /// "OpenCode and Pi do not report their limits."
    pub silent_note: Option<String>,
    /// In place of the groups.
    pub empty_message: Option<String>,
    /// "Reading…", while a machine is.
    pub reading_label: Option<String>,
    pub can_refresh: bool,
    pub refresh_disabled_reason: Option<String>,
}

#[derive(Debug)]
struct Machine {
    /// `None` is this app's own otd.
    id: Option<String>,
    name: String,
    state: State,
    /// It is being connected to, and is read once it answers.
    waiting: bool,
    reader: Reader,
    consents: Vec<UsageConsent>,
    /// `None` until known.
    installed: Option<BTreeSet<String>>,
    /// It could not say: every agent is asked about.
    installed_unknown: bool,
    /// The answer being stored.
    writing: Option<String>,
    /// Why the last was not, and the agent it was about.
    write_error: Option<(String, String)>,
}

impl Machine {
    fn new(id: Option<String>, name: String, state: State) -> Self {
        Self {
            id,
            name,
            state,
            waiting: true,
            reader: Reader::default(),
            consents: Vec::new(),
            installed: None,
            installed_unknown: false,
            writing: None,
            write_error: None,
        }
    }

    fn asker(&self) -> Asker {
        Asker::Page {
            machine: self.id.clone(),
        }
    }

    fn is_online(&self) -> bool {
        self.state == State::Online
    }

    /// Read everything, unless that is under way.
    fn read(&mut self) -> Vec<Effect> {
        self.waiting = false;
        if !self.is_online() || self.reader.is_reading() {
            return Vec::new();
        }
        let asker = self.asker();
        let mut effects = self.reader.start(&asker);
        effects.push(self.reader.ask(&asker, Question::Consents));
        effects.push(self.reader.ask(&asker, Question::Installed));
        effects
    }

    fn set_state(&mut self, state: State) {
        if state != State::Online {
            self.reader.stop();
            self.writing = None;
        }
        self.state = state;
    }

    /// Nobody said yet whether `agent`'s limits may be read there.
    fn is_unanswered(&self, agent: &str) -> bool {
        self.consents.iter().any(|consent| {
            consent.agent == agent && consent.limits == UsageConsentAnswer::Unanswered
        })
    }

    /// Unknown counts as installed: a note too many beats an agent left out without a word.
    fn is_installed(&self, agent: &str) -> bool {
        self.installed
            .as_ref()
            .is_none_or(|installed| installed.contains(agent))
    }

    fn accounts(&self) -> impl Iterator<Item = &AccountLimits> {
        self.reader
            .limits()
            .into_iter()
            .flat_map(|limits| &limits.accounts)
    }

    /// Why nothing, or nothing newer, comes from it.
    fn note(&self, name: &str, only: bool) -> Option<LimitsNoteView> {
        let warning = |text: String| LimitsNoteView {
            text: capitalised(&text),
            tone: Tone::Warning,
        };
        match (&self.state, self.reader.failure()) {
            // The app says it is offline by itself.
            (State::Offline(_), _) if self.id.is_none() => None,
            (State::Offline(why), _) => {
                Some(warning(format!("{name} is offline: {}", sentence(why))))
            }
            (State::Connecting, _) if self.id.is_some() => Some(LimitsNoteView {
                text: format!("Connecting to {name}…"),
                tone: Tone::Neutral,
            }),
            (_, Some(failure)) => Some(match failure.kind {
                FailureKind::MethodNotFound if only && self.id.is_none() => warning(
                    "The OpenThrottle on this computer is too old to show limits. Update it."
                        .to_owned(),
                ),
                FailureKind::MethodNotFound => warning(format!(
                    "{name}: its OpenThrottle is too old to show limits. Update it there."
                )),
                FailureKind::Forbidden => {
                    warning(format!("{name}: this device may not see its limits."))
                }
                FailureKind::Unreachable | FailureKind::TimedOut => {
                    warning(format!("{name} did not answer."))
                }
                _ => warning(format!(
                    "{name} could not show its limits: {}",
                    failure.message
                )),
            }),
            _ => None,
        }
    }

    fn questions(&self) -> Vec<LimitsQuestionView> {
        if self.reader.limits().is_none() {
            return Vec::new();
        }
        let online = self.is_online();
        self.consents
            .iter()
            .filter(|consent| consent.limits == UsageConsentAnswer::Unanswered)
            // Asked only once it is known to be there.
            .filter(|consent| {
                let installed = self.installed.as_ref();
                installed.map_or(self.installed_unknown, |all| all.contains(&consent.agent))
            })
            .map(|consent| {
                let (agent, name) = (&consent.agent, driver_label(&consent.agent));
                let (place, stays) = match &self.id {
                    None => (String::new(), "on this machine".to_owned()),
                    Some(_) => (format!(" on {}", self.name), format!("on {}", self.name)),
                };
                LimitsQuestionView {
                    id: match &self.id {
                        None => agent.clone(),
                        Some(id) => format!("{agent}@{id}"),
                    },
                    machine: self.id.clone(),
                    agent: agent.clone(),
                    title: format!("Show what is left of {name}\u{2019}s limits{place}?"),
                    message: format!(
                        "OpenThrottle would ask {name} when you look here, at most every 5 minutes. \
                         It uses no tokens. Only the numbers, your plan and the account\u{2019}s \
                         email are kept, {stays}."
                    ),
                    allow_label: "Allow".to_owned(),
                    deny_label: "Not now".to_owned(),
                    enabled: online && self.writing.is_none(),
                    disabled_reason: (!online).then(|| OFFLINE_REASON.to_owned()),
                    error: self
                        .write_error
                        .as_ref()
                        .filter(|(about, _)| about == agent)
                        .map(|(_, message)| message.clone()),
                }
            })
            .collect()
    }
}

/// The model.
#[derive(Debug)]
pub(crate) struct SubscriptionLimits {
    /// The Usage page shows the limits, not the history.
    showing: bool,
    /// This app's own otd first.
    machines: Vec<Machine>,
}

impl Default for SubscriptionLimits {
    fn default() -> Self {
        let offline = State::Offline(String::new());
        Self {
            showing: false,
            machines: vec![Machine::new(None, "this computer".to_owned(), offline)],
        }
    }
}

impl SubscriptionLimits {
    pub(crate) const fn is_showing(&self) -> bool {
        self.showing
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.machines[0].set_state(if online {
            State::Online
        } else {
            State::Offline(String::new())
        });
    }

    /// The linked machines, as `(id, name, state)`. One already known keeps what was read of it.
    pub(crate) fn set_linked(&mut self, linked: Vec<(String, String, State)>) {
        let mut old = self.machines.split_off(1);
        for (id, name, state) in linked {
            let known = old.iter().position(|m| m.id.as_ref() == Some(&id));
            self.machines.push(match known {
                Some(at) => Machine {
                    name,
                    ..old.swap_remove(at)
                },
                None => Machine::new(Some(id), name, state),
            });
        }
    }

    /// A linked machine was reached, or not. Said again for one that still answers, when it was asked.
    pub(crate) fn heard(&mut self, id: &str, state: &State) -> Vec<Effect> {
        let showing = self.showing;
        let linked = self.machines.iter_mut().skip(1);
        let Some(machine) = linked.into_iter().find(|m| m.id.as_deref() == Some(id)) else {
            return Vec::new();
        };
        let back = !machine.is_online();
        if machine.state != *state {
            machine.set_state(state.clone());
        }
        if showing && (machine.waiting || back) {
            return machine.read();
        }
        Vec::new()
    }

    /// The view is on screen, or Refresh: read every machine. With `connecting`, the linked ones are
    /// being reached and each is read when it answers.
    pub(crate) fn read(&mut self, connecting: bool) -> Vec<Effect> {
        let mut effects = self.machines[0].read();
        for machine in &mut self.machines[1..] {
            if connecting {
                machine.waiting = true;
            } else {
                effects.extend(machine.read());
                machine.waiting = !machine.is_online();
            }
        }
        effects
    }

    pub(crate) const fn show(&mut self, limits: bool) {
        self.showing = limits;
    }

    pub(crate) fn answer(
        &mut self,
        machine: Option<&str>,
        agent: String,
        allowed: bool,
    ) -> Vec<Effect> {
        let Some(machine) = self.machine(machine) else {
            return Vec::new();
        };
        if !machine.is_online() || machine.writing.is_some() || !machine.is_unanswered(&agent) {
            return Vec::new();
        }
        machine.writing = Some(agent.clone());
        machine.write_error = None;
        let asker = machine.asker();
        vec![
            machine
                .reader
                .ask(&asker, Question::Consent { agent, allowed }),
        ]
    }

    fn machine(&mut self, id: Option<&str>) -> Option<&mut Machine> {
        self.machines
            .iter_mut()
            .find(|machine| machine.id.as_deref() == id)
    }

    /// An answer to one of the page's questions.
    pub(crate) fn answered(
        &mut self,
        ask: &Ask,
        answer: Result<Answer, ClientFailure>,
    ) -> Vec<Effect> {
        let Asker::Page { machine } = &ask.asker else {
            return Vec::new();
        };
        let showing = self.showing;
        let Some(machine) = self.machine(machine.as_deref()) else {
            return Vec::new();
        };
        match (&ask.question, answer) {
            (Question::Consent { agent, allowed }, answer) => {
                machine.writing = None;
                match answer {
                    Ok(Answer::Consents(consents)) => {
                        machine.consents = consents;
                        if *allowed {
                            // Whatever is under way started without it.
                            machine.reader.stop();
                            return machine.read();
                        }
                    }
                    Ok(_) => {}
                    Err(failure) => {
                        let message = match failure.kind {
                            FailureKind::MethodNotFound | FailureKind::Forbidden => {
                                "This device needs full access to change what is read.".to_owned()
                            }
                            _ => failure.message,
                        };
                        machine.write_error = Some((agent.clone(), message));
                    }
                }
                Vec::new()
            }
            (_, Ok(Answer::Consents(consents))) => {
                // One being stored is newer.
                if machine.writing.is_none() {
                    machine.consents = consents;
                }
                Vec::new()
            }
            (_, Ok(Answer::Installed(agents))) => {
                machine.installed = Some(agents.into_iter().collect());
                Vec::new()
            }
            (Question::Installed, Err(_)) => {
                machine.installed_unknown = true;
                Vec::new()
            }
            // Nothing is asked without them. Reading the limits says what is wrong there.
            (Question::Consents, Err(_)) => Vec::new(),
            (_, answer) => {
                let limits = answer.map(|answer| match answer {
                    Answer::Limits(limits) => limits,
                    _ => UsageLimits::default(),
                });
                let effects = machine
                    .reader
                    .answered(ask, limits, |_| showing.then_some(None));
                if showing {
                    effects
                } else {
                    machine.reader.stop();
                    Vec::new()
                }
            }
        }
    }

    /// `own_name` is what this app's own otd is called when it is not on this computer.
    pub(crate) fn view(&self, own_name: Option<&str>, when: When) -> SubscriptionLimitsView {
        let only = self.machines.len() == 1;
        let name = |machine: &Machine| match (&machine.id, own_name) {
            (None, Some(name)) => name.to_owned(),
            _ => machine.name.clone(),
        };
        let names: Vec<String> = self.machines.iter().map(name).collect();
        let mut groups: Vec<LimitsGroupView> = Vec::new();
        let read = self
            .machines
            .iter()
            .zip(&names)
            .flat_map(|(machine, name)| machine.accounts().map(|one| (name.as_str(), one)));
        for account in merged(read) {
            group(&mut groups, account.limits)
                .accounts
                .push(account_view(&account, only, when));
        }
        let mut silent = BTreeSet::new();
        for (machine, name) in self.machines.iter().zip(&names) {
            for entry in machine
                .accounts()
                .filter(|entry| is_about_no_account(entry))
            {
                let agent = entry.provider.as_deref().unwrap_or_default();
                if entry.gap == Some(LimitsGap::NotReported) {
                    silent.insert(driver_label(agent));
                    continue;
                }
                let told = entry.source.is_some()
                    || (machine.is_installed(agent)
                        && !(entry.gap == Some(LimitsGap::NotAllowed)
                            && machine.is_unanswered(agent)));
                if !told {
                    continue;
                }
                let reading = machine.reader.is_reading();
                if let Some(note) = gap_note(entry, name, only, reading, when) {
                    group(&mut groups, entry).notes.push(note);
                }
            }
        }
        for group in &mut groups {
            accounts::tell_apart(&mut group.accounts);
        }
        let questions: Vec<_> = self.machines.iter().flat_map(Machine::questions).collect();
        let machines: Vec<_> = self
            .machines
            .iter()
            .zip(&names)
            .filter_map(|(machine, name)| machine.note(name, only))
            .collect();
        let reading = self.machines.iter().any(|m| m.reader.is_reading());
        let online = self.machines.iter().any(Machine::is_online);
        let empty_message = (groups.is_empty() && questions.is_empty()).then(|| {
            if reading {
                "Reading limits…"
            } else if !online {
                "Offline: reconnect to see what is left"
            } else if machines.is_empty() {
                "No agent here reports limits. Claude Code and Codex do."
            } else {
                "No limits to show"
            }
            .to_owned()
        });
        SubscriptionLimitsView {
            machines,
            questions,
            groups,
            silent_note: (!silent.is_empty()).then(|| {
                let names: Vec<&str> = silent.into_iter().collect();
                let (verb, whose) = if names.len() == 1 {
                    ("does", "its")
                } else {
                    ("do", "their")
                };
                format!("{} {verb} not report {whose} limits.", and_list(&names))
            }),
            empty_message,
            reading_label: reading.then(|| "Reading…".to_owned()),
            can_refresh: online && !reading,
            refresh_disabled_reason: (!online).then(|| OFFLINE_REASON.to_owned()),
        }
    }
}

/// It says something of an agent or a source and not of an account of it.
pub(crate) fn is_about_no_account(entry: &AccountLimits) -> bool {
    entry.account.is_none() && entry.label.is_none() && entry.windows.is_empty()
}

/// The group `entry` belongs in, made when it is the first.
fn group<'a>(
    groups: &'a mut Vec<LimitsGroupView>,
    entry: &AccountLimits,
) -> &'a mut LimitsGroupView {
    let (id, label) = match (&entry.provider, &entry.source) {
        (Some(agent), _) => (agent.clone(), driver_label(agent).to_owned()),
        (None, Some(source)) => (
            format!("source:{}", accounts::endpoint(source)),
            source.label.clone(),
        ),
        (None, None) => ("other".to_owned(), "Other".to_owned()),
    };
    let at = groups.iter().position(|group| group.id == id);
    let at = at.unwrap_or_else(|| {
        groups.push(LimitsGroupView {
            id,
            label,
            accounts: Vec::new(),
            notes: Vec::new(),
        });
        groups.len() - 1
    });
    &mut groups[at]
}

/// `text` with the full stop it may lack.
pub(crate) fn sentence(text: &str) -> String {
    if text.ends_with(['.', '?', '!']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

pub(crate) fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// What an otd that no longer has a connection answers `effect` with: nobody waits for good.
pub(crate) fn unreachable(effect: &Effect) -> Option<Event> {
    let Effect::AskLimits { ask } = effect else {
        return None;
    };
    Some(Event::Answered {
        ask: ask.clone(),
        answer: Err(ClientFailure::new(
            FailureKind::Unreachable,
            "it does not answer",
        )),
    })
}

/// Make one call, and hand back its answer.
pub(crate) async fn perform<C: crate::client::AppClient>(
    client: &C,
    ask: Ask,
) -> (Event, Option<ClientFailure>) {
    let answer = match ask.question.clone() {
        Question::Stored => client.usage_limits().await.map(Answer::Limits),
        Question::Later { delay } => {
            tokio::time::sleep(delay).await;
            client.usage_limits().await.map(Answer::Limits)
        }
        Question::Fresh { agent } => client.refresh_usage_limits(agent).await.map(Answer::Limits),
        Question::Consents => client.usage_consents().await.map(Answer::Consents),
        Question::Installed => client.agents_list().await.map(|agents| {
            let installed = agents.into_iter().filter(|agent| agent.installed);
            Answer::Installed(installed.map(|agent| agent.id).collect())
        }),
        Question::Consent { agent, allowed } => client
            .set_usage_consent(agent, UsageConsentKind::Limits, allowed)
            .await
            .map(Answer::Consents),
    };
    let failure = answer.as_ref().err().cloned();
    (Event::Answered { ask, answer }, failure)
}

#[cfg(test)]
mod tests;
