//! Automation runs by what they are about (plan a499dbeb, A15 and A16): the Runs view, which lists
//! the runs of every automation by subject and tag, and the short list an issue's and a pull
//! request's page has of the runs about it. A run's subject and tags are links into the Runs view.
//!
//! Both read `automation.runs` again whenever a run changes (the app's entity stream), keeping as
//! many rows as were loaded.

use ot_client::domain::{AutomationId, AutomationRun, ChatId, RunSubject, UnixMillis};
use ot_client::{Cursor, Page, RunSubjectName};
use serde::{Deserialize, Serialize};

use crate::app::{Intent, Tab};
use crate::automation_detail::{opens_run, trigger_tone};
use crate::automations::{relative_time, run_label, run_reason, run_tone, trigger_label};
use crate::client::{ClientFailure, FailureKind};
use crate::common::Tone;
use crate::drawer::elapsed;
use crate::effect::Effect;
use crate::route_toolbar::{BreadcrumbView, CrumbView, RouteToolbarView, ToolbarActionView};

/// How many runs an issue's or a pull request's page lists.
pub const RUNS_ABOUT_SHOWN: usize = 5;
/// A page of the Runs view, and the most it reads again at once.
const PAGE: u32 = 50;
const PAGE_MAX: u32 = 200;

/// What the runs listed are about. Ids are text, as in an [`Intent`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AutomationRunsSubject {
    Issue {
        repository_id: String,
        key: String,
        /// "#42 Fix the login", as the run or the page had it.
        label: String,
    },
    PullRequest {
        repository_id: String,
        number: u64,
        label: String,
    },
    Thread {
        chat_id: String,
        label: String,
    },
    /// As a person writes it: an issue's key in any repository, or a URL.
    Text {
        text: String,
    },
}

impl AutomationRunsSubject {
    /// A run's subject; a thread is named by `thread`, where its title is known.
    pub(crate) fn of(subject: &RunSubject, thread: ThreadTitle<'_>) -> Self {
        let titled = |key: String, title: &str| format!("{key} {title}").trim_end().to_owned();
        match subject {
            RunSubject::Issue {
                repository_id,
                tracker,
                key,
                title,
                ..
            } => Self::Issue {
                repository_id: repository_id.to_string(),
                key: key.clone(),
                label: titled(tracker.display_key(key), title),
            },
            RunSubject::PullRequest {
                repository_id,
                number,
                title,
                ..
            } => Self::PullRequest {
                repository_id: repository_id.to_string(),
                number: *number,
                label: titled(format!("#{number}"), title),
            },
            RunSubject::Thread { chat_id } => Self::Thread {
                chat_id: chat_id.to_string(),
                label: thread(*chat_id).unwrap_or_else(|| "A thread".to_owned()),
            },
            RunSubject::Url { url } => Self::Text { text: url.clone() },
        }
    }

    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Issue { label, .. }
            | Self::PullRequest { label, .. }
            | Self::Thread { label, .. } => label,
            Self::Text { text } => text
                .strip_prefix("https://")
                .or_else(|| text.strip_prefix("http://"))
                .unwrap_or(text),
        }
    }

    /// As the daemon takes it; `None` when an id in it does not parse.
    fn name(&self) -> Option<RunSubjectName> {
        Some(match self {
            Self::Issue {
                repository_id, key, ..
            } => RunSubjectName::Issue {
                repository_id: repository_id.parse().ok()?,
                key: key.clone(),
            },
            Self::PullRequest {
                repository_id,
                number,
                ..
            } => RunSubjectName::PullRequest {
                repository_id: repository_id.parse().ok()?,
                number: *number,
            },
            Self::Thread { chat_id, .. } => RunSubjectName::Thread {
                chat_id: chat_id.parse().ok()?,
            },
            Self::Text { text } => RunSubjectName::Text { text: text.clone() },
        })
    }

    /// The button that opens the thing itself.
    fn open(&self) -> Option<ToolbarActionView> {
        let (label, intent) = match self {
            Self::Issue {
                repository_id, key, ..
            } => (
                "Open issue",
                Intent::OpenLinkedIssue {
                    repository_id: repository_id.clone(),
                    key: key.clone(),
                },
            ),
            Self::PullRequest {
                repository_id,
                number,
                ..
            } => (
                "Open pull request",
                Intent::OpenPullRequest {
                    repository_id: repository_id.clone(),
                    number: *number,
                },
            ),
            Self::Thread { chat_id, .. } => (
                "Open thread",
                Intent::OpenChat {
                    chat_id: Some(chat_id.clone()),
                },
            ),
            Self::Text { text } if text.contains("://") => {
                ("Open link", Intent::OpenLink { url: text.clone() })
            }
            Self::Text { .. } => return None,
        };
        Some(ToolbarActionView::new(label, intent))
    }
}

/// Which runs the Runs view lists; the default is all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunsFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<AutomationRunsSubject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

impl AutomationRunsFilter {
    #[must_use]
    pub fn of_tag(tag: impl Into<String>) -> Self {
        Self {
            subject: None,
            tag: Some(tag.into()),
        }
    }

    #[must_use]
    pub const fn of_subject(subject: AutomationRunsSubject) -> Self {
        Self {
            subject: Some(subject),
            tag: None,
        }
    }

    /// "Runs about #42 Fix the login", for a window tab.
    pub(crate) fn title(&self) -> String {
        match (&self.subject, &self.tag) {
            (Some(subject), _) => format!("Runs about {}", subject.label()),
            (None, Some(tag)) => format!("Runs tagged {tag}"),
            (None, None) => "Automation runs".to_owned(),
        }
    }
}

/// Names a thread by its id.
pub(crate) type ThreadTitle<'a> = &'a dyn Fn(ChatId) -> Option<String>;

/// Who asked for a page of runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationRunsReader {
    /// The Runs view.
    List,
    /// The page of an issue or a pull request.
    About,
}

/// What `automation.runs` is asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutomationRunsQuery {
    pub subject: Option<RunSubjectName>,
    pub tag: Option<String>,
}

/// What can happen to either list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A page arrived. The fields echo [`Effect::LoadRunsWhere`]; `more` is a page after the first.
    Loaded {
        reader: AutomationRunsReader,
        query: AutomationRunsQuery,
        generation: u64,
        more: bool,
        outcome: Result<Page<AutomationRun>, ClientFailure>,
    },
    /// Every tag a run has.
    TagsLoaded { tags: Vec<String> },
}

/// What the user can do on the Runs view. A UI sends these through `Intent::AutomationRuns`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationRunsInput {
    /// `None` is any tag.
    SetTag {
        tag: Option<String>,
    },
    /// The Subject field: an issue's key or a URL; blank is any subject.
    SetSubject {
        text: String,
    },
    ClearFilters,
    LoadMore,
}

// ----- views -----

/// A run's subject or one of its tags: choosing it lists the runs that share it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationRunLinkView {
    pub label: String,
    /// `Intent::OpenAutomationRuns`.
    pub intent: Intent,
}

/// One run of a history, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationRunRowView {
    pub id: String,
    pub automation_id: String,
    /// Whose run it is, in a list across automations.
    pub automation_name: Option<String>,
    /// "Completed", "Failed", "Skipped" …
    pub status_label: String,
    pub tone: Tone,
    /// The run is queued or running.
    pub open: bool,
    /// "Automations", "Catch-up", "Run now" or "Resumed after usage limit".
    pub trigger_label: String,
    pub trigger_tone: Tone,
    /// "2 h ago": when it started (or, for a run that never did, when it was created).
    pub when_label: String,
    pub when_ms: i64,
    /// "1m 30s"; while running, how long it has run.
    pub duration_label: Option<String>,
    /// "$0.12", once read from the run's chat.
    pub cost_label: Option<String>,
    /// A skipped run's reason, a failure's cause, a usage limit's window.
    pub reason: Option<String>,
    /// Where it worked, for a run that got that far.
    pub checkout_path: Option<String>,
    /// The chat the run wrote; open it with `Intent::OpenChat`.
    pub chat_id: Option<String>,
    pub can_open_chat: bool,
    /// A command run, which has a view of its own (`Intent::OpenAutomationRun`).
    pub can_open_run: bool,
    /// What it is about: "#42 Fix the login". Left out on that issue's own page.
    pub subject: Option<AutomationRunLinkView>,
    pub tags: Vec<AutomationRunLinkView>,
}

pub(crate) fn run_row(
    run: &AutomationRun,
    now: i64,
    automation_name: Option<String>,
    thread: ThreadTitle<'_>,
) -> AutomationRunRowView {
    let when = run.started_at.unwrap_or(run.created_at).0;
    // A question's wait does not count, as in the run's own view.
    let duration_label = run
        .running_ms(UnixMillis(now))
        .filter(|_| run.finished_at.is_some() || run.status.is_open())
        .map(elapsed);
    let link = |label: &str, filter| AutomationRunLinkView {
        label: label.to_owned(),
        intent: Intent::OpenAutomationRuns { filter },
    };
    AutomationRunRowView {
        id: run.id.to_string(),
        automation_id: run.automation_id.to_string(),
        automation_name,
        status_label: run_label(run).to_owned(),
        tone: run_tone(run),
        open: run.status.is_open(),
        trigger_label: trigger_label(run.trigger).to_owned(),
        trigger_tone: trigger_tone(run.trigger),
        when_label: relative_time(now, when),
        when_ms: when,
        duration_label,
        cost_label: run.cost_usd.map(crate::automation_detail::cost_label),
        reason: run_reason(run),
        checkout_path: run.checkout_path.clone(),
        chat_id: run.chat_id.map(|id| id.to_string()),
        can_open_chat: run.chat_id.is_some(),
        can_open_run: opens_run(run),
        subject: run.subject.as_ref().map(|subject| {
            let subject = AutomationRunsSubject::of(subject, thread);
            link(
                subject.label(),
                AutomationRunsFilter::of_subject(subject.clone()),
            )
        }),
        tags: run
            .tags
            .iter()
            .map(|tag| link(tag, AutomationRunsFilter::of_tag(tag)))
            .collect(),
    }
}

/// One entry of the Tag menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationRunsTagView {
    /// "Any tag", then each tag.
    pub label: String,
    pub selected: bool,
    pub input: AutomationRunsInput,
}

/// The Runs view, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationRunsView {
    /// Automations / Runs, and what opens the subject listed.
    pub toolbar: RouteToolbarView,
    /// The Subject field's text; empty while `subject_label` shows in its place.
    pub subject_text: String,
    pub subject_placeholder: String,
    /// A subject chosen on a run: a button that takes it off (`SetSubject` with no text).
    pub subject_label: Option<String>,
    pub tag: Option<String>,
    pub tags: Vec<AutomationRunsTagView>,
    pub can_clear_filters: bool,
    /// Newest first, of every automation.
    pub runs: Vec<AutomationRunRowView>,
    /// Shown in place of the runs while there are none.
    pub empty_message: Option<String>,
    pub loading: bool,
    pub has_more: bool,
    pub can_load_more: bool,
    pub stale: bool,
    /// Why the runs could not be read.
    pub banner: Option<String>,
}

/// The automation runs about an issue or a pull request, on its page. There is no view when there
/// is no run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationRunsAboutView {
    /// "Automation runs".
    pub title: String,
    /// The newest, first.
    pub runs: Vec<AutomationRunRowView>,
    /// "All runs", when there are more.
    pub all: Option<AutomationRunLinkView>,
    /// Why they could not be read.
    pub error: Option<String>,
}

// ----- models -----

/// A list of runs kept up with the daemon: one read at a time, and another after it when a run
/// changed meanwhile.
#[derive(Debug, Default)]
struct RunList {
    query: AutomationRunsQuery,
    runs: Vec<AutomationRun>,
    next: Option<Cursor>,
    generation: u64,
    loading: bool,
    /// Something changed while a read was on its way.
    again: bool,
    loaded: bool,
    online: bool,
    failure: Option<ClientFailure>,
}

impl RunList {
    /// List `query` from the start.
    fn ask(&mut self, query: AutomationRunsQuery, reader: AutomationRunsReader) -> Vec<Effect> {
        *self = Self {
            query,
            generation: self.generation,
            online: self.online,
            ..Self::default()
        };
        self.read(reader)
    }

    fn read(&mut self, reader: AutomationRunsReader) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        if self.loading {
            self.again = true;
            return Vec::new();
        }
        let limit = match reader {
            AutomationRunsReader::List => u32::try_from(self.runs.len())
                .unwrap_or(PAGE_MAX)
                .clamp(PAGE, PAGE_MAX),
            AutomationRunsReader::About => u32::try_from(RUNS_ABOUT_SHOWN).unwrap_or(PAGE),
        };
        self.load(reader, None, limit)
    }

    fn load(
        &mut self,
        reader: AutomationRunsReader,
        after: Option<Cursor>,
        limit: u32,
    ) -> Vec<Effect> {
        self.generation += 1;
        self.loading = true;
        vec![Effect::LoadRunsWhere {
            reader,
            query: self.query.clone(),
            after,
            limit,
            generation: self.generation,
        }]
    }

    fn loaded(
        &mut self,
        reader: AutomationRunsReader,
        (query, generation, more): (&AutomationRunsQuery, u64, bool),
        outcome: Result<Page<AutomationRun>, ClientFailure>,
    ) -> Vec<Effect> {
        if *query != self.query || generation != self.generation {
            return Vec::new();
        }
        self.loading = false;
        match outcome {
            Ok(page) => {
                self.loaded = true;
                self.failure = None;
                self.next = page.next;
                if more {
                    for run in page.items {
                        if self.runs.iter().all(|r| r.id != run.id) {
                            self.runs.push(run);
                        }
                    }
                } else {
                    self.runs = page.items;
                }
            }
            Err(failure) => self.failure = Some(failure),
        }
        if std::mem::take(&mut self.again) {
            return self.read(reader);
        }
        Vec::new()
    }

    fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.again = false;
        }
    }
}

/// The Runs view's model.
#[derive(Debug)]
pub(crate) struct AutomationRunsScreen {
    filter: AutomationRunsFilter,
    list: RunList,
    tags: Vec<String>,
}

impl AutomationRunsScreen {
    pub(crate) fn new(filter: AutomationRunsFilter, online: bool) -> Self {
        Self {
            filter,
            list: RunList {
                online,
                ..RunList::default()
            },
            tags: Vec::new(),
        }
    }

    pub(crate) const fn filter(&self) -> &AutomationRunsFilter {
        &self.filter
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.list.set_online(online);
    }

    fn query(&self) -> AutomationRunsQuery {
        AutomationRunsQuery {
            subject: self
                .filter
                .subject
                .as_ref()
                .and_then(AutomationRunsSubject::name),
            tag: self.filter.tag.clone(),
        }
    }

    /// It came on screen, or a run changed.
    pub(crate) fn refresh(&mut self) -> Vec<Effect> {
        let query = self.query();
        let mut effects = if self.list.query == query {
            self.list.read(AutomationRunsReader::List)
        } else {
            self.list.ask(query, AutomationRunsReader::List)
        };
        if self.list.online {
            effects.push(Effect::LoadAutomationRunTags);
        }
        effects
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Loaded {
                reader,
                query,
                generation,
                more,
                outcome,
            } => self
                .list
                .loaded(reader, (&query, generation, more), outcome),
            Event::TagsLoaded { tags } => {
                self.tags = tags;
                Vec::new()
            }
        }
    }

    pub(crate) fn input(&mut self, input: AutomationRunsInput) -> Vec<Effect> {
        match input {
            AutomationRunsInput::SetTag { tag } => self.filter.tag = tag,
            AutomationRunsInput::SetSubject { text } => {
                let text = text.trim();
                self.filter.subject =
                    (!text.is_empty()).then(|| AutomationRunsSubject::Text { text: text.into() });
            }
            AutomationRunsInput::ClearFilters => self.filter = AutomationRunsFilter::default(),
            AutomationRunsInput::LoadMore => {
                return match self.list.next.clone() {
                    Some(after) if self.can_load_more() => {
                        self.list
                            .load(AutomationRunsReader::List, Some(after), PAGE)
                    }
                    _ => Vec::new(),
                };
            }
        }
        let query = self.query();
        if self.list.query == query {
            return Vec::new();
        }
        self.list.ask(query, AutomationRunsReader::List)
    }

    fn can_load_more(&self) -> bool {
        self.list.next.is_some() && self.list.online && !self.list.loading
    }

    /// `name` names an automation, `thread` a thread.
    pub(crate) fn view(
        &self,
        now: i64,
        name: &dyn Fn(AutomationId) -> Option<String>,
        thread: ThreadTitle<'_>,
    ) -> AutomationRunsView {
        let runs: Vec<_> = self
            .list
            .runs
            .iter()
            .map(|run| {
                let name = name(run.automation_id).unwrap_or_else(|| "An automation".to_owned());
                run_row(run, now, Some(name), thread)
            })
            .collect();
        let filtered = self.filter != AutomationRunsFilter::default();
        // What was typed is no key and no URL: say so where the runs would be.
        let refused = self
            .list
            .failure
            .as_ref()
            .filter(|failure| failure.kind == FailureKind::Invalid);
        let (subject_text, subject_label) = match &self.filter.subject {
            Some(AutomationRunsSubject::Text { text }) => (text.clone(), None),
            Some(subject) => (String::new(), Some(subject.label().to_owned())),
            None => (String::new(), None),
        };
        // A tag in use that no run has any more is still offered, as the one chosen.
        let mut tags = self.tags.clone();
        if let Some(tag) = self.filter.tag.as_ref().filter(|t| !tags.contains(t)) {
            tags.insert(0, tag.clone());
        }
        let choice = |label: String, tag: Option<String>| AutomationRunsTagView {
            label,
            selected: self.filter.tag == tag,
            input: AutomationRunsInput::SetTag { tag },
        };
        AutomationRunsView {
            toolbar: RouteToolbarView {
                breadcrumb: Some(BreadcrumbView::new(
                    vec![CrumbView::new(
                        "Automations",
                        Intent::OpenTab {
                            tab: Tab::Automations,
                        },
                    )],
                    "Runs",
                )),
                secondary: self
                    .filter
                    .subject
                    .as_ref()
                    .and_then(AutomationRunsSubject::open)
                    .into_iter()
                    .collect(),
                ..RouteToolbarView::default()
            },
            subject_text,
            subject_placeholder: "Issue key or URL".to_owned(),
            subject_label,
            tag: self.filter.tag.clone(),
            tags: std::iter::once(choice("Any tag".to_owned(), None))
                .chain(
                    tags.into_iter()
                        .map(|tag| choice(tag.clone(), Some(tag.clone()))),
                )
                .collect(),
            can_clear_filters: filtered,
            empty_message: runs.is_empty().then(|| match refused {
                Some(failure) => failure.message.clone(),
                None if self.list.loaded && filtered => "No run matches.".to_owned(),
                None if self.list.loaded => "No automation has run yet.".to_owned(),
                None if !self.list.online => crate::common::OFFLINE_REASON.to_owned(),
                None if self.list.failure.is_some() => "The runs could not be read.".to_owned(),
                None => "Loading runs…".to_owned(),
            }),
            runs,
            loading: self.list.loading,
            has_more: self.list.next.is_some(),
            can_load_more: self.can_load_more(),
            stale: !self.list.online,
            banner: match refused {
                Some(_) => None,
                None => self.list.failure.as_ref().and_then(ClientFailure::display),
            },
        }
    }
}

/// The runs about the issue or pull request on screen.
#[derive(Debug, Default)]
pub(crate) struct RunsAbout {
    list: RunList,
}

impl RunsAbout {
    /// `subject` came on screen.
    pub(crate) fn show(&mut self, subject: RunSubjectName) -> Vec<Effect> {
        let query = AutomationRunsQuery {
            subject: Some(subject),
            tag: None,
        };
        if self.list.query == query {
            return self.refresh();
        }
        self.list.ask(query, AutomationRunsReader::About)
    }

    /// A run changed, or the daemon is back.
    pub(crate) fn refresh(&mut self) -> Vec<Effect> {
        if self.list.query.subject.is_none() {
            return Vec::new();
        }
        self.list.read(AutomationRunsReader::About)
    }

    /// What it lists the runs of.
    pub(crate) const fn subject(&self) -> Option<&RunSubjectName> {
        self.list.query.subject.as_ref()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.list.set_online(online);
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Loaded {
                reader,
                query,
                generation,
                more,
                outcome,
            } => self
                .list
                .loaded(reader, (&query, generation, more), outcome),
            Event::TagsLoaded { .. } => Vec::new(),
        }
    }

    /// The list for the page of `subject`, which `filter` names; `None` while there is no run.
    pub(crate) fn view(
        &self,
        subject: &RunSubjectName,
        filter: AutomationRunsSubject,
        now: i64,
        name: &dyn Fn(AutomationId) -> Option<String>,
    ) -> Option<AutomationRunsAboutView> {
        if self.subject() != Some(subject) {
            return None;
        }
        // An older otd has no runs about anything.
        let error = self
            .list
            .failure
            .as_ref()
            .filter(|failure| failure.kind != FailureKind::MethodNotFound)
            .and_then(ClientFailure::display);
        if self.list.runs.is_empty() && error.is_none() {
            return None;
        }
        Some(AutomationRunsAboutView {
            title: "Automation runs".to_owned(),
            runs: self
                .list
                .runs
                .iter()
                .take(RUNS_ABOUT_SHOWN)
                .map(|run| AutomationRunRowView {
                    // The page itself.
                    subject: None,
                    ..run_row(run, now, name(run.automation_id), &|_| None)
                })
                .collect(),
            all: self.list.next.is_some().then(|| AutomationRunLinkView {
                label: "All runs".to_owned(),
                intent: Intent::OpenAutomationRuns {
                    filter: AutomationRunsFilter::of_subject(filter),
                },
            }),
            error: error.map(|reason| format!("The runs could not be read: {reason}")),
        })
    }
}

#[cfg(test)]
mod tests;
