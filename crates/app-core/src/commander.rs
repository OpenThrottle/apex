//! The ⌘K palette (plan e563d222): an overlay over whatever screen is showing, not a tab.
//!
//! The screen holds the query, the selection, the id and search lookups (debounced like the
//! search screen's, tagged with a generation so a late answer to an older query is dropped) and
//! the recents. The catalogue of commands is built by the app from the current screen's view
//! (`catalogue`), ranking is `ot-commander`'s, and activating a row hands its target back to the
//! app, which closes the palette and sends the intents it already has.

use std::time::Duration;

use ot_client::IdMatch;
use ot_client::domain::{
    FeedbackKind, IdQuery, SearchHit, SearchMode, SearchResults, SearchSource,
};
use ot_commander::{
    Command, CommandId, EntityKind, Group, IdHit, Input, Recent, RecentKind, Row, RowTarget,
    Section, Shortcut, Span, first_selectable, rank,
};

use crate::actions::rows::ActionCommand;
use crate::app::{Intent, ScreenView, Tab};
use crate::commander_prefs::{CommanderPrefs, RecentEntity, RecentEntityKind};
use crate::common::{OFFLINE_REASON, Tone, work_label};
use crate::control_tip::Control;
use crate::conversation::ActivityVisibility;
use crate::effect::Effect;
use crate::feedback::FeedbackInput;
use crate::model_fetch::ModelDownloadView;
use crate::plans::PlanFilter;
use crate::search::lexical_notice;
use crate::settings::SettingsPage;
use crate::task::StepDirection;

/// How long typing must pause before the lookups are sent. Each search embeds the query in otd:
/// at 120 ms a typed word cost one embedding per character (plan f7745a8b); the commands still
/// filter at every keystroke. The Search screen waits as long.
pub const DEBOUNCE: Duration = Duration::from_millis(250);

/// The most id matches asked for.
pub const ID_LIMIT: u32 = 8;

/// The most search hits shown.
pub const SEARCH_LIMIT: usize = 6;

/// Search runs for queries of at least this many characters (trimmed).
const SEARCH_MIN_CHARS: usize = 2;

// ----- view -----

/// A half-open range of `char` indices into a row's title or id, to highlight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HighlightRange {
    pub start: u32,
    pub end: u32,
}

impl From<Span> for HighlightRange {
    fn from(span: Span) -> Self {
        Self {
            start: span.start,
            end: span.end,
        }
    }
}

/// What a row is, for its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommanderRowKind {
    Command,
    Plan,
    Task,
    Note,
    Chat,
    Context,
    /// "Search for "…"": opens the Search tab with the query.
    SearchFallback,
}

/// One row of the palette, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct CommanderRowView {
    /// Unique within the view; what `Intent::ActivateCommanderRow` and `selected` carry.
    pub id: String,
    pub kind: CommanderRowKind,
    pub title: String,
    /// A task's plan title, a search hit's snippet.
    pub subtitle: Option<String>,
    /// A plan's or task's status label, for id matches.
    pub status: Option<String>,
    pub status_tone: Option<Tone>,
    /// e.g. "⌘N"; only for shortcuts the apps really have.
    pub shortcut_hint: Option<String>,
    /// The matched characters of `title`.
    pub title_highlights: Vec<HighlightRange>,
    /// The dashed id, for rows found by id.
    pub id_text: Option<String>,
    /// The matched characters of `id_text`.
    pub id_highlight: Option<HighlightRange>,
    /// A disabled row can be selected (its reason shows) but activating it does nothing.
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    /// What the row opens is already the page of another tab: activating it selects that tab
    /// instead of opening it again (activating it in a new tab still opens a new one).
    pub open_tab: Option<CommanderOpenTabView>,
}

/// A row's "Tab 2 · switch" pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommanderOpenTabView {
    /// The tab's id, as `WindowTabInput::Select` takes it; for a tab of another window, its
    /// position there (1 is first).
    pub tab_id: String,
    /// The other window of the group (plan 01a2785b) that shows it; `None` for a tab of this
    /// window. Activating the row brings that window forward on that tab.
    pub window: Option<u64>,
    /// "Tab 2 · switch", or "Other window · switch".
    pub label: String,
}

/// One key hint of the palette's footer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommanderHintView {
    /// The keys, as on macOS ("⌘↵"); a UI off macOS shows Ctrl for ⌘.
    pub keys: String,
    pub label: String,
}

/// A titled run of rows.
#[derive(Clone, Debug, PartialEq)]
pub struct CommanderGroupView {
    pub title: String,
    pub rows: Vec<CommanderRowView>,
}

/// The open palette, ready to draw (`AppView::commander`; `None` while it is closed).
#[derive(Clone, Debug, PartialEq)]
pub struct CommanderView {
    /// The text the query box holds.
    pub query: String,
    /// In order. An empty query shows recents, then every command by section; otherwise the
    /// last group is always the "Search for" row.
    pub groups: Vec<CommanderGroupView>,
    /// The selected row's id: Return activates it (`Intent::ActivateCommanderSelection`).
    pub selected: Option<String>,
    /// An id lookup is on its way.
    pub id_lookup_pending: bool,
    /// A search is on its way.
    pub search_pending: bool,
    /// Set when the search hits are keyword-only (the embedding model is not available).
    pub search_mode_note: Option<String>,
    /// With `search_mode_note`, when the model is missing: its download (see
    /// [`crate::model_fetch`]). The app fills it in.
    pub model_download: Option<ModelDownloadView>,
    /// The daemon is unreachable: commands work, lookups are skipped.
    pub stale: bool,
    /// The footer's key hints, in order: ↵ opens here, ⌘↵ in a new tab
    /// (`Intent::ActivateCommanderSelectionInNewTab`), and in a window group ⇧⌘↵ in a new window
    /// (`Intent::ActivateCommanderSelectionInNewWindow`).
    pub hints: Vec<CommanderHintView>,
}

/// The footer's hint for ⇧⌘↵, which a window group adds (plan 01a2785b).
#[must_use]
pub fn new_window_hint() -> CommanderHintView {
    CommanderHintView {
        keys: "⇧⌘↵".to_owned(),
        label: "New window".to_owned(),
    }
}

/// The hint shown while the selected row opens a project: ⇧⌘P pins it, or unpins it.
fn pin_hint() -> CommanderHintView {
    CommanderHintView {
        keys: crate::projects::PIN_PROJECT_KEYS.to_owned(),
        label: "Pin".to_owned(),
    }
}

/// The footer's key hints.
fn footer_hints() -> Vec<CommanderHintView> {
    [("↵", "Open here"), ("⌘↵", "New tab")]
        .into_iter()
        .map(|(keys, label)| CommanderHintView {
            keys: keys.to_owned(),
            label: label.to_owned(),
        })
        .collect()
}

// ----- model -----

/// What can happen to the palette.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Closed,
    /// The text in the query box changed.
    QueryChanged(String),
    /// Move the selection by `delta` rows, wrapping around across groups.
    MoveSelection(i32),
    /// The debounce timer for `token` fired.
    DebounceElapsed {
        token: u64,
    },
    /// Look up again (after reconnecting).
    Refresh,
    IdsResolved {
        generation: u64,
        matches: Vec<IdMatch>,
    },
    IdsFailed {
        generation: u64,
    },
    SearchAnswered {
        generation: u64,
        results: SearchResults,
    },
    SearchFailed {
        generation: u64,
    },
}

/// A row that was activated (enabled), and the query it was activated from. The palette has
/// closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Activated {
    pub row: Row,
    pub query: String,
}

#[derive(Debug)]
pub struct CommanderScreen {
    open: bool,
    query: String,
    /// The selected row's key; reconciled after every change: the top row, until the user picks
    /// one, which is kept for as long as it is a row.
    selected: Option<String>,
    /// The user moved the selection (or picked a disabled row).
    picked: bool,
    /// Bumped on every query change, open and close: the debounce token and the lookups'
    /// generation.
    token: u64,
    online: bool,
    debounce: Duration,
    ids: Vec<IdMatch>,
    /// `ids` answered a full id.
    ids_exact: bool,
    search: Option<SearchResults>,
    ids_pending: bool,
    search_pending: bool,
    prefs: CommanderPrefs,
}

impl CommanderScreen {
    #[must_use]
    pub fn new(debounce: Duration, prefs: CommanderPrefs) -> Self {
        Self {
            open: false,
            query: String::new(),
            selected: None,
            picked: false,
            token: 0,
            online: false,
            debounce,
            ids: Vec::new(),
            ids_exact: false,
            search: None,
            ids_pending: false,
            search_pending: false,
            prefs,
        }
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.ids_pending = false;
            self.search_pending = false;
        }
    }

    /// Another window's recents, merged with this one's (plan 01a2785b).
    pub(crate) fn adopt_prefs(&mut self, prefs: CommanderPrefs) {
        self.prefs = prefs;
    }

    pub(crate) const fn prefs(&self) -> &CommanderPrefs {
        &self.prefs
    }

    fn wants_ids(&self) -> bool {
        IdQuery::parse(&self.query).is_some()
    }

    fn wants_search(&self) -> bool {
        self.query.trim().chars().count() >= SEARCH_MIN_CHARS
    }

    /// The lookups for the current query, now.
    fn lookups(&mut self) -> Vec<Effect> {
        if !self.open || !self.online {
            return Vec::new();
        }
        let query = self.query.trim().to_owned();
        let mut effects = Vec::new();
        if self.wants_ids() {
            self.ids_pending = true;
            effects.push(Effect::ResolveIds {
                query: query.clone(),
                limit: ID_LIMIT,
                generation: self.token,
            });
        }
        if self.wants_search() {
            self.search_pending = true;
            effects.push(Effect::CommanderSearch {
                query,
                generation: self.token,
            });
        }
        effects
    }

    fn reset(&mut self) {
        self.query.clear();
        self.selected = None;
        self.picked = false;
        self.token += 1;
        self.ids.clear();
        self.ids_exact = false;
        self.search = None;
        self.ids_pending = false;
        self.search_pending = false;
    }

    /// Apply an event against the current catalogue and return the effects it calls for.
    pub fn update(&mut self, event: Event, commands: &[Command]) -> Vec<Effect> {
        let effects = match event {
            Event::Opened => {
                if !self.open {
                    self.reset();
                    self.open = true;
                }
                Vec::new()
            }
            Event::Closed => {
                self.open = false;
                self.reset();
                Vec::new()
            }
            Event::QueryChanged(query) => self.query_changed(query),
            Event::MoveSelection(delta) => {
                self.move_selection(delta, commands);
                Vec::new()
            }
            Event::DebounceElapsed { token } if token == self.token => self.lookups(),
            Event::Refresh => self.lookups(),
            Event::IdsResolved {
                generation,
                matches,
            } if self.open && generation == self.token => {
                self.ids_pending = false;
                self.ids_exact = matches!(IdQuery::parse(&self.query), Some(IdQuery::Full(_)));
                self.ids = matches;
                Vec::new()
            }
            Event::IdsFailed { generation } if self.open && generation == self.token => {
                self.ids_pending = false;
                self.ids.clear();
                Vec::new()
            }
            Event::SearchAnswered {
                generation,
                results,
            } if self.open && generation == self.token => {
                self.search_pending = false;
                self.search = Some(results);
                Vec::new()
            }
            Event::SearchFailed { generation } if self.open && generation == self.token => {
                self.search_pending = false;
                self.search = None;
                Vec::new()
            }
            Event::DebounceElapsed { .. }
            | Event::IdsResolved { .. }
            | Event::IdsFailed { .. }
            | Event::SearchAnswered { .. }
            | Event::SearchFailed { .. } => Vec::new(),
        };
        if self.open {
            let groups = self.groups(commands);
            self.selected = self.effective_selection(&groups);
        }
        effects
    }

    fn query_changed(&mut self, query: String) -> Vec<Effect> {
        if !self.open || query == self.query {
            return Vec::new();
        }
        self.query = query;
        self.token += 1;
        let (ids, search) = (self.wants_ids(), self.wants_search());
        // Answers to the previous query stay until this one's arrive, unless they cannot come
        // (not an id any more, too short, or offline).
        if !ids || !self.online {
            self.ids.clear();
            self.ids_exact = false;
        }
        if !search || !self.online {
            self.search = None;
        }
        self.ids_pending = ids && self.online;
        self.search_pending = search && self.online;
        if self.ids_pending || self.search_pending {
            vec![Effect::CommanderDebounce {
                token: self.token,
                delay: self.debounce,
            }]
        } else {
            Vec::new()
        }
    }

    fn move_selection(&mut self, delta: i32, commands: &[Command]) {
        let groups = self.groups(commands);
        let keys: Vec<&str> = groups
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| r.key.as_str()))
            .collect();
        if keys.is_empty() {
            return;
        }
        let current = self
            .effective_selection(&groups)
            .and_then(|key| keys.iter().position(|k| *k == key))
            .unwrap_or(0);
        self.picked = true;
        let len = i64::try_from(keys.len()).unwrap_or(i64::MAX);
        let next = (i64::try_from(current).unwrap_or(0) + i64::from(delta)).rem_euclid(len);
        self.selected = usize::try_from(next)
            .ok()
            .and_then(|i| keys.get(i))
            .map(|k| (*k).to_owned());
    }

    /// The row the user picked if it is still a row, else the first row.
    fn effective_selection(&self, groups: &[Group]) -> Option<String> {
        self.selected
            .as_ref()
            .filter(|key| {
                self.picked && groups.iter().any(|g| g.rows.iter().any(|r| r.key == **key))
            })
            .cloned()
            .or_else(|| first_selectable(groups).map(|r| r.key.clone()))
    }

    fn recents(&self) -> Vec<Recent> {
        let entities = self.prefs.entities.iter().map(|e| Recent {
            kind: match e.kind {
                RecentEntityKind::Plan => RecentKind::Plan,
                RecentEntityKind::Task => RecentKind::Task,
            },
            key: e.id.clone(),
            plan_id: e.plan_id.clone(),
            title: e.title.clone(),
            subtitle: e.plan_title.clone(),
        });
        let commands = self.prefs.commands.iter().map(|id| Recent {
            kind: RecentKind::Command,
            key: id.clone(),
            plan_id: None,
            title: String::new(),
            subtitle: None,
        });
        entities.chain(commands).collect()
    }

    fn groups(&self, commands: &[Command]) -> Vec<Group> {
        let id_hits: Vec<IdHit> = self.ids.iter().map(|m| id_hit(m, self.ids_exact)).collect();
        let search_hits: Vec<ot_commander::SearchHit> = self
            .search
            .iter()
            .flat_map(|r| r.hits.iter())
            .take(SEARCH_LIMIT)
            .map(search_hit)
            .collect();
        let recents = self.recents();
        rank(&Input {
            query: &self.query,
            commands,
            id_hits: &id_hits,
            search_hits: &search_hits,
            recents: &recents,
        })
    }

    /// Activate the row `key`. An enabled row closes the palette and comes back for the app to
    /// act on; a disabled one is selected (so its reason shows) and the palette stays open.
    pub(crate) fn activate(&mut self, key: &str, commands: &[Command]) -> Option<Activated> {
        if !self.open {
            return None;
        }
        let row = self
            .groups(commands)
            .into_iter()
            .flat_map(|g| g.rows)
            .find(|r| r.key == key)?;
        if row.enabled.is_err() {
            self.selected = Some(row.key);
            self.picked = true;
            return None;
        }
        let query = self.query.trim().to_owned();
        self.open = false;
        self.reset();
        Some(Activated { row, query })
    }

    /// Activate the selected row (the return key).
    pub(crate) fn activate_selection(&mut self, commands: &[Command]) -> Option<Activated> {
        if !self.open {
            return None;
        }
        let key = self.effective_selection(&self.groups(commands))?;
        self.activate(&key, commands)
    }

    fn save_if(&self, changed: bool) -> Vec<Effect> {
        if changed {
            vec![Effect::SaveCommanderPrefs {
                prefs: self.prefs.clone(),
            }]
        } else {
            Vec::new()
        }
    }

    /// Remember an opened plan or task.
    pub(crate) fn record_entity(&mut self, entity: RecentEntity) -> Vec<Effect> {
        let changed = self.prefs.record_entity(entity);
        self.save_if(changed)
    }

    /// Remember a command run from the palette.
    pub(crate) fn record_command(&mut self, id: &str) -> Vec<Effect> {
        let changed = self.prefs.record_command(id);
        self.save_if(changed)
    }

    /// Remember a project picked in the plans list's project picker.
    pub(crate) fn record_project(&mut self, id: &str) -> Vec<Effect> {
        let changed = self.prefs.record_project(id);
        self.save_if(changed)
    }

    /// Bring the stored titles of a plan and its tasks up to date.
    pub(crate) fn retitle(
        &mut self,
        plan_id: &str,
        plan_title: &str,
        tasks: &[(String, String)],
    ) -> Vec<Effect> {
        let changed = self.prefs.retitle(plan_id, plan_title, tasks);
        self.save_if(changed)
    }

    /// The palette as a UI should draw it, for the current catalogue.
    #[must_use]
    pub fn view(&self, commands: &[Command]) -> CommanderView {
        self.view_with_tabs(commands, |_| None)
    }

    /// The palette, each row marked with the tab `open_tab` says already shows what it opens.
    pub(crate) fn view_with_tabs(
        &self,
        commands: &[Command],
        open_tab: impl Fn(&RowTarget) -> Option<CommanderOpenTabView>,
    ) -> CommanderView {
        let groups = self.groups(commands);
        let selected = self.effective_selection(&groups);
        let mut hints = footer_hints();
        if selected.as_deref().and_then(project_of_row).is_some() {
            hints.push(pin_hint());
        }
        let search_mode_note = self
            .search
            .as_ref()
            .filter(|r| r.mode == SearchMode::Lexical)
            .map(|r| lexical_notice(r.reason.as_deref()));
        CommanderView {
            query: self.query.clone(),
            groups: groups
                .iter()
                .map(|g| CommanderGroupView {
                    title: g.title.clone(),
                    rows: g
                        .rows
                        .iter()
                        .map(|r| {
                            let mut view = self.row_view(r);
                            view.open_tab = open_tab(&r.target);
                            view
                        })
                        .collect(),
                })
                .collect(),
            selected,
            id_lookup_pending: self.ids_pending,
            search_pending: self.search_pending,
            search_mode_note,
            model_download: None,
            stale: !self.online,
            hints,
        }
    }

    fn row_view(&self, row: &Row) -> CommanderRowView {
        let (kind, entity_id) = match &row.target {
            RowTarget::Command(_) => (CommanderRowKind::Command, None),
            RowTarget::Entity { kind, id, .. } => (
                match kind {
                    EntityKind::Plan => CommanderRowKind::Plan,
                    EntityKind::Task => CommanderRowKind::Task,
                    EntityKind::Note => CommanderRowKind::Note,
                    EntityKind::Chat => CommanderRowKind::Chat,
                    EntityKind::Context => CommanderRowKind::Context,
                },
                Some(id.as_str()),
            ),
            RowTarget::SearchFallback { .. } => (CommanderRowKind::SearchFallback, None),
        };
        let status_tone = row
            .status
            .as_ref()
            .and(entity_id)
            .and_then(|id| self.ids.iter().find(|m| match_id(m) == id))
            .map(|m| {
                Tone::of_work(match m {
                    IdMatch::Plan { status, .. } | IdMatch::Task { status, .. } => *status,
                })
            });
        CommanderRowView {
            id: row.key.clone(),
            kind,
            title: row.title.clone(),
            subtitle: row.subtitle.clone(),
            status: row.status.clone(),
            status_tone,
            shortcut_hint: row.shortcut.as_ref().map(|s| s.0.clone()),
            title_highlights: row.title_spans.iter().copied().map(Into::into).collect(),
            id_text: row.id_span.and(entity_id).map(str::to_owned),
            id_highlight: row.id_span.map(Into::into),
            enabled: row.enabled.is_ok(),
            disabled_reason: row.enabled.clone().err(),
            open_tab: None,
        }
    }
}

fn match_id(m: &IdMatch) -> String {
    match m {
        IdMatch::Plan { id, .. } => id.to_string(),
        IdMatch::Task { id, .. } => id.to_string(),
    }
}

fn id_hit(m: &IdMatch, exact: bool) -> IdHit {
    match m {
        IdMatch::Plan {
            id,
            title,
            status,
            matched,
        } => IdHit {
            kind: EntityKind::Plan,
            id: id.to_string(),
            plan_id: None,
            title: title.clone(),
            subtitle: None,
            status: Some(work_label(*status).to_owned()),
            matched: Span {
                start: matched.start,
                end: matched.end,
            },
            exact,
        },
        IdMatch::Task {
            id,
            plan_id,
            plan_title,
            title,
            status,
            matched,
        } => IdHit {
            kind: EntityKind::Task,
            id: id.to_string(),
            plan_id: Some(plan_id.to_string()),
            title: title.clone(),
            subtitle: Some(plan_title.clone()),
            status: Some(work_label(*status).to_owned()),
            matched: Span {
                start: matched.start,
                end: matched.end,
            },
            exact,
        },
    }
}

fn search_hit(hit: &SearchHit) -> ot_commander::SearchHit {
    let (kind, id, plan_id) = match hit.source {
        SearchSource::Plan => (
            EntityKind::Plan,
            hit.plan_id
                .map_or_else(|| hit.id.clone(), |id| id.to_string()),
            None,
        ),
        SearchSource::Task => (
            EntityKind::Task,
            hit.task_id
                .map_or_else(|| hit.id.clone(), |id| id.to_string()),
            hit.plan_id.map(|id| id.to_string()),
        ),
        SearchSource::Note => (EntityKind::Note, hit.id.clone(), None),
        SearchSource::Chat => (EntityKind::Chat, hit.id.clone(), None),
        SearchSource::Context => (EntityKind::Context, hit.id.clone(), None),
    };
    ot_commander::SearchHit {
        kind,
        id,
        plan_id,
        project_id: hit.project_id.map(|id| id.to_string()),
        title: hit.title.clone(),
        // A thread found by its branch, pull request or project says which as its detail line.
        snippet: hit
            .matched
            .clone()
            .or_else(|| (!hit.snippet.is_empty()).then(|| hit.snippet.clone())),
    }
}

// ----- catalogue -----

/// What the palette can do. Each is one command of the catalogue, and maps to intents the app
/// already has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Go(Tab),
    Filter(PlanFilter),
    /// Back through the navigation history (⌘←), not up the stack: it crosses tabs.
    Back,
    Forward,
    Refresh,
    StartRun,
    CancelRun,
    OpenLiveRun,
    PreviousTask,
    NextTask,
    NewChat,
    ToggleSessionDetails,
    /// Open the find bar over the thread (plan 01a29e9f).
    FindInThread,
    /// Open the sheet that adds a secret to the message (plan 01a2c5bb).
    AddSecret,
    /// Move the idle thread on screen to a linked machine (plan 01a2a1cb, R13).
    ContinueOn,
    ToggleSidebar,
    /// How much of a turn's work threads show.
    Activity(ActivityVisibility),
    PairPhone,
    /// Open the login shell in a new terminal (plan 74423800).
    NewTerminal,
    /// A standalone Browser page in a window tab of its own (plan 01a27bad).
    NewBrowserTab,
    /// Open the feedback sheet for a bug report.
    ReportBug,
    /// Open a thread for an agent to investigate a problem with the app (plan 01a2c5bb).
    TriageIssue,
    /// Open the feedback sheet for a feature request.
    RequestFeature,
    /// Show the Welcome page again (plan 01a2a1c2).
    Welcome,
    /// Open the theme picker (plan 01a2c5ba).
    ChangeTheme,
    /// Cycle System, Light and Dark.
    ChangeAppearance,
    /// Turn broadcast mode on or off.
    BroadcastMode,
    /// Open the Usage page's Model prices sheet (plan 01a2d21c).
    ModelPrices,
    /// Open Settings › Diagnostics (plan 01a2d21b).
    Diagnostics,
    /// Open Settings › Open source licences (plan 01a2d21b).
    Licenses,
    /// Capture the window behind this app into the draft (plan 01a2bf4e).
    TakeSnapShot,
}

const fn tab_slug(tab: Tab) -> &'static str {
    match tab {
        Tab::Plans => "plans",
        Tab::Chats => "chats",
        Tab::Automations => "automations",
        Tab::Projects => "projects",
        Tab::Repositories => "repositories",
        Tab::Skills => "skills",
        Tab::Issues => "issues",
        Tab::PullRequests => "pull-requests",
        Tab::Search => "search",
        Tab::Usage => "usage",
        Tab::Loops => "loops",
        Tab::Settings => "settings",
    }
}

pub(crate) const fn tab_title(tab: Tab) -> &'static str {
    match tab {
        Tab::Plans => "Plans",
        Tab::Chats => "Threads",
        Tab::Automations => "Automations",
        Tab::Projects => "Projects",
        Tab::Repositories => "Repositories",
        Tab::Skills => "Skills",
        Tab::Issues => "Issues",
        Tab::PullRequests => "Pull requests",
        Tab::Search => "Search",
        Tab::Usage => "Usage",
        Tab::Loops => "Loops",
        Tab::Settings => "Settings",
    }
}

const fn tab_keywords(tab: Tab) -> &'static [&'static str] {
    match tab {
        Tab::Plans => &["home", "list", "tasks"],
        Tab::Chats => &["chats", "conversations", "messages", "agent"],
        Tab::Automations => &[
            "schedule",
            "schedules",
            "scheduled",
            "cron",
            "recurring",
            "timer",
            "webhook",
        ],
        Tab::Projects => &["workspaces", "groups"],
        Tab::Repositories => &["repos", "git", "checkouts"],
        Tab::Skills => &["skill", "slash commands", "library"],
        Tab::Issues => &["bugs", "tickets", "linear", "jira", "tracker"],
        Tab::PullRequests => &[
            "pr",
            "prs",
            "merge requests",
            "review",
            "github",
            "gitlab",
            "views",
        ],
        Tab::Search => &["find", "notes", "query"],
        Tab::Usage => &["cost", "tokens", "spend", "stats"],
        Tab::Loops => &["chains", "slots", "runs", "queue", "delegate"],
        Tab::Settings => &["preferences", "options", "devices", "connection"],
    }
}

const fn filter_slug(filter: PlanFilter) -> &'static str {
    match filter {
        PlanFilter::Active => "active",
        PlanFilter::All => "all",
        PlanFilter::InProgress => "in-progress",
        PlanFilter::Pending => "pending",
        PlanFilter::Blocked => "blocked",
        PlanFilter::Completed => "completed",
        PlanFilter::Closed => "closed",
    }
}

const fn filter_keywords(filter: PlanFilter) -> &'static [&'static str] {
    match filter {
        PlanFilter::Active => &["filter", "status", "open", "unfinished", "not done"],
        PlanFilter::All => &["filter", "status", "every plan", "clear filter"],
        PlanFilter::InProgress => &["filter", "status", "running", "active"],
        PlanFilter::Pending => &["filter", "status", "queued", "backlog", "not started"],
        PlanFilter::Blocked => &["filter", "status", "stuck"],
        PlanFilter::Completed => &["filter", "status", "done", "finished"],
        PlanFilter::Closed => &["filter", "status", "canceled", "skipped", "promoted"],
    }
}

impl Action {
    fn all() -> Vec<Self> {
        let mut all: Vec<Self> = Tab::ORDER.into_iter().map(Self::Go).collect();
        all.extend(PlanFilter::ALL.into_iter().map(Self::Filter));
        all.extend([
            Self::Back,
            Self::Forward,
            Self::Refresh,
            Self::StartRun,
            Self::CancelRun,
            Self::OpenLiveRun,
            Self::PreviousTask,
            Self::NextTask,
            Self::NewChat,
            Self::ToggleSessionDetails,
            Self::FindInThread,
            Self::AddSecret,
            Self::ContinueOn,
            Self::ToggleSidebar,
            Self::PairPhone,
            Self::NewTerminal,
            Self::NewBrowserTab,
            Self::ReportBug,
            Self::TriageIssue,
            Self::RequestFeature,
            Self::Welcome,
            Self::ChangeTheme,
            Self::ChangeAppearance,
            Self::BroadcastMode,
            Self::ModelPrices,
            Self::Diagnostics,
            Self::Licenses,
            Self::TakeSnapShot,
        ]);
        all.extend(ActivityVisibility::ALL.into_iter().map(Self::Activity));
        all
    }

    /// The stable command id, e.g. `go-plans`.
    pub(crate) fn id(self) -> String {
        match self {
            Self::Go(tab) => format!("go-{}", tab_slug(tab)),
            Self::Filter(filter) => format!("filter-{}", filter_slug(filter)),
            Self::Back => "back".to_owned(),
            Self::Forward => "forward".to_owned(),
            Self::Refresh => "refresh".to_owned(),
            Self::StartRun => "start-run".to_owned(),
            Self::CancelRun => "cancel-run".to_owned(),
            Self::OpenLiveRun => "open-live-run".to_owned(),
            Self::PreviousTask => "previous-task".to_owned(),
            Self::NextTask => "next-task".to_owned(),
            Self::NewChat => "new-chat".to_owned(),
            Self::ToggleSessionDetails => "toggle-session-details".to_owned(),
            Self::FindInThread => "find-in-thread".to_owned(),
            Self::AddSecret => "add-secret".to_owned(),
            Self::ContinueOn => "continue-on".to_owned(),
            Self::ToggleSidebar => "toggle-sidebar".to_owned(),
            Self::Activity(visibility) => format!("activity-{}", visibility.slug()),
            Self::PairPhone => "pair-phone".to_owned(),
            Self::NewTerminal => "new-terminal".to_owned(),
            Self::NewBrowserTab => "new-browser-tab".to_owned(),
            Self::ReportBug => "report-bug".to_owned(),
            Self::TriageIssue => "triage-issue".to_owned(),
            Self::RequestFeature => "request-feature".to_owned(),
            Self::Welcome => "welcome".to_owned(),
            Self::ChangeTheme => "change-theme".to_owned(),
            Self::ChangeAppearance => "change-appearance".to_owned(),
            Self::BroadcastMode => "broadcast-mode".to_owned(),
            Self::ModelPrices => "model-prices".to_owned(),
            Self::Diagnostics => "diagnostics".to_owned(),
            Self::Licenses => "licenses".to_owned(),
            Self::TakeSnapShot => "take-snapshot".to_owned(),
        }
    }

    pub(crate) fn parse(id: &str) -> Option<Self> {
        Self::all().into_iter().find(|a| a.id() == id)
    }
}

/// What the catalogue is built from.
pub(crate) struct Context<'a> {
    /// The screen under the palette.
    pub screen: &'a ScreenView,
    /// The navigation history has somewhere to go back to, and forward to.
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub online: bool,
    /// Whether a terminal can be opened, from the terminals model.
    pub terminal: Result<(), String>,
    /// Whether "Pair a phone" works, from the settings model.
    pub pair: Result<(), String>,
    /// The layout is wide, so it has a navigation sidebar to hide.
    pub wide: bool,
    /// This app has a Welcome page to show again.
    pub welcome: bool,
    /// This app has the theme picker and can change its color scheme.
    pub appearance_commands: bool,
    /// Whether Take SnapShot works; `None` where windows cannot be captured, which leaves it out.
    pub snap_shot: Option<Result<(), String>>,
    /// The navigation sidebar is hidden.
    pub sidebar_hidden: bool,
    /// How much of a turn's work threads show now.
    pub visibility: ActivityVisibility,
    /// The current repository's actions (plan 69db36ec), each a command of the Actions group.
    pub actions: Vec<ActionCommand>,
    /// The pull requests the Pull requests page has listed: each opens its page.
    pub pull_requests: Vec<PullRequestCommand>,
    /// The projects that are not archived, pinned ones first: each opens its page.
    pub projects: Vec<ProjectCommand>,
}

/// A project ⌘K can open (plan 01a2bf4f).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectCommand {
    pub project_id: String,
    pub name: String,
    /// Listed in the Pinned projects group, before everything else.
    pub pinned: bool,
}

/// The id prefix of a project's command: `open-project:<project id>`.
const OPEN_PROJECT_PREFIX: &str = "open-project:";

/// The project inside a project command's id; `None` for any other command.
pub(crate) fn project_command(command_id: &str) -> Option<&str> {
    command_id.strip_prefix(OPEN_PROJECT_PREFIX)
}

/// The project a palette row opens, from the row's id: what ⇧⌘P pins while it is selected.
#[must_use]
pub fn project_of_row(row_id: &str) -> Option<&str> {
    let command = row_id.strip_prefix("recent:").unwrap_or(row_id);
    project_command(command.strip_prefix("cmd:")?)
}

/// A pull request ⌘K can open (plan 01a2a1b0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCommand {
    pub repository_id: String,
    pub repository: String,
    pub number: u64,
    pub title: String,
}

/// The id prefix of a pull request's command: `open-pull-request:<repository id>:<number>`.
const OPEN_PULL_REQUEST_PREFIX: &str = "open-pull-request:";

/// The repository and number inside a pull request command's id; `None` for any other command.
pub(crate) fn pull_request_command(command_id: &str) -> Option<(String, u64)> {
    let rest = command_id.strip_prefix(OPEN_PULL_REQUEST_PREFIX)?;
    let (repository_id, number) = rest.rsplit_once(':')?;
    Some((repository_id.to_owned(), number.parse().ok()?))
}

/// ⌘K's command for a standalone Browser page (plan 01a27bad).
pub const NEW_BROWSER_TAB_LABEL: &str = "New browser tab";

/// The id prefix of an action's command: `run-action:<action id>`.
const RUN_ACTION_PREFIX: &str = "run-action:";

/// The action id inside an action command's id; `None` for any other command.
pub(crate) fn run_action_id(command_id: &str) -> Option<&str> {
    command_id.strip_prefix(RUN_ACTION_PREFIX)
}

fn allowed(can: bool, reason: Option<&String>) -> Result<(), String> {
    if can {
        Ok(())
    } else {
        Err(reason.map_or_else(|| "Not available right now".to_owned(), Clone::clone))
    }
}

/// The commands for the screen in `ctx`. A command that cannot run now is listed with its reason,
/// except Go back and Go forward, which are listed only when the history has somewhere to go.
pub(crate) fn catalogue(ctx: &Context<'_>) -> Vec<Command> {
    let mut out = Vec::new();
    let mut add = |action: Action,
                   title: String,
                   keywords: &[&str],
                   section: Section,
                   enabled: Result<(), String>| {
        out.push(Command {
            id: CommandId(action.id()),
            title,
            keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
            note: None,
            section,
            shortcut: None,
            enabled,
        });
    };
    for tab in Tab::ORDER {
        add(
            Action::Go(tab),
            format!("Go to {}", tab_title(tab)),
            tab_keywords(tab),
            Section::Navigate,
            Ok(()),
        );
    }
    // Listed only when the history has somewhere to go; the in-page shortcut is the hint.
    if ctx.can_go_back {
        add(
            Action::Back,
            "Go back".to_owned(),
            &["back", "previous screen", "return", "history"],
            Section::Navigate,
            Ok(()),
        );
    }
    if ctx.can_go_forward {
        add(
            Action::Forward,
            "Go forward".to_owned(),
            &["forward", "next screen", "history"],
            Section::Navigate,
            Ok(()),
        );
    }
    for filter in PlanFilter::ALL {
        let title = match filter {
            PlanFilter::All => "Show all plans".to_owned(),
            other => format!("Show {} plans", other.label().to_lowercase()),
        };
        add(
            Action::Filter(filter),
            title,
            filter_keywords(filter),
            Section::Plan,
            Ok(()),
        );
    }
    match ctx.screen {
        ScreenView::TaskDetail { view } => {
            add(
                Action::PreviousTask,
                "Previous task".to_owned(),
                &["prev", "up", "before"],
                Section::Plan,
                if view.previous_task_id.is_some() {
                    Ok(())
                } else {
                    Err("The plan has no other task".to_owned())
                },
            );
            add(
                Action::NextTask,
                "Next task".to_owned(),
                &["down", "after"],
                Section::Plan,
                if view.next_task_id.is_some() {
                    Ok(())
                } else {
                    Err("The plan has no other task".to_owned())
                },
            );
        }
        ScreenView::PlanDetail { view } => {
            add(
                Action::StartRun,
                "Start run".to_owned(),
                &["run", "execute", "loop", "go"],
                Section::Run,
                allowed(view.can_start_run, view.start_disabled_reason.as_ref()),
            );
            add(
                Action::CancelRun,
                "Cancel run".to_owned(),
                &["stop", "abort", "halt"],
                Section::Run,
                allowed(view.can_cancel_run, view.cancel_disabled_reason.as_ref()),
            );
            add(
                Action::OpenLiveRun,
                "Open live run".to_owned(),
                &["output", "log", "watch", "progress"],
                Section::Run,
                if view.runs.is_empty() {
                    Err("This plan has not run yet".to_owned())
                } else {
                    Ok(())
                },
            );
        }
        ScreenView::Run { view } => {
            add(
                Action::StartRun,
                "Start run".to_owned(),
                &["run", "execute", "loop", "go"],
                Section::Run,
                allowed(view.can_start, view.start_disabled_reason.as_ref()),
            );
            add(
                Action::CancelRun,
                "Cancel run".to_owned(),
                &["stop", "abort", "halt"],
                Section::Run,
                allowed(view.can_cancel, view.cancel_disabled_reason.as_ref()),
            );
        }
        _ => {}
    }
    add(
        Action::NewChat,
        "New thread".to_owned(),
        &["chat", "new chat", "conversation", "ask", "agent"],
        Section::Chat,
        Ok(()),
    );
    if let Some(enabled) = ctx.snap_shot.clone() {
        add(
            Action::TakeSnapShot,
            "Take SnapShot".to_owned(),
            &[
                "screenshot",
                "capture",
                "window",
                "screen",
                "picture",
                "snap shot",
            ],
            Section::Chat,
            enabled,
        );
    }
    add(
        Action::NewTerminal,
        crate::terminal::NEW_TERMINAL_LABEL.to_owned(),
        &[
            "terminal",
            "shell",
            "console",
            "zsh",
            "bash",
            "command line",
            "tty",
        ],
        Section::View,
        ctx.terminal.clone(),
    );
    add(
        Action::NewBrowserTab,
        NEW_BROWSER_TAB_LABEL.to_owned(),
        &[
            "browser",
            "web",
            "page",
            "website",
            "url",
            "address",
            "internet",
            "open link",
        ],
        Section::View,
        if ctx.online {
            Ok(())
        } else {
            Err(OFFLINE_REASON.to_owned())
        },
    );
    add(
        Action::ModelPrices,
        "Model prices".to_owned(),
        &[
            "usage",
            "cost",
            "custom price",
            "set price",
            "rates",
            "unpriced",
            "map model",
        ],
        Section::Settings,
        if ctx.online {
            Ok(())
        } else {
            Err(OFFLINE_REASON.to_owned())
        },
    );
    add(
        Action::Licenses,
        "Open source licences".to_owned(),
        &["licenses", "licences", "legal", "credits", "attribution"],
        Section::Settings,
        Ok(()),
    );
    add(
        Action::Diagnostics,
        "Open Diagnostics".to_owned(),
        &[
            "diagnostics",
            "logs",
            "processes",
            "cpu",
            "memory",
            "errors",
            "failures",
            "traces",
            "opentelemetry",
            "otlp",
        ],
        Section::Settings,
        Ok(()),
    );
    add(
        Action::PairPhone,
        "Pair a phone".to_owned(),
        &["phone", "iphone", "device", "mobile", "pairing"],
        Section::Settings,
        ctx.pair.clone(),
    );
    // Listed only while a thread is on screen: a wide window shows the one selected beside the
    // list, a narrow one only the thread it opened.
    let thread = match ctx.screen {
        ScreenView::ChatList {
            selected: Some(chat),
            ..
        } if ctx.wide => Some(chat),
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    };
    if let Some(thread) = thread {
        add(
            Action::ToggleSessionDetails,
            if thread.drawer_open {
                "Hide session details"
            } else {
                "Show session details"
            }
            .to_owned(),
            &[
                "drawer",
                "details",
                "inspector",
                "info",
                "cost",
                "environment",
            ],
            Section::Chat,
            Ok(()),
        );
    }
    if thread.is_some() {
        add(
            Action::FindInThread,
            "Find in thread".to_owned(),
            &["search", "find", "match", "text", "look for", "in chat"],
            Section::Chat,
            Ok(()),
        );
    }
    add(
        Action::AddSecret,
        "Add a secret".to_owned(),
        &[
            "api key",
            "password",
            "token",
            "credential",
            "1password",
            "private file",
        ],
        Section::Chat,
        if !ctx.online {
            Err(OFFLINE_REASON.to_owned())
        } else if thread.is_some_and(|thread| thread.archived.is_some()) {
            Err("This thread is archived".to_owned())
        } else {
            Ok(())
        },
    );
    // Only for an idle thread while a linked machine exists.
    if thread.is_some_and(|thread| thread.can_continue_on) {
        add(
            Action::ContinueOn,
            crate::continue_on::LABEL.to_owned(),
            &[
                "move",
                "transfer",
                "handoff",
                "machine",
                "another computer",
                "environment",
                "host",
            ],
            Section::Chat,
            Ok(()),
        );
    }
    for visibility in ActivityVisibility::ALL {
        add(
            Action::Activity(visibility),
            format!("Activity: {}", visibility.label()),
            &[
                "view",
                "thread",
                "tool calls",
                "steps",
                "thoughts",
                "visibility",
                "quiet",
                "focus",
            ],
            Section::View,
            if visibility == ctx.visibility {
                Err("Already showing this".to_owned())
            } else {
                Ok(())
            },
        );
    }
    add(
        Action::ToggleSidebar,
        if ctx.sidebar_hidden {
            "Show sidebar"
        } else {
            "Hide sidebar"
        }
        .to_owned(),
        &["sidebar", "navigation", "tabs", "toggle", "collapse"],
        Section::View,
        if ctx.wide {
            Ok(())
        } else {
            Err("A narrow window has no sidebar".to_owned())
        },
    );
    if ctx.appearance_commands {
        add(
            Action::ChangeTheme,
            "Change theme".to_owned(),
            &[
                "theme",
                "palette",
                "colors",
                "colours",
                "appearance",
                "look",
            ],
            Section::View,
            Ok(()),
        );
        add(
            Action::ChangeAppearance,
            "Change appearance".to_owned(),
            &[
                "color scheme",
                "dark mode",
                "light mode",
                "system",
                "night",
                "theme",
            ],
            Section::View,
            Ok(()),
        );
        add(
            Action::BroadcastMode,
            "Broadcast mode (beta)".to_owned(),
            &[
                "screen share",
                "streaming",
                "presenting",
                "recording",
                "privacy",
                "hide secrets",
                "redact",
                "mask",
            ],
            Section::View,
            Ok(()),
        );
    }
    add(
        Action::Refresh,
        "Refresh".to_owned(),
        &["reload", "update", "sync"],
        Section::View,
        if ctx.online {
            Ok(())
        } else {
            Err(OFFLINE_REASON.to_owned())
        },
    );
    add(
        Action::ReportBug,
        "Report a bug".to_owned(),
        &["bug", "issue", "report", "problem", "feedback", "github"],
        Section::Help,
        Ok(()),
    );
    add(
        Action::TriageIssue,
        "Triage an issue".to_owned(),
        &[
            "bug",
            "problem",
            "investigate",
            "diagnose",
            "debug",
            "broken",
            "support",
            "agent",
        ],
        Section::Help,
        if ctx.online {
            Ok(())
        } else {
            Err(OFFLINE_REASON.to_owned())
        },
    );
    add(
        Action::RequestFeature,
        "Request a feature".to_owned(),
        &[
            "feature", "request", "idea", "suggest", "feedback", "github",
        ],
        Section::Help,
        Ok(()),
    );
    if ctx.welcome {
        add(
            Action::Welcome,
            "Welcome to OpenThrottle".to_owned(),
            &["welcome", "setup", "onboarding", "getting started", "help"],
            Section::Help,
            Ok(()),
        );
    }
    for action in &ctx.actions {
        out.push(Command {
            id: CommandId(format!("{RUN_ACTION_PREFIX}{}", action.action_id)),
            title: action.name.clone(),
            keywords: [
                "run",
                "action",
                "command",
                "script",
                action.command.as_str(),
            ]
            .iter()
            .filter(|k| !k.is_empty())
            .map(|k| (*k).to_owned())
            .collect(),
            note: action.note.clone(),
            section: Section::Actions,
            shortcut: action.shortcut.clone().map(Shortcut),
            enabled: action.enabled.clone(),
        });
    }
    for project in &ctx.projects {
        out.push(Command {
            id: CommandId(format!("{OPEN_PROJECT_PREFIX}{}", project.project_id)),
            title: format!("Open project {}", project.name),
            keywords: vec!["project".to_owned()],
            note: None,
            section: if project.pinned {
                Section::PinnedProjects
            } else {
                Section::Projects
            },
            shortcut: None,
            enabled: Ok(()),
        });
    }
    for pull in &ctx.pull_requests {
        out.push(Command {
            id: CommandId(format!(
                "{OPEN_PULL_REQUEST_PREFIX}{}:{}",
                pull.repository_id, pull.number
            )),
            title: format!("Open pull request #{}: {}", pull.number, pull.title),
            keywords: [
                "pr",
                "pull request",
                "merge request",
                "review",
                pull.repository.as_str(),
            ]
            .iter()
            .filter(|k| !k.is_empty())
            .map(|k| (*k).to_owned())
            .collect(),
            note: None,
            section: Section::Navigate,
            shortcut: None,
            enabled: Ok(()),
        });
    }
    for command in &mut out {
        let hint = match Action::parse(&command.id.0) {
            Some(Action::Back) => Some("⌘←".to_owned()),
            Some(Action::Forward) => Some("⌘→".to_owned()),
            Some(Action::FindInThread) => Some("⌘F".to_owned()),
            Some(Action::ChangeTheme) => Some("⌥⌘A".to_owned()),
            Some(Action::ChangeAppearance) => Some("⌥⇧⌘A".to_owned()),
            Some(Action::ToggleSidebar) => Control::HideSidebar.shortcut(true),
            Some(Action::ToggleSessionDetails) => Control::HideSessionDetails.shortcut(true),
            Some(Action::NewTerminal) => Some(crate::terminal::new_terminal_shortcut(true)),
            // ⌘N starts a thread on the Threads tab only; elsewhere the row has no shortcut.
            Some(Action::NewChat)
                if matches!(
                    ctx.screen,
                    ScreenView::ChatList { .. } | ScreenView::Chat { .. }
                ) =>
            {
                Control::NewThread.shortcut(true)
            }
            _ => continue,
        };
        command.shortcut = hint.map(Shortcut);
    }
    out
}

/// The intents an action sends, from `screen`. `on_plans_list` is whether the plans list is the
/// only screen (a filter from anywhere else opens it first).
pub(crate) fn intents(action: Action, screen: &ScreenView, on_plans_list: bool) -> Vec<Intent> {
    match action {
        Action::Go(tab) => vec![Intent::OpenTab { tab }],
        Action::Filter(filter) => {
            let mut intents = Vec::new();
            if !on_plans_list {
                intents.push(Intent::OpenTab { tab: Tab::Plans });
            }
            intents.push(Intent::SetPlanFilter { filter });
            intents
        }
        Action::Back => vec![Intent::HistoryBack],
        Action::Forward => vec![Intent::HistoryForward],
        Action::Refresh => vec![Intent::Refresh],
        Action::StartRun => vec![Intent::StartRun],
        Action::CancelRun => vec![Intent::CancelRun],
        Action::OpenLiveRun => match screen {
            ScreenView::PlanDetail { view } => vec![Intent::OpenRun {
                plan_id: view.plan_id.clone(),
                run_id: None,
            }],
            _ => Vec::new(),
        },
        Action::PreviousTask => vec![Intent::StepTask {
            direction: StepDirection::Previous,
        }],
        Action::NextTask => vec![Intent::StepTask {
            direction: StepDirection::Next,
        }],
        Action::NewChat => vec![Intent::OpenChat { chat_id: None }],
        Action::ToggleSessionDetails => vec![Intent::ToggleChatDrawer],
        Action::FindInThread => vec![Intent::OpenThreadFind],
        Action::AddSecret => vec![Intent::AddSecret],
        Action::ContinueOn => vec![Intent::ContinueOn {
            input: crate::continue_on::ContinueOnInput::Open,
        }],
        Action::ChangeTheme => vec![Intent::ToggleThemePicker],
        Action::ChangeAppearance => vec![Intent::CycleAppearance],
        Action::BroadcastMode => vec![Intent::ToggleBroadcastMode],
        Action::ModelPrices => vec![
            Intent::OpenTab { tab: Tab::Usage },
            Intent::UsagePrices {
                input: crate::usage_prices::UsagePricesInput::Open { model: None },
            },
        ],
        Action::TakeSnapShot => vec![Intent::TakeSnapShot],
        Action::ToggleSidebar => vec![Intent::ToggleSidebar],
        Action::Activity(visibility) => vec![Intent::SetActivityVisibility { visibility }],
        Action::NewTerminal => vec![Intent::NewTerminal],
        Action::NewBrowserTab => vec![Intent::NewBrowserPage { url: None }],
        Action::ReportBug => vec![Intent::Feedback {
            input: FeedbackInput::Open {
                kind: FeedbackKind::Bug,
            },
        }],
        Action::TriageIssue => vec![Intent::Feedback {
            input: FeedbackInput::Investigate,
        }],
        Action::RequestFeature => vec![Intent::Feedback {
            input: FeedbackInput::Open {
                kind: FeedbackKind::Feature,
            },
        }],
        Action::Welcome => vec![Intent::Welcome {
            input: crate::welcome::WelcomeInput::Open,
        }],
        Action::Licenses => vec![Intent::OpenSettingsPage {
            page: SettingsPage::Licenses,
        }],
        Action::Diagnostics => vec![Intent::OpenSettingsPage {
            page: SettingsPage::Diagnostics,
        }],
        Action::PairPhone => vec![
            Intent::OpenSettingsPage {
                page: SettingsPage::PairedDevices,
            },
            Intent::StartPairing,
        ],
    }
}

/// The intents that search for `query` on the Search tab.
pub(crate) fn search_intents(query: &str) -> Vec<Intent> {
    vec![
        Intent::OpenTab { tab: Tab::Search },
        Intent::SetQuery {
            query: query.to_owned(),
        },
        Intent::SubmitQuery,
    ]
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{IdRange, PlanId, TaskId, WorkStatus};

    use super::*;
    use crate::plans::PlansScreen;

    fn plans_screen() -> ScreenView {
        ScreenView::Plans {
            view: PlansScreen::new().view(),
        }
    }

    fn commands(online: bool) -> Vec<Command> {
        catalogue(&Context {
            screen: &plans_screen(),
            can_go_back: false,
            can_go_forward: false,
            online,
            terminal: if online {
                Ok(())
            } else {
                Err(OFFLINE_REASON.to_owned())
            },
            pair: Ok(()),
            wide: true,
            welcome: false,
            appearance_commands: true,
            snap_shot: None,
            sidebar_hidden: false,
            visibility: ActivityVisibility::default(),
            actions: Vec::new(),
            pull_requests: Vec::new(),
            projects: Vec::new(),
        })
    }

    #[test]
    fn a_pinned_project_leads_the_palette_and_a_row_names_its_project() {
        let project = |id: &str, name: &str, pinned: bool| ProjectCommand {
            project_id: id.to_owned(),
            name: name.to_owned(),
            pinned,
        };
        let cmds = catalogue(&Context {
            screen: &plans_screen(),
            can_go_back: false,
            can_go_forward: false,
            online: true,
            terminal: Ok(()),
            pair: Ok(()),
            wide: true,
            welcome: false,
            appearance_commands: true,
            snap_shot: None,
            sidebar_hidden: false,
            visibility: ActivityVisibility::default(),
            actions: Vec::new(),
            pull_requests: Vec::new(),
            projects: vec![project("p1", "Site", true), project("p2", "Apex", false)],
        });
        let mut screen = CommanderScreen::new(DEBOUNCE, CommanderPrefs::default());
        screen.record_command("open-project:p1");
        screen.record_command("open-project:p2");
        screen.update(Event::Opened, &cmds);
        let view = screen.view(&cmds);
        let titles: Vec<&str> = view.groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles[..2], ["Pinned projects", "Recent"]);
        assert_eq!(titles.last(), Some(&"Projects"));
        assert_eq!(view.groups[0].rows[0].title, "Open project Site");
        // Pinned, it is not repeated under Recent.
        let recent: Vec<_> = view.groups[1].rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(recent, ["recent:cmd:open-project:p2"]);
        assert_eq!(view.hints.last().map(|h| h.label.as_str()), Some("Pin"));
        assert_eq!(project_of_row(recent[0]), Some("p2"));
        assert_eq!(project_of_row(&view.groups[0].rows[0].id), Some("p1"));
        assert_eq!(project_of_row("cmd:go-plans"), None);
    }

    /// The navigation rows with their shortcut hints, given what the history allows.
    fn history_rows(can_go_back: bool, can_go_forward: bool) -> Vec<(String, Option<String>)> {
        catalogue(&Context {
            screen: &plans_screen(),
            can_go_back,
            can_go_forward,
            online: true,
            terminal: Ok(()),
            pair: Ok(()),
            wide: true,
            welcome: false,
            appearance_commands: true,
            snap_shot: None,
            sidebar_hidden: false,
            visibility: ActivityVisibility::default(),
            actions: Vec::new(),
            pull_requests: Vec::new(),
            projects: Vec::new(),
        })
        .into_iter()
        .filter(|c| matches!(c.id.0.as_str(), "back" | "forward"))
        .map(|c| (c.title, c.shortcut.map(|s| s.0)))
        .collect()
    }

    #[test]
    fn typing_schedule_finds_automations() {
        let commands = commands(true);
        for query in ["schedule", "schedules", "scheduled", "automation"] {
            let groups = ot_commander::rank(&ot_commander::Input {
                query,
                commands: &commands,
                id_hits: &[],
                search_hits: &[],
                recents: &[],
            });
            let first = groups.iter().flat_map(|g| g.rows.iter()).next();
            assert_eq!(
                first.map(|row| row.key.as_str()),
                Some("cmd:go-automations"),
                "{query}"
            );
        }
    }

    #[test]
    fn new_terminal_is_listed_with_its_shortcut_and_opens_a_shell() {
        let rows = commands(true);
        let row = rows
            .iter()
            .find(|c| c.id.0 == "new-terminal")
            .expect("listed");
        assert_eq!(row.title, "New terminal");
        assert_eq!(row.shortcut.as_ref().map(|s| s.0.as_str()), Some("⌃⇧`"));
        assert!(row.enabled.is_ok());
        assert_eq!(
            intents(Action::NewTerminal, &plans_screen(), true),
            [Intent::NewTerminal]
        );
        let offline = commands(false);
        let row = offline.iter().find(|c| c.id.0 == "new-terminal");
        assert!(row.is_some_and(|c| c.enabled.is_err()));
    }

    #[test]
    fn report_a_bug_and_request_a_feature_open_the_feedback_sheet() {
        for (id, title, kind, action) in [
            (
                "report-bug",
                "Report a bug",
                FeedbackKind::Bug,
                Action::ReportBug,
            ),
            (
                "request-feature",
                "Request a feature",
                FeedbackKind::Feature,
                Action::RequestFeature,
            ),
        ] {
            for online in [true, false] {
                let rows = commands(online);
                let row = rows.iter().find(|c| c.id.0 == id).expect("listed");
                assert_eq!(row.title, title);
                assert_eq!(row.section, Section::Help);
                assert!(row.enabled.is_ok());
                assert_eq!(
                    intents(action, &plans_screen(), online),
                    [Intent::Feedback {
                        input: FeedbackInput::Open { kind }
                    }]
                );
            }
            assert_eq!(Action::parse(id), Some(action));
        }
    }

    #[test]
    fn model_prices_opens_the_sheet_over_usage_and_needs_the_daemon() {
        let listed = |online: bool| {
            let rows = commands(online);
            rows.into_iter().find(|c| c.id.0 == "model-prices")
        };
        assert!(listed(true).is_some_and(|c| c.title == "Model prices" && c.enabled.is_ok()));
        assert!(listed(false).is_some_and(|c| c.enabled.is_err()));
        assert_eq!(
            intents(Action::ModelPrices, &plans_screen(), true),
            [
                Intent::OpenTab { tab: Tab::Usage },
                Intent::UsagePrices {
                    input: crate::usage_prices::UsagePricesInput::Open { model: None }
                },
            ]
        );
    }

    #[test]
    fn triage_an_issue_is_listed_by_the_bug_report_and_needs_the_daemon() {
        let rows = commands(true);
        let at = |id: &str| rows.iter().position(|c| c.id.0 == id).expect("listed");
        assert_eq!(at("triage-issue"), at("report-bug") + 1);
        assert_eq!(rows[at("triage-issue")].title, "Triage an issue");
        assert!(rows[at("triage-issue")].enabled.is_ok());
        assert!(
            commands(false)
                .iter()
                .any(|c| c.id.0 == "triage-issue" && c.enabled.is_err())
        );
        assert_eq!(
            intents(Action::TriageIssue, &plans_screen(), true),
            [Intent::Feedback {
                input: FeedbackInput::Investigate
            }]
        );
    }

    #[test]
    fn bug_feedback_and_feature_queries_rank_the_matching_command_first_or_second() {
        let commands = commands(true);
        for (query, key) in [
            ("bug", "cmd:report-bug"),
            ("feedback", "cmd:report-bug"),
            ("feedback", "cmd:request-feature"),
            ("feature", "cmd:request-feature"),
        ] {
            let groups = ot_commander::rank(&ot_commander::Input {
                query,
                commands: &commands,
                id_hits: &[],
                search_hits: &[],
                recents: &[],
            });
            let rows: Vec<&str> = groups
                .iter()
                .flat_map(|g| g.rows.iter())
                .map(|r| r.key.as_str())
                .take(2)
                .collect();
            assert!(rows.contains(&key), "{query}: {rows:?}");
        }
    }

    #[test]
    fn go_back_and_forward_are_listed_only_when_the_history_allows_and_use_it() {
        assert_eq!(history_rows(false, false), []);
        assert_eq!(
            history_rows(true, false),
            [("Go back".to_owned(), Some("⌘←".to_owned()))]
        );
        assert_eq!(
            history_rows(true, true),
            [
                ("Go back".to_owned(), Some("⌘←".to_owned())),
                ("Go forward".to_owned(), Some("⌘→".to_owned()))
            ]
        );
        assert_eq!(
            history_rows(false, true),
            [("Go forward".to_owned(), Some("⌘→".to_owned()))]
        );
        let screen = plans_screen();
        assert_eq!(intents(Action::Back, &screen, true), [Intent::HistoryBack]);
        assert_eq!(
            intents(Action::Forward, &screen, true),
            [Intent::HistoryForward]
        );
    }

    fn open(online: bool) -> CommanderScreen {
        let mut screen = CommanderScreen::new(DEBOUNCE, CommanderPrefs::default());
        screen.set_online(online);
        screen.update(Event::Opened, &commands(online));
        screen
    }

    fn type_query(screen: &mut CommanderScreen, query: &str) -> Vec<Effect> {
        screen.update(Event::QueryChanged(query.to_owned()), &commands(true))
    }

    fn debounce_token(effects: &[Effect]) -> Option<u64> {
        effects.iter().find_map(|e| match e {
            Effect::CommanderDebounce { token, .. } => Some(*token),
            _ => None,
        })
    }

    fn task_match(id: TaskId, title: &str) -> IdMatch {
        IdMatch::Task {
            id,
            plan_id: PlanId::new_v7(),
            plan_title: "The plan".to_owned(),
            title: title.to_owned(),
            status: WorkStatus::InProgress,
            matched: IdRange { start: 28, end: 36 },
        }
    }

    #[test]
    fn every_action_round_trips_through_its_id() {
        for action in Action::all() {
            assert_eq!(Action::parse(&action.id()), Some(action));
        }
        assert_eq!(Action::parse("nope"), None);
    }

    #[test]
    fn typing_debounces_then_looks_up_ids_and_search_with_one_generation() {
        let mut screen = open(true);
        let effects = type_query(&mut screen, "a1b2c3d4");
        let token = debounce_token(&effects);
        assert!(token.is_some());
        assert!(screen.view(&commands(true)).id_lookup_pending);
        let effects = screen.update(
            Event::DebounceElapsed {
                token: token.unwrap_or_default(),
            },
            &commands(true),
        );
        assert_eq!(
            effects,
            [
                Effect::ResolveIds {
                    query: "a1b2c3d4".to_owned(),
                    limit: ID_LIMIT,
                    generation: token.unwrap_or_default(),
                },
                Effect::CommanderSearch {
                    query: "a1b2c3d4".to_owned(),
                    generation: token.unwrap_or_default(),
                },
            ]
        );
    }

    #[test]
    fn a_short_non_id_query_looks_nothing_up() {
        let mut screen = open(true);
        assert_eq!(type_query(&mut screen, "g"), []);
        let view = screen.view(&commands(true));
        assert!(!view.id_lookup_pending && !view.search_pending);
        // "go" is two characters: search only, no id lookup.
        let effects = type_query(&mut screen, "go");
        let token = debounce_token(&effects).unwrap_or_default();
        assert_eq!(
            screen.update(Event::DebounceElapsed { token }, &commands(true)),
            [Effect::CommanderSearch {
                query: "go".to_owned(),
                generation: token,
            }]
        );
    }

    #[test]
    fn answers_to_an_older_query_are_dropped_even_out_of_order() {
        let mut screen = open(true);
        let old = debounce_token(&type_query(&mut screen, "a1b2c3d4")).unwrap_or_default();
        let new = debounce_token(&type_query(&mut screen, "a1b2c3d5")).unwrap_or_default();
        let (old_task, new_task) = (TaskId::new_v7(), TaskId::new_v7());
        // The newer answer arrives first, then the older one.
        screen.update(
            Event::IdsResolved {
                generation: new,
                matches: vec![task_match(new_task, "new")],
            },
            &commands(true),
        );
        screen.update(
            Event::IdsResolved {
                generation: old,
                matches: vec![task_match(old_task, "old")],
            },
            &commands(true),
        );
        let view = screen.view(&commands(true));
        let titles: Vec<&str> = view
            .groups
            .iter()
            .flat_map(|g| g.rows.iter())
            .filter(|r| r.kind == CommanderRowKind::Task)
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(titles, ["new"]);
        assert!(!view.id_lookup_pending);
    }

    #[test]
    fn a_failed_lookup_clears_the_pending_flags() {
        let mut screen = open(true);
        let token = debounce_token(&type_query(&mut screen, "a1b2c3d4")).unwrap_or_default();
        screen.update(Event::DebounceElapsed { token }, &commands(true));
        screen.update(Event::IdsFailed { generation: token }, &commands(true));
        screen.update(Event::SearchFailed { generation: token }, &commands(true));
        let view = screen.view(&commands(true));
        assert!(!view.id_lookup_pending && !view.search_pending);
    }

    #[test]
    fn selection_wraps_across_groups_and_survives_a_rerank() {
        let mut screen = open(true);
        let cmds = commands(true);
        let all: Vec<String> = screen
            .view(&cmds)
            .groups
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| r.id.clone()))
            .collect();
        assert_eq!(screen.view(&cmds).selected.as_ref(), all.first());
        screen.update(Event::MoveSelection(-1), &cmds);
        assert_eq!(screen.view(&cmds).selected.as_ref(), all.last());
        screen.update(Event::MoveSelection(2), &cmds);
        assert_eq!(screen.view(&cmds).selected.as_ref(), all.get(1));

        // "Go to Settings" stays selected while it still matches.
        screen.update(Event::QueryChanged("set".to_owned()), &cmds);
        screen.update(Event::MoveSelection(0), &cmds);
        let target = "cmd:go-settings".to_owned();
        let view = screen.view(&cmds);
        let position = view
            .groups
            .iter()
            .flat_map(|g| g.rows.iter())
            .position(|r| r.id == target);
        assert!(position.is_some());
        let mut moves = 0;
        while screen.view(&cmds).selected.as_ref() != Some(&target) && moves < 50 {
            screen.update(Event::MoveSelection(1), &cmds);
            moves += 1;
        }
        screen.update(Event::QueryChanged("setti".to_owned()), &cmds);
        assert_eq!(screen.view(&cmds).selected, Some(target));
        // Gone from the results: the first row is selected.
        screen.update(Event::QueryChanged("zzqx".to_owned()), &cmds);
        assert_eq!(screen.view(&cmds).selected.as_deref(), Some("fallback"));
    }

    fn note_hit(id: &str, title: &str) -> SearchHit {
        SearchHit {
            source: SearchSource::Note,
            id: id.to_owned(),
            plan_id: None,
            task_id: None,
            project_id: None,
            title: title.to_owned(),
            snippet: String::new(),
            matched: None,
            archived: false,
            score: 1.0,
            similarity: None,
            text_rank: None,
            vector_rank: None,
        }
    }

    fn answer(screen: &mut CommanderScreen, token: u64, hits: Vec<SearchHit>) {
        screen.update(
            Event::SearchAnswered {
                generation: token,
                results: SearchResults {
                    mode: SearchMode::Lexical,
                    reason: None,
                    model_loading: false,
                    hits,
                },
            },
            &commands(true),
        );
    }

    fn row_keys(screen: &CommanderScreen) -> Vec<String> {
        screen
            .view(&commands(true))
            .groups
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| r.id.clone()))
            .collect()
    }

    #[test]
    fn selection_walks_every_row_across_groups_and_survives_a_results_refresh() {
        let mut screen = open(true);
        let cmds = commands(true);
        let token = debounce_token(&type_query(&mut screen, "ref")).unwrap_or_default();
        screen.update(Event::DebounceElapsed { token }, &cmds);
        answer(
            &mut screen,
            token,
            vec![note_hit("n1", "Refactor notes"), note_hit("n2", "Refs")],
        );

        let view = screen.view(&cmds);
        assert!(view.groups.len() >= 2, "commands and search results");
        let keys = row_keys(&screen);
        let unique: std::collections::HashSet<_> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len(), "row ids are unique across groups");
        assert!(keys.contains(&"search:n1".to_owned()));

        // Down visits every row once, in order, and exactly one row is selected each time.
        assert_eq!(view.selected.as_ref(), keys.first());
        for expected in keys.iter().skip(1).chain(keys.first()) {
            screen.update(Event::MoveSelection(1), &cmds);
            let view = screen.view(&cmds);
            assert_eq!(view.selected.as_ref(), Some(expected));
        }
        // Up from the top wraps to the last row.
        screen.update(Event::MoveSelection(-1), &cmds);
        assert_eq!(screen.view(&cmds).selected.as_ref(), keys.last());

        // A refresh that keeps the selected search row keeps the selection on it.
        screen.update(Event::MoveSelection(0), &cmds);
        while screen.view(&cmds).selected.as_deref() != Some("search:n2") {
            screen.update(Event::MoveSelection(1), &cmds);
        }
        answer(
            &mut screen,
            token,
            vec![note_hit("n3", "Another"), note_hit("n2", "Refs")],
        );
        assert_eq!(screen.view(&cmds).selected.as_deref(), Some("search:n2"));

        // A refresh that drops it never leaves the selection dangling: it lands on a real row.
        answer(&mut screen, token, vec![note_hit("n3", "Another")]);
        let selected = screen.view(&cmds).selected;
        assert!(selected.is_some_and(|key| row_keys(&screen).contains(&key)));
        // And Down still moves from there.
        screen.update(Event::MoveSelection(1), &cmds);
        let selected = screen.view(&cmds).selected;
        assert!(selected.is_some_and(|key| row_keys(&screen).contains(&key)));
    }

    #[test]
    fn a_thread_found_by_its_branch_or_pull_request_says_which_as_its_detail_line() {
        let mut screen = open(true);
        let cmds = commands(true);
        let token = debounce_token(&type_query(&mut screen, "quasar")).unwrap_or_default();
        screen.update(Event::DebounceElapsed { token }, &cmds);
        let chat = |id: &str, matched: Option<&str>| SearchHit {
            source: SearchSource::Chat,
            snippet: "what the agent said".to_owned(),
            matched: matched.map(str::to_owned),
            ..note_hit(id, "Orbit planning")
        };
        answer(
            &mut screen,
            token,
            vec![chat("c1", Some("feat/quasar")), chat("c2", None)],
        );
        let view = screen.view(&cmds);
        let subtitle = |id: &str| {
            view.groups
                .iter()
                .flat_map(|g| g.rows.iter())
                .find(|r| r.id == format!("search:{id}"))
                .and_then(|r| r.subtitle.clone())
        };
        assert_eq!(subtitle("c1").as_deref(), Some("feat/quasar"));
        assert_eq!(subtitle("c2").as_deref(), Some("what the agent said"));
    }

    #[test]
    fn a_disabled_row_is_selectable_but_does_not_activate() {
        let cmds = catalogue(&Context {
            screen: &plans_screen(),
            can_go_back: false,
            can_go_forward: false,
            online: true,
            terminal: Ok(()),
            pair: Err("Pair from the Mac".to_owned()),
            wide: true,
            welcome: false,
            appearance_commands: true,
            snap_shot: None,
            sidebar_hidden: false,
            visibility: ActivityVisibility::default(),
            actions: Vec::new(),
            pull_requests: Vec::new(),
            projects: Vec::new(),
        });
        let mut screen = CommanderScreen::new(DEBOUNCE, CommanderPrefs::default());
        screen.set_online(true);
        screen.update(Event::Opened, &cmds);
        let view = screen.view(&cmds);
        let pair = view
            .groups
            .iter()
            .flat_map(|g| g.rows.iter())
            .find(|r| r.id == "cmd:pair-phone");
        assert_eq!(
            pair.map(|r| (r.enabled, r.disabled_reason.as_deref())),
            Some((false, Some("Pair from the Mac")))
        );
        assert_eq!(screen.activate("cmd:pair-phone", &cmds), None);
        assert!(screen.is_open());
        assert_eq!(
            screen.view(&cmds).selected.as_deref(),
            Some("cmd:pair-phone")
        );
    }

    #[test]
    fn offline_keeps_commands_and_skips_lookups() {
        let mut screen = open(false);
        let cmds = commands(false);
        assert_eq!(
            screen.update(Event::QueryChanged("a1b2c3d4".to_owned()), &cmds),
            []
        );
        assert_eq!(screen.update(Event::Refresh, &cmds), []);
        let view = screen.view(&cmds);
        assert!(view.stale && !view.id_lookup_pending && !view.search_pending);
        screen.update(Event::QueryChanged("refresh".to_owned()), &cmds);
        let view = screen.view(&cmds);
        let refresh = view
            .groups
            .iter()
            .flat_map(|g| g.rows.iter())
            .find(|r| r.id == "cmd:refresh");
        assert_eq!(
            refresh.and_then(|r| r.disabled_reason.as_deref()),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn a_lexical_answer_carries_the_note() {
        let mut screen = open(true);
        let token = debounce_token(&type_query(&mut screen, "spike")).unwrap_or_default();
        screen.update(
            Event::SearchAnswered {
                generation: token,
                results: SearchResults {
                    mode: SearchMode::Lexical,
                    reason: Some("the embedding model is loading".to_owned()),
                    model_loading: false,
                    hits: Vec::new(),
                },
            },
            &commands(true),
        );
        assert_eq!(
            screen.view(&commands(true)).search_mode_note.as_deref(),
            Some("Showing keyword matches only: the embedding model is loading")
        );
    }

    /// The sidebar row: its title follows the state, it carries ⌘B, and a narrow window has none.
    #[test]
    fn the_sidebar_row_names_what_it_will_do_and_needs_a_wide_window() {
        let row = |wide: bool, sidebar_hidden: bool| {
            catalogue(&Context {
                screen: &plans_screen(),
                can_go_back: false,
                can_go_forward: false,
                online: true,
                terminal: Ok(()),
                pair: Ok(()),
                wide,
                welcome: false,
                appearance_commands: true,
                snap_shot: None,
                sidebar_hidden,
                visibility: ActivityVisibility::default(),
                actions: Vec::new(),
                pull_requests: Vec::new(),
                projects: Vec::new(),
            })
            .into_iter()
            .find(|c| c.id.0 == "toggle-sidebar")
        };
        let shown = row(true, false).expect("listed");
        assert_eq!(shown.title, "Hide sidebar");
        assert_eq!(shown.shortcut.map(|s| s.0).as_deref(), Some("⌘B"));
        assert!(shown.enabled.is_ok());
        assert_eq!(row(true, true).expect("listed").title, "Show sidebar");
        assert!(row(false, false).expect("listed").enabled.is_err());
        assert_eq!(
            intents(Action::ToggleSidebar, &plans_screen(), true),
            [Intent::ToggleSidebar]
        );
    }
}
