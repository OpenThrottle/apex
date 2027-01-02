//! The Needs-you panel of the threads list (OT plan "threads UX round"): one thing that waits on
//! the user at a time, so it can be answered where it is shown. It is a thread with its pending
//! question or permission request, or a question a command run asks (`ot ask`, plan 735b50a9).
//!
//! What needs the user is [`candidates`], and the panel's count, the sidebar's Threads row and the
//! tray all count that one list, so they cannot disagree: every thread [`needs_user`] says, whether
//! the list's filters show it or not, and every open run question, the longest wait first (the
//! order does not move while the list is re-sorted). A run's question arrives whole with the
//! automations list and is answered through it ([`crate::run_question`]). What a thread's request says
//! is not on a row (a row has one line), so the panel reads the thread's newest turn with
//! `chat.turns` (a window of one) and finds the request its events leave unanswered. Nothing new
//! is asked of the daemon.
//!
//! Answering sends the very effects the thread's cards send ([`Effect::RespondPermission`] and
//! [`Effect::AnswerQuestion`]), so the daemon cannot tell the two apart, and the thread, which
//! follows the chat's stored events, shows the answer at once. The row and the panel follow the
//! list stream: the daemon publishes the chat again when a request is resolved, whoever resolved
//! it, and the panel then drops the request, shows the next one the thread asks, or leaves with
//! the thread. A request answered elsewhere is therefore never offered for long, and an answer
//! the daemon refuses ("already answered") reloads the request instead of leaving it up.
//!
//! The free-text reply is the thread's own "answer in your own words" for a question that has
//! exactly one single-choice question: the text is that question's answer. For a permission
//! request there is no such thing as a free answer, so the reply denies it with the text as the
//! deny message, which is what the agent is told (the thread's Deny with a message). A request
//! the panel cannot answer faithfully (several questions, several choices, a delegated thread's
//! ask) says so and offers only Open thread.
//!
//! Keys: `N` steps to the next thread that needs you ([`NEXT_KEY`]); the number keys are the
//! request card's ([`crate::conversation::request_card`]).

use std::collections::{HashMap, HashSet};

use ot_client::domain::{
    AutomationRunId, ChatActivity, ChatAgentEvent, ChatAttention, ChatEvent, ChatId, ChatListItem,
    ChatTurnId, PermissionChoice, Question, QuestionAnswers, QuestionAttachments, TurnStatus,
};
use ot_client::{AutomationGrantOffer, ChatTurnsPage, PushConfirmation, RepositoryGrantOffer};
use serde_json::Value;

use crate::chat_list::{ChatRowState, row_state};
use crate::common::OFFLINE_REASON;
use crate::conversation::{
    AUTOMATION_KEY, PermissionCardView, QuestionCardView, REPOSITORY_KEY, asks_to_push,
    automation_choice, automation_default_scope, option_key, permission_card, permission_summary,
    push_hooks_line, question_card,
};
use crate::effect::Effect;
use crate::run_question::{self, CommandQuestionView, OpenRunQuestion, needs_you_label};
use crate::stepper::StepDirection;
use crate::tool_name::tool_label;

/// The key that steps to the next one that needs you.
pub const NEXT_KEY: &str = "N";

/// What a panel with nothing to answer says it is for.
const TITLE: &str = "Needs you";

/// What the panel can do, from the model's side: events its owner (the list) forwards.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Show the previous or next one that needs you; it wraps.
    Step(StepDirection),
    /// The newest turn of `chat_id` arrived; `token` echoes [`Effect::LoadNeedsYou`].
    Loaded {
        chat_id: ChatId,
        token: u64,
        page: ChatTurnsPage,
    },
    /// The read failed.
    LoadFailed { chat_id: ChatId, token: u64 },
    /// Allow once, always allow in this thread, allow on every run of the automation (with the
    /// default scope the automation's agent can take, decision Q8), or deny, the permission request
    /// `request_id`.
    Permission {
        request_id: String,
        choice: PermissionChoice,
    },
    /// Pick the `index`th option of the question `request_id`.
    Pick { request_id: String, index: usize },
    /// The free-text reply to `request_id`.
    Reply { request_id: String, text: String },
    /// The daemon refused an answer (or it never arrived): offer the request again.
    AnswerFailed { chat_id: ChatId, request_id: String },
    /// What "Allow on every run of <automation>" offers on `request_id`, read with
    /// [`Effect::LoadAutomationOffer`] (plan 01a2804e).
    OfferLoaded {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        offer: Option<AutomationGrantOffer>,
    },
    /// The answer to [`Effect::LoadPushHooks`] (plan 01a29438).
    PushHooksLoaded {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        hooks: Vec<PushConfirmation>,
    },
    /// What "Always allow in this repository" offers on `request_id`, read with
    /// [`Effect::LoadRepositoryOffer`] (plan 01a29438).
    RepositoryOfferLoaded {
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        offer: Option<RepositoryGrantOffer>,
    },
}

/// What a thread that needs the user asks, as read from its newest turn.
#[derive(Clone, Debug, PartialEq)]
enum Request {
    Permission {
        request_id: String,
        tool: String,
        input: Value,
        description: Option<String>,
        blocked_path: Option<String>,
    },
    Question {
        request_id: String,
        questions: Vec<Question>,
    },
    /// A secret the agent asked for: given in the thread, never here.
    Secret { request_id: String, name: String },
    /// Nothing of its own is unanswered: the thread waits on a delegated thread, or the request
    /// was answered a moment ago.
    Elsewhere,
}

/// A thread's pending request and what led up to it.
#[derive(Clone, Debug, PartialEq)]
struct Pending {
    turn_id: Option<ChatTurnId>,
    request: Request,
    /// When the request was made, in Unix milliseconds.
    asked_at_ms: Option<i64>,
    /// "Read 9 files, edited 3 files, ran 1 command": what the agent did before it asked.
    before: Option<String>,
    /// An answer was sent and the thread has not reported it yet.
    in_flight: bool,
    /// What "Allow on every run of <automation>" offers on it, once read (plan 01a2804e).
    offer: Option<Box<AutomationGrantOffer>>,
    /// What "Always allow in this repository" offers on it, once read (plan 01a29438).
    repository: Option<Box<RepositoryGrantOffer>>,
    /// The hooks its `git push` would run, once read (plan 01a29438).
    push_hooks: Vec<PushConfirmation>,
}

/// What the row said when the request was read: when it no longer says it, the read is old.
#[derive(Clone, Debug, PartialEq)]
struct Signature {
    attention: ChatAttention,
    activity: Option<ChatActivity>,
    latest_turn: Option<TurnStatus>,
}

impl Signature {
    fn of(item: &ChatListItem) -> Self {
        Self {
            attention: item.attention,
            activity: item.detail.activity.clone(),
            latest_turn: item.detail.latest_turn,
        }
    }
}

#[derive(Debug)]
enum Load {
    Loading(u64),
    Ready(Box<Pending>),
    Failed,
}

#[derive(Debug)]
struct Entry {
    signature: Signature,
    load: Load,
}

/// One thing that needs the user.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Candidate<'a> {
    Thread(&'a ChatListItem),
    Question(&'a OpenRunQuestion),
}

/// Names a [`Candidate`] across changes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Thread(ChatId),
    Question(AutomationRunId, String),
}

impl<'a> Candidate<'a> {
    fn key(&self) -> Key {
        match self {
            Self::Thread(item) => Key::Thread(item.chat.id),
            Self::Question(q) => Key::Question(q.run_id(), q.name().to_owned()),
        }
    }

    /// Since when it waits, in Unix milliseconds.
    const fn since(&self) -> i64 {
        match self {
            Self::Thread(item) => item.chat.updated_at.0,
            Self::Question(q) => q.question.asked_at.0,
        }
    }

    const fn thread(&self) -> Option<&'a ChatListItem> {
        match self {
            Self::Thread(item) => Some(item),
            Self::Question(_) => None,
        }
    }
}

/// Whether a thread needs the user: a request is open, or its last turn failed and has not been
/// looked at. One put to rest does not.
pub(crate) fn needs_user(item: &ChatListItem) -> bool {
    let chat = &item.chat;
    chat.deleted_at.is_none()
        && chat.settled_at.is_none()
        && chat.snoozed_at.is_none()
        && row_state(item) == ChatRowState::NeedsYou
}

/// The panel's model: what it shows and what it knows of each thread's request.
#[derive(Debug, Default)]
pub(crate) struct NeedsYou {
    current: Option<Key>,
    /// Where the shown one sat in the order, so a thread that leaves is followed by the one
    /// that took its place.
    position: usize,
    entries: HashMap<ChatId, Entry>,
    token: u64,
}

/// Everything that needs the user, longest wait first: the threads among `rows` (the list's,
/// which are the freshest), those of `live` the list does not hold (its filters leave them out),
/// and the runs' `questions`. `resting`: put to rest here, before the daemon heard of it.
pub(crate) fn candidates<'a>(
    rows: &'a [ChatListItem],
    live: &'a [ChatListItem],
    resting: &[ChatId],
    questions: &'a [OpenRunQuestion],
) -> Vec<Candidate<'a>> {
    let listed: HashSet<ChatId> = rows.iter().map(|item| item.chat.id).collect();
    let mut found: Vec<Candidate<'a>> = rows
        .iter()
        .chain(live.iter().filter(|item| !listed.contains(&item.chat.id)))
        .filter(|item| needs_user(item) && !resting.contains(&item.chat.id))
        .map(Candidate::Thread)
        .chain(questions.iter().map(Candidate::Question))
        .collect();
    found.sort_by_key(|candidate| (candidate.since(), candidate.key()));
    found
}

fn find<'a>(candidates: &[Candidate<'a>], id: ChatId) -> Option<&'a ChatListItem> {
    candidates
        .iter()
        .filter_map(Candidate::thread)
        .find(|item| item.chat.id == id)
}

impl NeedsYou {
    /// Settle what is shown after anything changed, forget what is no longer a candidate or
    /// changed under the read, and ask for the request of the thread shown.
    pub(crate) fn sync(&mut self, candidates: &[Candidate<'_>], online: bool) -> Vec<Effect> {
        self.entries.retain(|id, entry| {
            find(candidates, *id).is_some_and(|item| entry.signature == Signature::of(item))
        });
        let shown = self.shown(candidates);
        self.current = shown.map(|at| candidates[at].key());
        if let Some(at) = shown {
            self.position = at;
        }
        let Some(item) = shown
            .filter(|_| online)
            .and_then(|at| candidates[at].thread())
        else {
            return Vec::new();
        };
        let chat_id = item.chat.id;
        // A thread whose turn failed asks nothing: there is no request to read.
        if !item.attention.is_waiting() || self.entries.contains_key(&chat_id) {
            return Vec::new();
        }
        self.token += 1;
        self.entries.insert(
            chat_id,
            Entry {
                signature: Signature::of(item),
                load: Load::Loading(self.token),
            },
        );
        vec![Effect::LoadNeedsYou {
            chat_id,
            token: self.token,
        }]
    }

    /// Where the one to show is: the one shown while it still needs the user, else the one that
    /// took its place in the order.
    fn shown(&self, candidates: &[Candidate<'_>]) -> Option<usize> {
        self.current
            .as_ref()
            .and_then(|key| candidates.iter().position(|c| c.key() == *key))
            .or_else(|| {
                candidates
                    .len()
                    .checked_sub(1)
                    .map(|last| self.position.min(last))
            })
    }

    /// A chat was published again: a request sent from here is no longer in flight to the thread's
    /// knowledge, so it is read again (the next request may look the same as the last).
    pub(crate) fn touched(&mut self, chat_id: ChatId) {
        if let Some(Entry {
            load: Load::Ready(pending),
            ..
        }) = self.entries.get(&chat_id)
            && pending.in_flight
        {
            self.entries.remove(&chat_id);
        }
    }

    pub(crate) fn event(
        &mut self,
        event: Event,
        candidates: &[Candidate<'_>],
        online: bool,
    ) -> Vec<Effect> {
        match event {
            Event::Step(direction) => {
                self.step(candidates, direction);
                Vec::new()
            }
            Event::Loaded {
                chat_id,
                token,
                page,
            } => {
                let mut effects = Vec::new();
                if let Some(entry) = self.entries.get_mut(&chat_id)
                    && matches!(entry.load, Load::Loading(t) if t == token)
                {
                    let pending = pending_of(&page);
                    // In a thread an automation made, a shell prompt may be allowed on every run: the
                    // daemon says whether this turn is the automation's own.
                    let automated =
                        find(candidates, chat_id).is_some_and(|i| i.chat.automation_id.is_some());
                    if let (
                        true,
                        Some(turn_id),
                        Request::Permission {
                            request_id, tool, ..
                        },
                    ) = (automated && online, pending.turn_id, &pending.request)
                        && tool == "Bash"
                    {
                        effects.push(Effect::LoadAutomationOffer {
                            chat_id,
                            turn_id,
                            request_id: request_id.clone(),
                        });
                    }
                    if let (
                        true,
                        Some(turn_id),
                        Request::Permission {
                            request_id,
                            tool,
                            input,
                            ..
                        },
                    ) = (online, pending.turn_id, &pending.request)
                        && asks_to_push(tool, input)
                    {
                        effects.push(Effect::LoadPushHooks {
                            chat_id,
                            turn_id,
                            request_id: request_id.clone(),
                        });
                    }
                    if let (true, Some(turn_id), Request::Permission { request_id, .. }) =
                        (online, pending.turn_id, &pending.request)
                    {
                        effects.push(Effect::LoadRepositoryOffer {
                            chat_id,
                            turn_id,
                            request_id: request_id.clone(),
                        });
                    }
                    entry.load = Load::Ready(Box::new(pending));
                }
                effects
            }
            Event::OfferLoaded {
                chat_id,
                turn_id,
                request_id,
                offer,
            } => {
                if let Some(Entry {
                    load: Load::Ready(pending),
                    ..
                }) = self.entries.get_mut(&chat_id)
                    && pending.turn_id == Some(turn_id)
                    && request_id_of(&pending.request) == Some(request_id.as_str())
                {
                    pending.offer = offer.map(Box::new);
                }
                Vec::new()
            }
            Event::PushHooksLoaded {
                chat_id,
                turn_id,
                request_id,
                hooks,
            } => {
                if let Some(Entry {
                    load: Load::Ready(pending),
                    ..
                }) = self.entries.get_mut(&chat_id)
                    && pending.turn_id == Some(turn_id)
                    && request_id_of(&pending.request) == Some(request_id.as_str())
                {
                    pending.push_hooks = hooks;
                }
                Vec::new()
            }
            Event::RepositoryOfferLoaded {
                chat_id,
                turn_id,
                request_id,
                offer,
            } => {
                if let Some(Entry {
                    load: Load::Ready(pending),
                    ..
                }) = self.entries.get_mut(&chat_id)
                    && pending.turn_id == Some(turn_id)
                    && request_id_of(&pending.request) == Some(request_id.as_str())
                {
                    pending.repository = offer.map(Box::new);
                }
                Vec::new()
            }
            Event::LoadFailed { chat_id, token } => {
                if let Some(entry) = self.entries.get_mut(&chat_id)
                    && matches!(entry.load, Load::Loading(t) if t == token)
                {
                    entry.load = Load::Failed;
                }
                Vec::new()
            }
            Event::AnswerFailed {
                chat_id,
                request_id,
            } => {
                let sent_here = self.ready(chat_id).is_some_and(|p| {
                    p.in_flight && request_id_of(&p.request) == Some(request_id.as_str())
                });
                if sent_here {
                    // Maybe answered elsewhere meanwhile: read what the thread asks now.
                    self.entries.remove(&chat_id);
                }
                Vec::new()
            }
            Event::Permission { request_id, choice } => {
                self.answer(&request_id, online, |chat_id, pending, request| {
                    let Request::Permission { request_id, .. } = request else {
                        return None;
                    };
                    // "Allow on every run" adds the default scope its offer lists, and only while
                    // it can be chosen.
                    let rule = if choice == PermissionChoice::AllowOnAutomation {
                        let offer = pending.offer.as_deref()?;
                        if !automation_choice(offer).can_choose {
                            return None;
                        }
                        Some(
                            offer
                                .scopes
                                .get(automation_default_scope(offer)?)?
                                .rule
                                .clone(),
                        )
                    } else if choice == PermissionChoice::AlwaysAllowInRepository {
                        let offer = pending.repository.as_deref()?;
                        Some(offer.scopes.get(offer.default_scope as usize)?.clone())
                    } else {
                        None
                    };
                    Some(Effect::RespondPermission {
                        chat_id,
                        turn_id: pending.turn_id?,
                        request_id: request_id.clone(),
                        choice,
                        message: None,
                        rule,
                    })
                })
            }
            Event::Pick { request_id, index } => {
                self.answer(&request_id, online, |chat_id, pending, request| {
                    let (question, asked) = single_choice(request)?;
                    let label = question.options.get(index)?.label.clone();
                    Some(Effect::AnswerQuestion {
                        chat_id,
                        turn_id: pending.turn_id?,
                        request_id: asked.to_owned(),
                        answers: Some(answers(question, label)),
                        attachments: QuestionAttachments::new(),
                    })
                })
            }
            Event::Reply { request_id, text } => {
                let text = text.trim().to_owned();
                if text.is_empty() {
                    return Vec::new();
                }
                self.answer(
                    &request_id,
                    online,
                    |chat_id, pending, request| match request {
                        Request::Permission { request_id, .. } => Some(Effect::RespondPermission {
                            chat_id,
                            turn_id: pending.turn_id?,
                            request_id: request_id.clone(),
                            choice: PermissionChoice::Deny,
                            message: Some(text.clone()),
                            rule: None,
                        }),
                        Request::Question { .. } => {
                            let (question, request_id) = single_choice(request)?;
                            Some(Effect::AnswerQuestion {
                                chat_id,
                                turn_id: pending.turn_id?,
                                request_id: request_id.to_owned(),
                                answers: Some(answers(question, text.clone())),
                                attachments: QuestionAttachments::new(),
                            })
                        }
                        Request::Secret { .. } | Request::Elsewhere => None,
                    },
                )
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn has_entry(&self, id: ChatId) -> bool {
        self.entries.contains_key(&id)
    }

    fn ready(&self, chat_id: ChatId) -> Option<&Pending> {
        match &self.entries.get(&chat_id)?.load {
            Load::Ready(pending) => Some(pending),
            _ => None,
        }
    }

    /// Run `build` for the shown thread's pending request when it is `request_id`, still open to
    /// an answer and not already answered from here; mark it sent.
    fn answer(
        &mut self,
        request_id: &str,
        online: bool,
        build: impl FnOnce(ChatId, &Pending, &Request) -> Option<Effect>,
    ) -> Vec<Effect> {
        let Some(chat_id) = self
            .current
            .as_ref()
            .filter(|_| online)
            .and_then(|key| match key {
                Key::Thread(id) => Some(*id),
                Key::Question(..) => None,
            })
        else {
            return Vec::new();
        };
        let Some(Entry {
            load: Load::Ready(pending),
            ..
        }) = self.entries.get_mut(&chat_id)
        else {
            return Vec::new();
        };
        if pending.in_flight || request_id_of(&pending.request) != Some(request_id) {
            return Vec::new();
        }
        let Some(effect) = build(chat_id, pending, &pending.request) else {
            return Vec::new();
        };
        pending.in_flight = true;
        vec![effect]
    }

    fn step(&mut self, candidates: &[Candidate<'_>], direction: StepDirection) {
        let count = candidates.len();
        if count < 2 {
            return;
        }
        let at = self.shown(candidates).unwrap_or(0);
        let to = match direction {
            StepDirection::Next => (at + 1) % count,
            StepDirection::Previous => (at + count - 1) % count,
        };
        self.current = Some(candidates[to].key());
        self.position = to;
    }

    /// The panel as drawn, or `None` when nothing needs the user.
    pub(crate) fn view(
        &self,
        candidates: &[Candidate<'_>],
        agent_names: &HashMap<String, String>,
        now_ms: i64,
        online: bool,
    ) -> Option<NeedsYouView> {
        let at = self.shown(candidates)?;
        let count = candidates.len();
        let mut view = match candidates[at] {
            Candidate::Thread(item) => self.thread_view(item, agent_names, now_ms, online),
            Candidate::Question(question) => question_view(question, now_ms, online),
        };
        view.count = u32::try_from(count).unwrap_or(u32::MAX);
        view.position = format!("{} of {count}", at + 1);
        view.can_step = count > 1;
        view.badge_label = needs_you_label(count);
        Some(view)
    }

    fn thread_view(
        &self,
        item: &ChatListItem,
        agent_names: &HashMap<String, String>,
        now_ms: i64,
        online: bool,
    ) -> NeedsYouView {
        let (project, branch) = item
            .detail
            .place
            .as_ref()
            .map_or((None, None), |p| (p.project.clone(), p.branch.clone()));
        let agent = agent_names
            .get(&item.chat.driver)
            .cloned()
            .unwrap_or_else(|| item.chat.driver.clone());
        let pending = match self.entries.get(&item.chat.id).map(|e| &e.load) {
            Some(Load::Ready(pending)) => Some(pending),
            _ => None,
        };
        let loading = !matches!(
            self.entries.get(&item.chat.id).map(|e| &e.load),
            Some(Load::Ready(_) | Load::Failed)
        );
        let (request, reply) = match pending {
            _ if !item.attention.is_waiting() => (
                NeedsYouRequestView::OpenToAnswer {
                    text: row_line(item),
                    reason: "Its last turn did not finish. Open the thread to see why.".to_owned(),
                },
                None,
            ),
            Some(pending) => request_view(pending, now_ms, online),
            None if loading => (NeedsYouRequestView::Loading, None),
            None => (
                NeedsYouRequestView::OpenToAnswer {
                    text: row_line(item),
                    reason: "Open the thread to see what it asks.".to_owned(),
                },
                None,
            ),
        };
        NeedsYouView {
            chat_id: item.chat.id.to_string(),
            parent_chat_id: item.chat.parent_chat_id.map(|id| id.to_string()),
            thread_title: if item.chat.title.trim().is_empty() {
                "New thread".to_owned()
            } else {
                item.chat.title.clone()
            },
            project,
            agent,
            branch,
            before: pending.and_then(|p| p.before.clone()),
            reply,
            ..NeedsYouView::of(request, "Open thread")
        }
    }
}

/// A run's question as the panel shows it: the automation's name over the question and its choices.
fn question_view(question: &OpenRunQuestion, now_ms: i64, online: bool) -> NeedsYouView {
    let view = run_question::view(
        &question.question,
        &question.automation_name,
        true,
        question.sending,
        online,
        now_ms,
    );
    NeedsYouView {
        run: Some(NeedsYouRunView {
            automation_id: question.automation_id.to_string(),
            run_id: question.run_id().to_string(),
        }),
        thread_title: question.automation_name.clone(),
        agent: "Automation command".to_owned(),
        ..NeedsYouView::of(NeedsYouRequestView::RunQuestion { view }, "Open run")
    }
}

impl NeedsYouView {
    /// A panel around `request`, for its caller to say whose it is and where it sits.
    fn of(request: NeedsYouRequestView, open_label: &str) -> Self {
        Self {
            title: TITLE.to_owned(),
            count: 0,
            position: String::new(),
            can_step: false,
            previous_label: "Previous that needs you".to_owned(),
            next_label: "Next that needs you".to_owned(),
            next_key: NEXT_KEY.to_owned(),
            badge_label: String::new(),
            chat_id: String::new(),
            parent_chat_id: None,
            run: None,
            thread_title: String::new(),
            project: None,
            agent: String::new(),
            branch: None,
            request,
            before: None,
            reply: None,
            open_label: open_label.to_owned(),
        }
    }
}

/// The row's own line about what the thread asks (`Question: …`), for a thread whose request the
/// panel cannot show.
fn row_line(item: &ChatListItem) -> String {
    item.detail
        .activity
        .as_ref()
        .map(|a| match (&a.tool, a.text.is_empty()) {
            (Some(tool), true) => tool_label(tool),
            (Some(tool), false) => format!("{} · {}", tool_label(tool), a.text),
            (None, _) => a.text.clone(),
        })
        .unwrap_or_default()
}

fn request_id_of(request: &Request) -> Option<&str> {
    match request {
        Request::Permission { request_id, .. }
        | Request::Question { request_id, .. }
        | Request::Secret { request_id, .. } => Some(request_id),
        Request::Elsewhere => None,
    }
}

/// The one question of a request the panel can answer faithfully: a single question that takes
/// one option, or the user's own words. Several questions, or several choices, are the thread's.
fn single_choice(request: &Request) -> Option<(&Question, &str)> {
    match request {
        Request::Question {
            request_id,
            questions,
        } => match questions.as_slice() {
            [question] if !question.multi_select => Some((question, request_id)),
            _ => None,
        },
        _ => None,
    }
}

fn answers(question: &Question, answer: String) -> QuestionAnswers {
    std::iter::once((question.question.clone(), answer)).collect()
}

fn request_view(
    pending: &Pending,
    now_ms: i64,
    online: bool,
) -> (NeedsYouRequestView, Option<NeedsYouReplyView>) {
    let waited = pending.asked_at_ms.map(|at| now_ms - at);
    let disabled = if !online {
        Some(OFFLINE_REASON.to_owned())
    } else if pending.in_flight {
        Some("Sending your answer…".to_owned())
    } else {
        None
    };
    match &pending.request {
        Request::Permission {
            request_id,
            tool,
            input,
            description,
            blocked_path,
        } => {
            let card: PermissionCardView = permission_card(
                tool,
                input,
                description.as_deref(),
                blocked_path.as_deref(),
                waited,
            );
            let view = NeedsYouPermissionView {
                request_id: request_id.clone(),
                title: card.title,
                tool_name: card.tool_name,
                command: permission_summary(tool, input, description.as_deref(), None),
                why: card.why,
                push_hooks: push_hooks_line(&pending.push_hooks),
                waiting_label: card.waiting_label,
                allow_label: card.allow_label,
                allow_key: card.allow_key,
                always_label: card.always_label,
                always_key: card.always_key,
                deny_label: card.deny_label,
                deny_key: card.deny_key,
                automation: pending.offer.as_deref().map(automation_button),
                repository_label: repository_label(pending.repository.as_deref()),
                repository_key: pending
                    .repository
                    .as_ref()
                    .map(|_| REPOSITORY_KEY.to_owned())
                    .unwrap_or_default(),
                in_flight: pending.in_flight,
                can_answer: disabled.is_none(),
                disabled_reason: disabled.clone(),
            };
            let reply = NeedsYouReplyView {
                request_id: request_id.clone(),
                label: "Or deny it and say what to do instead".to_owned(),
                placeholder: "Tell the agent what to do instead".to_owned(),
                send_label: "Deny with reply".to_owned(),
                can_send: disabled.is_none(),
                disabled_reason: disabled,
            };
            (NeedsYouRequestView::Permission { view }, Some(reply))
        }
        Request::Question {
            request_id,
            questions,
        } => match single_choice(&pending.request) {
            Some((question, _)) => {
                let card: QuestionCardView = question_card(1, waited);
                let view = NeedsYouQuestionView {
                    request_id: request_id.clone(),
                    title: card.title,
                    waiting_label: card.waiting_label,
                    key_hint: card.key_hint,
                    header: question.header.clone(),
                    question: question.question.clone(),
                    options: question
                        .options
                        .iter()
                        .enumerate()
                        .map(|(index, option)| NeedsYouOptionView {
                            index: u32::try_from(index).unwrap_or(u32::MAX),
                            label: option.label.clone(),
                            description: option.description.clone(),
                            key_hint: option_key(index),
                        })
                        .collect(),
                    in_flight: pending.in_flight,
                    can_answer: disabled.is_none(),
                    disabled_reason: disabled.clone(),
                };
                let reply = NeedsYouReplyView {
                    request_id: request_id.clone(),
                    label: "Or answer in your own words".to_owned(),
                    placeholder: "Reply without opening the thread".to_owned(),
                    send_label: "Send reply".to_owned(),
                    can_send: disabled.is_none(),
                    disabled_reason: disabled,
                };
                (NeedsYouRequestView::Question { view }, Some(reply))
            }
            None => {
                let card = question_card(questions.len(), waited);
                let first = questions
                    .first()
                    .map(|q| q.question.clone())
                    .unwrap_or_default();
                let reason = if questions.len() > 1 {
                    "It asks several questions: answer them in the thread."
                } else {
                    "It takes more than one option: answer it in the thread."
                };
                (
                    NeedsYouRequestView::OpenToAnswer {
                        text: format!("{} {first}", card.title).trim().to_owned(),
                        reason: reason.to_owned(),
                    },
                    None,
                )
            }
        },
        Request::Secret { name, .. } => (
            NeedsYouRequestView::OpenToAnswer {
                text: format!("Wants a secret: {name}"),
                reason: "Give it in the thread, where it stays out of the chat.".to_owned(),
            },
            None,
        ),
        Request::Elsewhere => (
            NeedsYouRequestView::OpenToAnswer {
                text: String::new(),
                reason: "It waits on a delegated thread: answer it in the thread.".to_owned(),
            },
            None,
        ),
    }
}

/// What the newest turn of a thread leaves unanswered, and what the agent did before it.
fn pending_of(page: &ChatTurnsPage) -> Pending {
    let Some(newest) = page.turns.last() else {
        return Pending {
            turn_id: None,
            request: Request::Elsewhere,
            asked_at_ms: None,
            before: None,
            in_flight: false,
            offer: None,
            repository: None,
            push_hooks: Vec::new(),
        };
    };
    let open = match newest.turn.status {
        TurnStatus::Running => true,
        TurnStatus::Queued => newest.turn.job_id.is_some(),
        _ => false,
    };
    let mut events: Vec<&ChatEvent> = newest.events.iter().collect();
    events.sort_by_key(|e| e.id);
    let decoded: Vec<(i64, ChatAgentEvent)> = events
        .iter()
        .filter_map(|e| agent_event(e).map(|a| (e.at.0, a)))
        .collect();
    let resolved: HashSet<&str> = decoded
        .iter()
        .filter_map(|(_, event)| match event {
            ChatAgentEvent::PermissionResolved { request_id, .. }
            | ChatAgentEvent::SecretResolved { request_id, .. }
            | ChatAgentEvent::QuestionAnswered { request_id, .. } => Some(request_id.as_str()),
            _ => None,
        })
        .collect();
    let mut tally = Tally::default();
    let mut found: Option<(Request, i64, Option<String>)> = None;
    if open {
        for (at, event) in &decoded {
            match event {
                ChatAgentEvent::ToolCall { name, input, .. } => tally.add(name, input),
                ChatAgentEvent::PermissionRequested {
                    request_id,
                    tool,
                    input,
                    description,
                    blocked_path,
                } if !resolved.contains(request_id.as_str()) => {
                    found = Some((
                        Request::Permission {
                            request_id: request_id.clone(),
                            tool: tool.clone(),
                            input: input.clone(),
                            description: description.clone(),
                            blocked_path: blocked_path.clone(),
                        },
                        *at,
                        tally.line(),
                    ));
                    break;
                }
                ChatAgentEvent::QuestionAsked {
                    request_id,
                    questions,
                } if !resolved.contains(request_id.as_str()) => {
                    found = Some((
                        Request::Question {
                            request_id: request_id.clone(),
                            questions: questions.clone(),
                        },
                        *at,
                        tally.line(),
                    ));
                    break;
                }
                ChatAgentEvent::SecretRequested { request_id, ask }
                    if !resolved.contains(request_id.as_str()) =>
                {
                    found = Some((
                        Request::Secret {
                            request_id: request_id.clone(),
                            name: ask.name.clone(),
                        },
                        *at,
                        tally.line(),
                    ));
                    break;
                }
                _ => {}
            }
        }
    }
    match found {
        Some((request, at, before)) => Pending {
            turn_id: Some(newest.turn.id),
            request,
            asked_at_ms: Some(at),
            before,
            in_flight: false,
            offer: None,
            repository: None,
            push_hooks: Vec::new(),
        },
        None => Pending {
            turn_id: Some(newest.turn.id),
            request: Request::Elsewhere,
            asked_at_ms: None,
            before: tally.line(),
            in_flight: false,
            offer: None,
            repository: None,
            push_hooks: Vec::new(),
        },
    }
}

/// A stored event as the agent's, the way the thread decodes it.
fn agent_event(event: &ChatEvent) -> Option<ChatAgentEvent> {
    let mut payload = event.payload.clone();
    if let Value::Object(map) = &mut payload {
        map.entry("kind")
            .or_insert_with(|| Value::String(event.kind.clone()));
    }
    serde_json::from_value(payload).ok()
}

/// What the agent did in a turn before it asked: files read, files edited, commands run.
#[derive(Default)]
struct Tally {
    read: usize,
    edited: HashSet<String>,
    unnamed_edits: usize,
    commands: usize,
}

impl Tally {
    fn add(&mut self, tool: &str, input: &Value) {
        match tool {
            "Read" | "NotebookRead" => self.read += 1,
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
                let path = ["file_path", "notebook_path", "path"]
                    .iter()
                    .find_map(|key| input.get(key).and_then(Value::as_str));
                match path {
                    Some(path) => {
                        self.edited.insert(path.to_owned());
                    }
                    None => self.unnamed_edits += 1,
                }
            }
            "Bash" => self.commands += 1,
            _ => {}
        }
    }

    /// "Read 9 files, edited 3 files, ran 1 command"; none when the agent did none of them.
    fn line(&self) -> Option<String> {
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let edited = self.edited.len() + self.unnamed_edits;
        let mut parts = Vec::new();
        if self.read > 0 {
            parts.push(format!("read {}", plural(self.read, "file", "files")));
        }
        if edited > 0 {
            parts.push(format!("edited {}", plural(edited, "file", "files")));
        }
        if self.commands > 0 {
            parts.push(format!(
                "ran {}",
                plural(self.commands, "command", "commands")
            ));
        }
        let line = parts.join(", ");
        let mut chars = line.chars();
        chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
    }
}

/// The panel, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct NeedsYouView {
    /// "Needs you".
    pub title: String,
    /// How many threads need the user.
    pub count: u32,
    /// "1 of 2".
    pub position: String,
    /// Previous and next do something (more than one thread).
    pub can_step: bool,
    pub previous_label: String,
    pub next_label: String,
    /// The key that steps to the next one: "N".
    pub next_key: String,
    /// The label of the button that opens the panel as a sheet on a narrow window: "2 need you".
    pub badge_label: String,
    /// The thread shown; `Intent::OpenChat` opens it. Empty for a run's question.
    pub chat_id: String,
    /// The chat that delegated this one, when an agent did (plan 01a29ab9): its Open thread
    /// shows it beside that parent (`Intent::OpenChatBeside`) instead.
    pub parent_chat_id: Option<String>,
    /// The command run that asks, in place of a thread; `Intent::OpenAutomationRun` opens it.
    pub run: Option<NeedsYouRunView>,
    /// The thread's title, or the name of the run's automation.
    pub thread_title: String,
    pub project: Option<String>,
    /// The agent's name ("Claude Code"); "Automation command" for a run.
    pub agent: String,
    pub branch: Option<String>,
    pub request: NeedsYouRequestView,
    /// What the agent did before it asked: "Read 9 files, edited 3 files, ran 1 command".
    pub before: Option<String>,
    /// The free-text reply; none when the request cannot be answered here.
    pub reply: Option<NeedsYouReplyView>,
    /// "Open thread" or "Open run".
    pub open_label: String,
}

/// The command run a question of the panel belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsYouRunView {
    pub automation_id: String,
    pub run_id: String,
}

/// What the thread is waiting on.
// A view rebuilt every frame, mirrored one to one by its UniFFI record (see `TurnItemView`).
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum NeedsYouRequestView {
    /// The thread's newest turn is being read.
    Loading,
    Question {
        view: NeedsYouQuestionView,
    },
    Permission {
        view: NeedsYouPermissionView,
    },
    /// A command run asks. Answered with `Intent::AnswerRunQuestion`.
    RunQuestion {
        view: CommandQuestionView,
    },
    /// The request cannot be answered faithfully here: `text` is what the row says, `reason`
    /// why. Only Open thread is offered.
    OpenToAnswer {
        text: String,
        reason: String,
    },
}

/// A question with its numbered options.
#[derive(Clone, Debug, PartialEq)]
pub struct NeedsYouQuestionView {
    /// Names the request in every intent (`NeedsYouPick`, `NeedsYouReply`).
    pub request_id: String,
    /// "The agent asks".
    pub title: String,
    /// "Waiting 6 minutes"; empty when it is not known.
    pub waiting_label: String,
    /// "Press a number to pick an option".
    pub key_hint: String,
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<NeedsYouOptionView>,
    pub in_flight: bool,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
}

/// One choice, numbered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsYouOptionView {
    /// Sent with `NeedsYouPick`.
    pub index: u32,
    pub label: String,
    pub description: Option<String>,
    /// The number key that picks it (`1` to `9`).
    pub key_hint: Option<String>,
}

/// A permission request with its two buttons.
#[derive(Clone, Debug, PartialEq)]
pub struct NeedsYouPermissionView {
    /// Names the request in every intent (`NeedsYouAllow`, `NeedsYouDeny`, `NeedsYouReply`).
    pub request_id: String,
    /// "Run this command?".
    pub title: String,
    /// The tool's exact name, when the title says it in words (`PermissionCardView::tool_name`).
    pub tool_name: String,
    /// What it would do: the command, the file or the address.
    pub command: String,
    /// One line on why it waits.
    pub why: String,
    /// The hooks a `git push` request would run (`PermissionCardView::push_hooks`).
    pub push_hooks: String,
    pub waiting_label: String,
    pub allow_label: String,
    pub allow_key: String,
    /// "Always allow cargo test in this thread", and its key; both empty when no safe rule can be
    /// formed (draw no button).
    pub always_label: String,
    pub always_key: String,
    pub deny_label: String,
    pub deny_key: String,
    /// "Allow on every run of <automation>" (plan 01a2804e): only on a turn an automation started,
    /// once read. Sends `NeedsYouAllowOnAutomation`, which adds the scope it names, with no picker.
    pub automation: Option<NeedsYouAutomationView>,
    /// "Always allow cargo test in this repository", once otd's offer is read; empty, with
    /// `repository_key`, when there is none. Sends `NeedsYouAlwaysAllowInRepository`.
    pub repository_label: String,
    pub repository_key: String,
    pub in_flight: bool,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
}

/// The panel's "Always allow in this repository" button, naming the rule it saves; empty without
/// an offer.
fn repository_label(offer: Option<&RepositoryGrantOffer>) -> String {
    offer
        .and_then(|offer| offer.scopes.get(offer.default_scope as usize))
        .map(|rule| format!("Always allow {} in this repository", rule.subject()))
        .unwrap_or_default()
}

/// The Needs-you button that allows a request on every run of its automation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsYouAutomationView {
    /// "Allow on every run of Daily poster".
    pub label: String,
    /// The entry it adds, in code type beside the label: `git log *`. Empty when none can be.
    pub entry: String,
    /// What the automation's agent actually allows when it widens the entry: "On Copilot this
    /// allows every `npm run` command".
    pub widened: Option<String>,
    /// [`AUTOMATION_KEY`]; empty while it cannot be pressed.
    pub key: String,
    /// It can be pressed (the panel's own `can_answer` still applies).
    pub can_choose: bool,
    /// Shown disabled with this: the list is full.
    pub disabled_reason: Option<String>,
    /// Drawn in place of the button: why no entry can be added (a compound command).
    pub refused_reason: Option<String>,
}

/// The Needs-you button for `offer`: the choice's default scope, since the panel has no picker.
fn automation_button(offer: &AutomationGrantOffer) -> NeedsYouAutomationView {
    let choice = automation_choice(offer);
    let scope = choice
        .scopes
        .get(usize::try_from(choice.default_scope).unwrap_or_default());
    NeedsYouAutomationView {
        label: choice.label,
        entry: scope.map(|s| s.entry.clone()).unwrap_or_default(),
        widened: scope.and_then(|s| s.widened.clone()),
        key: if choice.can_choose {
            AUTOMATION_KEY.to_owned()
        } else {
            String::new()
        },
        can_choose: choice.can_choose,
        disabled_reason: choice.disabled_reason,
        refused_reason: choice.refused_reason,
    }
}

/// The free-text reply under a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsYouReplyView {
    pub request_id: String,
    /// "Or answer in your own words".
    pub label: String,
    pub placeholder: String,
    /// "Send reply".
    pub send_label: String,
    pub can_send: bool,
    pub disabled_reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tally_reads_in_words_and_counts_each_edited_file_once() {
        let mut tally = Tally::default();
        assert_eq!(tally.line(), None);
        for _ in 0..9 {
            tally.add("Read", &Value::Null);
        }
        let edit = serde_json::json!({ "file_path": "/a.rs" });
        tally.add("Edit", &edit);
        tally.add("Edit", &edit);
        tally.add("Bash", &Value::Null);
        assert_eq!(
            tally.line().as_deref(),
            Some("Read 9 files, edited 1 file, ran 1 command")
        );
    }
}
