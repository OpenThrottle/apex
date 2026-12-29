//! The Issues section of Settings (OT plan 01a2344c): which tracker a repository's issues come
//! from (its forge's, or Linear or Jira), the Linear API key and team, and the Jira site, login
//! and project, for all repositories or one.
//!
//! **Where it lives.** Like Source control it is a sub-model of the settings screen:
//! [`IssueSettings`] is owned by `SettingsScreen`, its events travel as `settings::Event::Issues`,
//! and its [`IssueSettingsView`] is the `issues` field of the `SettingsView`. It is read when the
//! page is opened (`IssueSettingsInput::Open`).
//!
//! **Scopes and saving.** The same scope picker and inheritance as Source control: each row says
//! where its value comes from and offers a reset when the shown scope stores one. A choice saves
//! at once, a text field when committed. Nothing is applied optimistically: after a write the
//! model reads `issues.status` again.
//!
//! **Secrets.** An API key or token travels from the input to the effect and is never kept in
//! the model or the view; only the masked hint `issues.status` reports (`lin_…cdef`) is shown.
//!
//! **Read-only.** A phone never changes the daemon's configuration: on iOS every write input is
//! ignored and every control is disabled with a reason, as in Source control.

use std::collections::BTreeMap;
use std::fmt;

use ot_client::domain::{
    IssueTrackerKind, JiraProject, LinearTeam, RepositoryId, SettingKey, SettingSource,
    SettingsScope,
};
use ot_client::{
    IssueCredentialStatus, IssueCredentialUpdate, IssuesStatus, Resolved, SettingsOverrides,
};
use serde_json::{Value, json};

use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::settings_scope::{
    Overriding, RESET_TO_DEFAULTS, SCOPE_LABEL, ScopeBar, ScopedPage, inherited_label, is_gone,
    is_known, own_label, reset_label,
};
use crate::source_control::{
    SourceControlRowInfo, SourceControlSourceKind, SourceControlTextView, source_kind,
};
use crate::worktree_settings::WorktreeScopeGroupView;

/// The demo repository the dev switch `OT_APP_ISSUES_TRACKER` binds to a tracker.
const DEMO_REPOSITORY_ID: &str = "00000000-0000-7000-8000-000000001389";

/// The intents that bind the demo source's repository to a demo Linear team (`ENG`, issues
/// `ENG-1`...) or Jira project (`OPS`), for screenshots: the dev switch `OT_APP_ISSUES_TRACKER=linear|jira`
/// of both apps. Any other name binds Linear's way; the caller sends them in order.
#[must_use]
pub fn demo_tracker_intents(tracker: &str) -> Vec<crate::app::Intent> {
    use crate::app::Intent;
    let settings = |input| Intent::IssueSettings { input };
    let mut intents = vec![
        settings(IssueSettingsInput::Open),
        settings(IssueSettingsInput::ScopeChanged {
            repository_id: Some(DEMO_REPOSITORY_ID.to_owned()),
        }),
        settings(IssueSettingsInput::TrackerChosen {
            tracker: tracker.to_owned(),
        }),
    ];
    if tracker == "jira" {
        intents.push(settings(IssueSettingsInput::JiraSiteCommitted {
            text: "demo.atlassian.net".to_owned(),
        }));
        intents.push(settings(IssueSettingsInput::CredentialSubmitted {
            tracker: tracker.to_owned(),
            credential: IssueCredentialInput {
                username: "demo@example.com".to_owned(),
                secret: "demo-jira-token-0123456789".to_owned(),
            },
        }));
        intents.push(settings(IssueSettingsInput::JiraProjectChosen {
            project: Some("OPS".to_owned()),
        }));
    } else {
        intents.push(settings(IssueSettingsInput::CredentialSubmitted {
            tracker: tracker.to_owned(),
            credential: IssueCredentialInput {
                username: String::new(),
                secret: "lin_api_demo0123456789abcdef".to_owned(),
            },
        }));
        intents.push(settings(IssueSettingsInput::LinearTeamChosen {
            team: Some("ENG".to_owned()),
        }));
    }
    intents
}

const READ_ONLY_REASON: &str = "Issue settings can only be changed from the Mac app";

/// The tracker picker's id for "Follow the forge".
pub const FOLLOW_FORGE: &str = "forge";

/// A tracker login as typed. `Debug` hides the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct IssueCredentialInput {
    /// Jira's email; ignored for Linear.
    pub username: String,
    /// The API key (Linear) or API token (Jira).
    pub secret: String,
}

impl fmt::Debug for IssueCredentialInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssueCredentialInput")
            .field("username", &self.username)
            .field("secret", &"<hidden>")
            .finish()
    }
}

/// What the user can do in the section. A UI sends these through `Intent::IssueSettings`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueSettingsInput {
    /// The page was shown: read the shown scope.
    Open,
    /// "Refresh": read the scope, the teams and the projects again.
    Refresh,
    /// "Reset to defaults" in the scope bar: every setting of this page the shown repository
    /// stores inherits again. Only for a project or repository.
    ResetScope,
    /// The scope picker: a repository id, or `None` for All repositories.
    ScopeChanged { repository_id: Option<String> },
    /// The tracker picker: an [`IssueTrackerChoiceView::id`] (`forge` follows the forge).
    TrackerChosen { tracker: String },
    /// "Save" on a login: `tracker` is `linear` or `jira`.
    CredentialSubmitted {
        tracker: String,
        credential: IssueCredentialInput,
    },
    /// "Remove" on a saved login.
    CredentialCleared { tracker: String },
    /// The Linear team picker: a team key, or `None` to clear it.
    LinearTeamChosen { team: Option<String> },
    /// The Jira site box was committed. Empty inherits again.
    JiraSiteCommitted { text: String },
    /// The Jira project picker: a project key, or `None` to clear it.
    JiraProjectChosen { project: Option<String> },
    /// "Reset" on one row: its `key` (a [`SourceControlRowInfo::key`]) inherits again.
    Reset { key: String },
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(IssueSettingsInput),
    Loaded {
        status: Box<IssuesStatus>,
    },
    LoadFailed {
        scope: SettingsScope,
        failure: ClientFailure,
    },
    Written {
        scope: SettingsScope,
    },
    WriteFailed {
        scope: SettingsScope,
        key: SettingKey,
        failure: ClientFailure,
    },
    CredentialChanged {
        scope: SettingsScope,
        status: IssueCredentialStatus,
    },
    CredentialFailed {
        scope: SettingsScope,
        kind: IssueTrackerKind,
        failure: ClientFailure,
    },
    TeamsLoaded {
        scope: SettingsScope,
        result: Result<Vec<LinearTeam>, ClientFailure>,
    },
    ProjectsLoaded {
        scope: SettingsScope,
        result: Result<Vec<JiraProject>, ClientFailure>,
    },
}

/// One choice of the tracker picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueTrackerChoiceView {
    /// What `TrackerChosen` takes: `forge`, or a tracker id (`github`, `linear`, `jira`).
    pub id: String,
    pub label: String,
    /// One line under the label.
    pub detail: String,
    pub selected: bool,
}

/// The tracker picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueTrackerPickerView {
    pub info: SourceControlRowInfo,
    pub options: Vec<IssueTrackerChoiceView>,
    /// The selected option's id.
    pub selected: String,
}

/// A saved login: the fields to replace it and the masked hint of the one saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueCredentialView {
    /// `linear` or `jira`: what `CredentialSubmitted` and `CredentialCleared` take.
    pub tracker: String,
    /// "API key", "Login".
    pub title: String,
    /// Where to make one, in a sentence.
    pub help: String,
    /// "Email" for Jira; none for Linear, which takes no username.
    pub username_label: Option<String>,
    /// "API key", "API token".
    pub secret_label: String,
    pub secret_placeholder: String,
    pub save_label: String,
    pub clear_label: String,
    /// A login is saved for the shown scope itself.
    pub is_set: bool,
    /// The email the saved token belongs to.
    pub username: Option<String>,
    /// The masked secret (`lin_…cdef`), never the secret.
    pub hint: Option<String>,
    /// "Saved for this repository", "Saved for all repositories" or "Not saved".
    pub status_label: String,
    pub status_tone: Tone,
    pub can_edit: bool,
    pub can_clear: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// One team or project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuePickerOptionView {
    /// The key (`ENG`): what the picker's input takes and the setting stores.
    pub id: String,
    /// "Engineering (ENG)".
    pub label: String,
}

/// The Linear team or Jira project picker, filled from the tracker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuePickerView {
    pub info: SourceControlRowInfo,
    pub options: Vec<IssuePickerOptionView>,
    /// The stored key; it is listed among `options` even before the list arrives.
    pub selected: Option<String>,
    /// "Choose a team".
    pub none_label: String,
    pub loading: bool,
    /// Why the list cannot be read ("Linear is not connected: …").
    pub reason: Option<String>,
}

/// Linear, shown while the tracker is Linear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinearSettingsView {
    /// "Linear".
    pub heading: String,
    pub api_key: IssueCredentialView,
    pub team: IssuePickerView,
}

/// Jira, shown while the tracker is Jira.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JiraSettingsView {
    /// "Jira".
    pub heading: String,
    pub site: SourceControlTextView,
    /// `None` until a site is set: a login belongs to a site.
    pub login: Option<IssueCredentialView>,
    /// Why there is no login form yet.
    pub login_note: Option<String>,
    pub project: IssuePickerView,
}

/// The section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueSettingsView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    /// The project on show; at most one of the two ids is set.
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    /// After the picker: whose values show and who has their own, "The defaults · 1
    /// project and 2 repositories have their own".
    pub scope_status: String,
    /// "Reset to defaults".
    pub scope_reset_label: String,
    /// The shown project or repository has settings of its own, so "Reset to defaults" (`ResetScope`) works.
    pub scope_can_reset: bool,
    /// What a reset falls back to, "Resetting goes back to project Apex"; empty at All
    /// repositories, which has no reset here.
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    pub loaded: bool,
    pub stale: bool,
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    pub read_only: bool,
    pub empty_message: Option<String>,
    pub busy: bool,
    pub refresh_label: String,
    pub can_refresh: bool,
    pub error: Option<String>,
    /// "Tracker".
    pub tracker_heading: String,
    pub tracker: IssueTrackerPickerView,
    /// For a repository: "Issues come from GitHub"; none at All repositories or when unknown.
    pub resolved_label: Option<String>,
    /// For a repository: why its issues cannot be read, when they cannot.
    pub status_reason: Option<String>,
    /// Success when the repository's issues can be read, warning with a reason.
    pub status_tone: Tone,
    pub linear: Option<LinearSettingsView>,
    pub jira: Option<JiraSettingsView>,
}

/// The Issues section's model.
#[derive(Debug)]
pub struct IssueSettings {
    scope: SettingsScope,
    online: bool,
    read_only: Option<String>,
    catalog: Catalog,
    status: Option<IssuesStatus>,
    loading: bool,
    in_flight: u32,
    field_errors: BTreeMap<String, String>,
    rejected: BTreeMap<String, String>,
    attempted: BTreeMap<String, String>,
    credential_errors: BTreeMap<IssueTrackerKind, String>,
    credential_busy: Vec<IssueTrackerKind>,
    /// The teams the scope's key can see, or why not; `None` until asked.
    teams: Option<Result<Vec<LinearTeam>, String>>,
    teams_loading: bool,
    projects: Option<Result<Vec<JiraProject>, String>>,
    projects_loading: bool,
    error: Option<String>,
    /// Who has settings of their own on this page; none until the list arrives.
    overriding: Option<Overriding>,
}

impl Default for IssueSettings {
    fn default() -> Self {
        Self::new()
    }
}

fn tracker_detail(kind: IssueTrackerKind) -> &'static str {
    match kind {
        IssueTrackerKind::Linear => "Issues from a Linear team, with an API key.",
        IssueTrackerKind::Jira => "Issues from a Jira Cloud project, with an API token.",
        _ => "Issues on this forge, through its CLI.",
    }
}

fn tracker_kind(text: &str) -> Option<IssueTrackerKind> {
    text.parse::<IssueTrackerKind>()
        .ok()
        .filter(|k| matches!(k, IssueTrackerKind::Linear | IssueTrackerKind::Jira))
}

impl IssueSettings {
    #[must_use]
    pub fn new() -> Self {
        Self {
            scope: SettingsScope::Global,
            online: false,
            read_only: None,
            catalog: Catalog::default(),
            status: None,
            loading: false,
            in_flight: 0,
            field_errors: BTreeMap::new(),
            rejected: BTreeMap::new(),
            attempted: BTreeMap::new(),
            credential_errors: BTreeMap::new(),
            credential_busy: Vec::new(),
            teams: None,
            teams_loading: false,
            projects: None,
            projects_loading: false,
            error: None,
            overriding: None,
        }
    }

    /// Which projects and repositories have settings of their own arrived (`settings.overrides`).
    pub(crate) fn set_overrides(&mut self, overrides: &SettingsOverrides) {
        self.overriding = Some(ScopedPage::Issues.overriding(overrides));
    }

    /// The keys of this page the shown scope itself stores.
    fn own_keys(&self) -> Vec<SettingKey> {
        SettingKey::ALL
            .into_iter()
            .filter(|&key| ScopedPage::Issues.has_key(key) && self.is_own(key))
            .collect()
    }

    /// The shown scope stores at least one setting of this page.
    fn stores_any(&self) -> bool {
        !self.own_keys().is_empty()
    }

    pub(crate) fn set_read_only(&mut self, reason: Option<String>) {
        self.read_only = reason.map(|_| READ_ONLY_REASON.to_owned());
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.in_flight = 0;
            self.credential_busy.clear();
            self.teams_loading = false;
            self.projects_loading = false;
        }
    }

    /// The projects and repositories changed. A shown project or repository that no longer
    /// exists gives way to All repositories.
    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) -> Vec<Effect> {
        self.catalog = catalog.clone();
        if is_gone(catalog, self.scope) {
            return self.switch_scope(SettingsScope::Global);
        }
        Vec::new()
    }

    /// The scope on show.
    pub(crate) const fn scope(&self) -> SettingsScope {
        self.scope
    }

    /// The scope picker's choice: a project or repository the catalog has, or all of them.
    pub(crate) fn choose_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        if !self.online || scope == self.scope || !is_known(&self.catalog, scope) {
            return Vec::new();
        }
        self.switch_scope(scope)
    }

    /// Show the scope chosen on another page; the open that follows reads it.
    pub(crate) fn show_scope(&mut self, scope: SettingsScope) {
        if self.scope != scope {
            self.scope = scope;
            self.forget_scope();
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Loaded { status } => {
                if status.scope != self.scope {
                    return Vec::new();
                }
                self.loading = false;
                self.error = None;
                self.status = Some(*status);
                self.load_lists(false)
            }
            Event::LoadFailed { scope, failure } => {
                if scope != self.scope {
                    return Vec::new();
                }
                self.loading = false;
                if failure.kind == FailureKind::NotFound && scope != SettingsScope::Global {
                    return self.switch_scope(SettingsScope::Global);
                }
                self.error = failure.display();
                Vec::new()
            }
            Event::Written { scope } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                self.attempted.clear();
                if scope != self.scope {
                    return Vec::new();
                }
                self.error = None;
                self.load()
            }
            Event::WriteFailed {
                scope,
                key,
                failure,
            } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                if scope != self.scope {
                    return Vec::new();
                }
                let attempted = self.attempted.remove(key.as_str());
                match failure.kind {
                    FailureKind::Invalid => {
                        if let Some(text) = attempted {
                            self.rejected.insert(key.as_str().to_owned(), text);
                        }
                        self.field_errors
                            .insert(key.as_str().to_owned(), failure.message);
                        Vec::new()
                    }
                    _ if failure.is_unreachable() => Vec::new(),
                    _ => {
                        self.error = failure.display();
                        self.load()
                    }
                }
            }
            Event::CredentialChanged { scope, status } => {
                self.credential_busy.retain(|k| *k != status.kind);
                if scope != self.scope {
                    return Vec::new();
                }
                self.credential_errors.remove(&status.kind);
                // A new login may see other teams or projects.
                match status.kind {
                    IssueTrackerKind::Jira => self.projects = None,
                    _ => self.teams = None,
                }
                self.load()
            }
            Event::CredentialFailed {
                scope,
                kind,
                failure,
            } => {
                self.credential_busy.retain(|k| *k != kind);
                if scope == self.scope
                    && let Some(message) = failure.display()
                {
                    self.credential_errors.insert(kind, message);
                }
                Vec::new()
            }
            Event::TeamsLoaded { scope, result } => {
                if scope == self.scope {
                    self.teams_loading = false;
                    self.teams = Some(result.map_err(|f| f.message));
                }
                Vec::new()
            }
            Event::ProjectsLoaded { scope, result } => {
                if scope == self.scope {
                    self.projects_loading = false;
                    self.projects = Some(result.map_err(|f| f.message));
                }
                Vec::new()
            }
        }
    }

    // ----- state -----

    fn current(&self) -> Option<&IssuesStatus> {
        self.status.as_ref().filter(|s| s.scope == self.scope)
    }

    /// The tracker the scope is set to: Linear or Jira show their sections.
    fn chosen(&self) -> Option<IssueTrackerKind> {
        self.current().and_then(|s| s.tracker.value)
    }

    /// The tracker a repository's issues come from, as a label, when the section has read that
    /// repository's setting; `None` otherwise.
    pub(crate) fn tracker_label(&self, repository: RepositoryId) -> Option<String> {
        if self.scope != SettingsScope::Repository(repository) {
            return None;
        }
        let status = self.current()?;
        Some(status.tracker.value.map_or_else(
            || "Follows the forge".to_owned(),
            |k| k.display_name().to_owned(),
        ))
    }

    fn can_edit(&self) -> bool {
        self.online && self.read_only.is_none() && self.current().is_some()
    }

    const fn repository_id(&self) -> Option<RepositoryId> {
        match self.scope {
            SettingsScope::Global | SettingsScope::Project(_) => None,
            SettingsScope::Repository(id) => Some(id),
        }
    }

    /// A project is on show: it has no logins of its own.
    const fn is_project(&self) -> bool {
        matches!(self.scope, SettingsScope::Project(_))
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadIssueSettings { scope: self.scope }]
    }

    /// Ask for the teams or projects of the chosen tracker, when not already known.
    fn load_lists(&mut self, again: bool) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let mut effects = Vec::new();
        match self.chosen() {
            Some(IssueTrackerKind::Linear)
                if (again || self.teams.is_none()) && !self.teams_loading =>
            {
                self.teams_loading = true;
                effects.push(Effect::LoadLinearTeams { scope: self.scope });
            }
            Some(IssueTrackerKind::Jira)
                if (again || self.projects.is_none()) && !self.projects_loading =>
            {
                self.projects_loading = true;
                effects.push(Effect::LoadJiraProjects { scope: self.scope });
            }
            _ => {}
        }
        effects
    }

    fn forget_scope(&mut self) {
        self.field_errors.clear();
        self.rejected.clear();
        self.attempted.clear();
        self.credential_errors.clear();
        self.teams = None;
        self.projects = None;
        self.teams_loading = false;
        self.projects_loading = false;
        self.error = None;
        self.loading = false;
    }

    fn switch_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        self.show_scope(scope);
        self.load()
    }

    fn source_of(&self, key: SettingKey) -> Option<SettingSource> {
        let status = self.current()?;
        Some(match key {
            SettingKey::IssuesTracker => status.tracker.source,
            SettingKey::IssuesLinearTeam => status.linear_team.source,
            SettingKey::IssuesJiraSite => status.jira_site.source,
            SettingKey::IssuesJiraProject => status.jira_project.source,
            _ => return None,
        })
    }

    fn is_own(&self, key: SettingKey) -> bool {
        self.source_of(key)
            .is_some_and(|source| source_kind(source, self.scope) == SourceControlSourceKind::Own)
    }

    fn write(&mut self, key: SettingKey, value: Option<Value>) -> Vec<Effect> {
        self.in_flight += 1;
        self.error = None;
        self.field_errors.remove(key.as_str());
        self.rejected.remove(key.as_str());
        vec![Effect::WriteIssueSetting {
            scope: self.scope,
            key,
            value,
        }]
    }

    /// Store `value` for `key`, or clear it (`None`) when the scope stores one. A value equal to
    /// the effective one writes nothing.
    fn choose(
        &mut self,
        key: SettingKey,
        value: Option<String>,
        effective: Option<&str>,
    ) -> Vec<Effect> {
        match value {
            None => {
                if self.is_own(key) {
                    self.write(key, None)
                } else {
                    Vec::new()
                }
            }
            Some(text) => {
                if Some(text.as_str()) == effective {
                    return Vec::new();
                }
                self.write(key, Some(json!(text)))
            }
        }
    }

    // ----- input -----

    fn input(&mut self, input: IssueSettingsInput) -> Vec<Effect> {
        match input {
            IssueSettingsInput::Open => return self.load(),
            IssueSettingsInput::Refresh => {
                self.teams = None;
                self.projects = None;
                return self.load();
            }
            IssueSettingsInput::ScopeChanged { repository_id } => {
                return self.scope_changed(repository_id.as_deref());
            }
            _ => {}
        }
        if !self.can_edit() {
            return Vec::new();
        }
        match input {
            IssueSettingsInput::TrackerChosen { tracker } => self.tracker_chosen(&tracker),
            IssueSettingsInput::CredentialSubmitted {
                tracker,
                credential,
            } => self.credential_submitted(&tracker, credential),
            IssueSettingsInput::CredentialCleared { tracker } => self.credential_cleared(&tracker),
            IssueSettingsInput::LinearTeamChosen { team } => {
                let effective = self.current().and_then(|s| s.linear_team.value.clone());
                let team = team.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
                self.choose(SettingKey::IssuesLinearTeam, team, effective.as_deref())
            }
            IssueSettingsInput::JiraProjectChosen { project } => {
                let effective = self.current().and_then(|s| s.jira_project.value.clone());
                let project = project
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty());
                self.choose(SettingKey::IssuesJiraProject, project, effective.as_deref())
            }
            IssueSettingsInput::JiraSiteCommitted { text } => self.site_committed(&text),
            IssueSettingsInput::Reset { key } => match SettingKey::parse(&key) {
                Ok(key) if self.source_of(key).is_some() && self.is_own(key) => {
                    self.write(key, None)
                }
                _ => Vec::new(),
            },
            IssueSettingsInput::ResetScope => {
                if self.scope == SettingsScope::Global {
                    return Vec::new();
                }
                self.own_keys()
                    .into_iter()
                    .flat_map(|key| self.write(key, None))
                    .collect()
            }
            IssueSettingsInput::Open
            | IssueSettingsInput::Refresh
            | IssueSettingsInput::ScopeChanged { .. } => Vec::new(),
        }
    }

    fn scope_changed(&mut self, repository_id: Option<&str>) -> Vec<Effect> {
        match repository_id.map(str::parse) {
            None => self.choose_scope(SettingsScope::Global),
            Some(Ok(id)) => self.choose_scope(SettingsScope::Repository(id)),
            Some(Err(_)) => Vec::new(),
        }
    }

    fn tracker_chosen(&mut self, tracker: &str) -> Vec<Effect> {
        let key = SettingKey::IssuesTracker;
        if tracker == FOLLOW_FORGE {
            let current = self.current().and_then(|s| s.tracker.value);
            if current.is_none() {
                return Vec::new();
            }
            return if self.is_own(key) {
                self.write(key, None)
            } else {
                // Inherited from All repositories: store "follow the forge" here explicitly.
                self.write(key, Some(Value::Null))
            };
        }
        let Ok(kind) = tracker.parse::<IssueTrackerKind>() else {
            return Vec::new();
        };
        if self.chosen() == Some(kind) {
            return Vec::new();
        }
        self.write(key, Some(json!(kind.as_str())))
    }

    fn site_committed(&mut self, text: &str) -> Vec<Effect> {
        let key = SettingKey::IssuesJiraSite;
        let text = text.trim();
        self.field_errors.remove(key.as_str());
        self.rejected.remove(key.as_str());
        if text.is_empty() {
            return if self.is_own(key) {
                self.projects = None;
                self.write(key, None)
            } else {
                Vec::new()
            };
        }
        let effective = self.current().and_then(|s| s.jira_site.value.clone());
        if Some(text) == effective.as_deref() {
            return Vec::new();
        }
        self.projects = None;
        let effects = self.write(key, Some(json!(text)));
        self.attempted
            .insert(key.as_str().to_owned(), text.to_owned());
        effects
    }

    fn credential_submitted(
        &mut self,
        tracker: &str,
        credential: IssueCredentialInput,
    ) -> Vec<Effect> {
        let Some(kind) = tracker_kind(tracker) else {
            return Vec::new();
        };
        if self.credential_busy.contains(&kind) || self.is_project() {
            return Vec::new();
        }
        let IssueCredentialInput { username, secret } = credential;
        let (username, secret) = (username.trim().to_owned(), secret.trim().to_owned());
        let site = match kind {
            IssueTrackerKind::Jira => {
                let Some(site) = self.current().and_then(|s| s.jira_site.value.clone()) else {
                    self.credential_errors
                        .insert(kind, "Set the Jira site first".to_owned());
                    return Vec::new();
                };
                if username.is_empty() || secret.is_empty() {
                    self.credential_errors
                        .insert(kind, "Enter both your email and an API token".to_owned());
                    return Vec::new();
                }
                Some(site)
            }
            _ => {
                if secret.is_empty() {
                    self.credential_errors
                        .insert(kind, "Paste an API key first".to_owned());
                    return Vec::new();
                }
                None
            }
        };
        self.credential_errors.remove(&kind);
        self.credential_busy.push(kind);
        vec![Effect::SaveIssueCredential {
            scope: self.scope,
            update: IssueCredentialUpdate {
                kind,
                site,
                repository_id: self.repository_id(),
                username: (kind == IssueTrackerKind::Jira).then_some(username),
                secret,
            },
        }]
    }

    fn credential_cleared(&mut self, tracker: &str) -> Vec<Effect> {
        let Some(kind) = tracker_kind(tracker) else {
            return Vec::new();
        };
        if self.credential_busy.contains(&kind) || self.is_project() {
            return Vec::new();
        }
        let status = self.current();
        let saved = match kind {
            IssueTrackerKind::Jira => status
                .and_then(|s| s.jira_credential.as_ref())
                .is_some_and(|c| c.is_set),
            _ => status.is_some_and(|s| s.linear_credential.is_set),
        };
        if !saved {
            return Vec::new();
        }
        let site = match kind {
            IssueTrackerKind::Jira => status
                .and_then(|s| s.jira_credential.as_ref())
                .and_then(|c| c.site.clone()),
            _ => None,
        };
        self.credential_errors.remove(&kind);
        self.credential_busy.push(kind);
        vec![Effect::ClearIssueCredential {
            scope: self.scope,
            kind,
            site,
            repository_id: self.repository_id(),
        }]
    }

    // ----- view -----

    fn info(
        &self,
        key: SettingKey,
        label: &str,
        description: &str,
        source: SettingSource,
        can_change: bool,
    ) -> SourceControlRowInfo {
        let kind = source_kind(source, self.scope);
        SourceControlRowInfo {
            key: key.as_str().to_owned(),
            label: label.to_owned(),
            description: description.to_owned(),
            source: kind,
            source_label: if kind == SourceControlSourceKind::Own {
                own_label(self.scope).to_owned()
            } else {
                inherited_label(&self.catalog, self.scope, source)
            },
            can_reset: can_change && kind == SourceControlSourceKind::Own,
            reset_label: reset_label(self.scope).to_owned(),
            enabled: can_change,
            error: self.field_errors.get(key.as_str()).cloned(),
        }
    }

    fn credential_view(
        &self,
        kind: IssueTrackerKind,
        status: Option<&IssueCredentialStatus>,
        can_change: bool,
    ) -> IssueCredentialView {
        let busy = self.credential_busy.contains(&kind);
        let is_set = status.is_some_and(|s| s.is_set);
        let repository = matches!(self.scope, SettingsScope::Repository(_));
        let (title, help, username_label, secret_label, placeholder) = match kind {
            IssueTrackerKind::Jira => (
                "Login",
                "Create an API token for your Atlassian account, then paste it here with the \
                 email it belongs to.",
                Some("Email".to_owned()),
                "API token",
                "Paste an API token",
            ),
            _ => (
                "API key",
                "Create a personal API key in Linear under Settings, Security and access, then \
                 paste it here.",
                None,
                "API key",
                "lin_api_…",
            ),
        };
        let help = if repository {
            format!(
                "{help} Saved for this repository only; without one, the {} saved for all \
                 repositories is used.",
                if kind == IssueTrackerKind::Jira {
                    "login"
                } else {
                    "key"
                }
            )
        } else if self.is_project() {
            format!(
                "The {} saved for all repositories. One is saved there or for a single \
                 repository, not for a project.",
                if kind == IssueTrackerKind::Jira {
                    "login"
                } else {
                    "key"
                }
            )
        } else {
            help.to_owned()
        };
        let editable = can_change && !busy && !self.is_project();
        IssueCredentialView {
            tracker: kind.as_str().to_owned(),
            title: title.to_owned(),
            help,
            username_label,
            secret_label: secret_label.to_owned(),
            secret_placeholder: placeholder.to_owned(),
            save_label: if is_set { "Replace" } else { "Save" }.to_owned(),
            clear_label: "Remove".to_owned(),
            is_set,
            username: status.and_then(|s| s.username.clone()),
            hint: status.filter(|s| s.is_set).and_then(|s| s.hint.clone()),
            status_label: match (is_set, repository) {
                (true, true) => "Saved for this repository",
                (true, false) => "Saved for all repositories",
                (false, _) => "Not saved",
            }
            .to_owned(),
            status_tone: if is_set { Tone::Success } else { Tone::Neutral },
            can_edit: editable,
            can_clear: editable && is_set,
            busy,
            error: self.credential_errors.get(&kind).cloned(),
        }
    }

    fn picker<T>(
        &self,
        info: SourceControlRowInfo,
        list: Option<&Result<Vec<T>, String>>,
        loading: bool,
        selected: Option<&str>,
        none_label: &str,
        option: impl Fn(&T) -> IssuePickerOptionView,
    ) -> IssuePickerView {
        let mut options: Vec<IssuePickerOptionView> = match list {
            Some(Ok(items)) => items.iter().map(option).collect(),
            _ => Vec::new(),
        };
        if let Some(selected) = selected
            && !options.iter().any(|o| o.id.eq_ignore_ascii_case(selected))
        {
            options.insert(
                0,
                IssuePickerOptionView {
                    id: selected.to_owned(),
                    label: selected.to_owned(),
                },
            );
        }
        IssuePickerView {
            info,
            options,
            selected: selected.map(str::to_owned),
            none_label: none_label.to_owned(),
            loading,
            reason: match list {
                Some(Err(why)) => Some(why.clone()),
                _ => None,
            },
        }
    }

    #[must_use]
    pub fn view(&self) -> IssueSettingsView {
        let status = self.current();
        let loaded = status.is_some();
        let can_change = self.can_edit();
        let bar = ScopeBar::new(
            &self.catalog,
            self.scope,
            self.stores_any(),
            self.overriding.as_ref(),
        );
        let repository = matches!(self.scope, SettingsScope::Repository(_));
        let none = Resolved {
            value: None,
            source: SettingSource::Default,
        };
        let none_text: Resolved<Option<String>> = Resolved {
            value: None,
            source: SettingSource::Default,
        };
        let tracker = status.map_or(&none, |s| &s.tracker);
        let selected = tracker
            .value
            .map_or_else(|| FOLLOW_FORGE.to_owned(), |k| k.as_str().to_owned());
        let mut options = vec![IssueTrackerChoiceView {
            id: FOLLOW_FORGE.to_owned(),
            label: "Follow the forge".to_owned(),
            detail: "Use the issue tracker built into the repository's forge.".to_owned(),
            selected: selected == FOLLOW_FORGE,
        }];
        options.extend(
            IssueTrackerKind::ALL
                .into_iter()
                .map(|kind| IssueTrackerChoiceView {
                    id: kind.as_str().to_owned(),
                    label: kind.display_name().to_owned(),
                    detail: tracker_detail(kind).to_owned(),
                    selected: selected == kind.as_str(),
                }),
        );
        let tracker_view = IssueTrackerPickerView {
            info: self.info(
                SettingKey::IssuesTracker,
                "Issue tracker",
                "Where issues are read from and filed.",
                tracker.source,
                can_change,
            ),
            options,
            selected,
        };
        let chosen = tracker.value;
        let linear = (chosen == Some(IssueTrackerKind::Linear)).then(|| {
            let team = status.map_or(&none_text, |s| &s.linear_team);
            LinearSettingsView {
                heading: "Linear".to_owned(),
                api_key: self.credential_view(
                    IssueTrackerKind::Linear,
                    status.map(|s| &s.linear_credential),
                    can_change,
                ),
                team: self.picker(
                    self.info(
                        SettingKey::IssuesLinearTeam,
                        "Team",
                        "Issues are listed from this team and filed in it.",
                        team.source,
                        can_change,
                    ),
                    self.teams.as_ref(),
                    self.teams_loading,
                    team.value.as_deref(),
                    "Choose a team",
                    |t: &LinearTeam| IssuePickerOptionView {
                        id: t.key.clone(),
                        label: format!("{} ({})", t.name, t.key),
                    },
                ),
            }
        });
        let jira = (chosen == Some(IssueTrackerKind::Jira)).then(|| {
            let site = status.map_or(&none_text, |s| &s.jira_site);
            let project = status.map_or(&none_text, |s| &s.jira_project);
            let key = SettingKey::IssuesJiraSite;
            JiraSettingsView {
                heading: "Jira".to_owned(),
                site: SourceControlTextView {
                    info: self.info(
                        key,
                        "Site",
                        "Your Jira Cloud site.",
                        site.source,
                        can_change,
                    ),
                    value: site.value.clone().unwrap_or_default(),
                    placeholder: "acme.atlassian.net".to_owned(),
                    rejected_value: self.rejected.get(key.as_str()).cloned(),
                },
                login: status
                    .and_then(|s| s.jira_credential.as_ref())
                    .map(|c| self.credential_view(IssueTrackerKind::Jira, Some(c), can_change)),
                login_note: status
                    .is_some_and(|s| s.jira_credential.is_none())
                    .then(|| "Set the site to add a login for it.".to_owned()),
                project: self.picker(
                    self.info(
                        SettingKey::IssuesJiraProject,
                        "Project",
                        "Issues are listed from this project and filed in it.",
                        project.source,
                        can_change,
                    ),
                    self.projects.as_ref(),
                    self.projects_loading,
                    project.value.as_deref(),
                    "Choose a project",
                    |p: &JiraProject| IssuePickerOptionView {
                        id: p.key.clone(),
                        label: format!("{} ({})", p.name, p.key),
                    },
                ),
            }
        });
        let status_reason = status.and_then(|s| s.reason.clone());
        IssueSettingsView {
            scope_label: SCOPE_LABEL.to_owned(),
            scope_status: bar.status,
            scope_reset_label: RESET_TO_DEFAULTS.to_owned(),
            scope_reset_note: bar.reset_note,
            scope_can_reset: self.scope != SettingsScope::Global && can_change && self.stores_any(),
            scope_groups: bar.groups,
            scope_selected_label: bar.selected_label,
            scope_project_id: bar.project_id,
            scope_repository_id: bar.repository_id,
            scope_enabled: self.online,
            loaded,
            stale: !self.online,
            can_change,
            disabled_reason: if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else if let Some(reason) = &self.read_only {
                Some(reason.clone())
            } else if !loaded {
                Some("Waiting for the daemon".to_owned())
            } else {
                None
            },
            read_only: self.read_only.is_some(),
            empty_message: (!loaded && !self.online).then(|| {
                "Issue settings have not been loaded yet. Connect to the daemon to see them."
                    .to_owned()
            }),
            busy: self.in_flight > 0,
            refresh_label: "Refresh".to_owned(),
            can_refresh: self.online && !self.loading,
            error: self.error.clone(),
            tracker_heading: "Tracker".to_owned(),
            tracker: tracker_view,
            resolved_label: if repository {
                status
                    .and_then(|s| s.resolved_kind)
                    .map(|k| format!("Issues come from {}", k.display_name()))
            } else {
                None
            },
            status_tone: if status_reason.is_some() {
                Tone::Warning
            } else if repository && status.and_then(|s| s.resolved_kind).is_some() {
                Tone::Success
            } else {
                Tone::Neutral
            },
            status_reason,
            linear,
            jira,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use ot_client::domain::{Repository, UnixMillis};

    use super::*;
    use crate::memory::MemoryDaemon;

    const KEY: &str = "lin_api_0123456789abcdef";

    struct Rig {
        daemon: MemoryDaemon,
        model: IssueSettings,
        asked: Vec<Effect>,
        apex: RepositoryId,
    }

    impl Rig {
        fn new() -> Self {
            let daemon = MemoryDaemon::empty();
            let apex = daemon.add_repository("apex", Some("git@github.com:OpenThrottle/apex.git"));
            let repository = |id, name: &str| Repository {
                id,
                name: name.to_owned(),
                remote_url: None,
                default_branch: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                archived_at: None,
            };
            let mut catalog = Catalog::default();
            catalog.update(crate::catalog::Event::Loaded {
                projects: Vec::new(),
                repositories: vec![repository(apex, "apex")],
            });
            let mut model = IssueSettings::new();
            model.set_online(true);
            model.set_catalog(&catalog);
            let mut rig = Self {
                daemon,
                model,
                asked: Vec::new(),
                apex,
            };
            rig.input(IssueSettingsInput::Open);
            rig
        }

        fn input(&mut self, input: IssueSettingsInput) {
            let effects = self.model.update(Event::Input(input));
            self.run(effects);
        }

        fn run(&mut self, effects: Vec<Effect>) {
            let repository = |scope| match scope {
                SettingsScope::Global | SettingsScope::Project(_) => None,
                SettingsScope::Repository(id) => Some(id),
            };
            let mut queue = VecDeque::from(effects);
            while let Some(effect) = queue.pop_front() {
                self.asked.push(effect.clone());
                let d = &self.daemon;
                let event = match effect {
                    Effect::LoadIssueSettings { scope } => match d.issues_status_now(scope) {
                        Ok(status) => Event::Loaded {
                            status: Box::new(status),
                        },
                        Err(failure) => Event::LoadFailed { scope, failure },
                    },
                    Effect::WriteIssueSetting { scope, key, value } => {
                        let result = match value {
                            Some(value) => d.set_setting_now(scope, key, &value),
                            None => d.clear_setting_now(scope, key),
                        };
                        match result {
                            Ok(_) => Event::Written { scope },
                            Err(failure) => Event::WriteFailed {
                                scope,
                                key,
                                failure,
                            },
                        }
                    }
                    Effect::SaveIssueCredential { scope, update } => {
                        let kind = update.kind;
                        match d.issues_set_credential_now(update) {
                            Ok(status) => Event::CredentialChanged { scope, status },
                            Err(failure) => Event::CredentialFailed {
                                scope,
                                kind,
                                failure,
                            },
                        }
                    }
                    Effect::ClearIssueCredential {
                        scope,
                        kind,
                        site,
                        repository_id,
                    } => {
                        match d.issues_clear_credential_now(kind, site.as_deref(), repository_id) {
                            Ok(status) => Event::CredentialChanged { scope, status },
                            Err(failure) => Event::CredentialFailed {
                                scope,
                                kind,
                                failure,
                            },
                        }
                    }
                    Effect::LoadLinearTeams { scope } => Event::TeamsLoaded {
                        scope,
                        result: d.issues_linear_teams_now(repository(scope)),
                    },
                    Effect::LoadJiraProjects { scope } => Event::ProjectsLoaded {
                        scope,
                        result: d.issues_jira_projects_now(scope),
                    },
                    other => panic!("unexpected effect {other:?}"),
                };
                queue.extend(self.model.update(event));
            }
        }

        fn show_apex(&mut self) {
            self.input(IssueSettingsInput::ScopeChanged {
                repository_id: Some(self.apex.to_string()),
            });
        }

        fn choose(&mut self, tracker: &str) {
            self.input(IssueSettingsInput::TrackerChosen {
                tracker: tracker.to_owned(),
            });
        }

        fn writes(&self) -> Vec<(SettingKey, Option<Value>)> {
            self.asked
                .iter()
                .filter_map(|e| match e {
                    Effect::WriteIssueSetting { key, value, .. } => Some((*key, value.clone())),
                    _ => None,
                })
                .collect()
        }
    }

    #[test]
    fn opening_follows_the_forge_and_says_where_issues_come_from() {
        let mut rig = Rig::new();
        let view = rig.model.view();
        assert!(view.loaded && view.can_change);
        assert_eq!(view.tracker.selected, FOLLOW_FORGE);
        assert_eq!(view.tracker.options.len(), 7);
        assert_eq!(view.tracker.options[0].label, "Follow the forge");
        assert!(view.resolved_label.is_none(), "All repositories has none");
        assert!(view.linear.is_none() && view.jira.is_none());

        rig.show_apex();
        let view = rig.model.view();
        assert_eq!(view.scope_selected_label, "apex");
        assert_eq!(
            view.resolved_label.as_deref(),
            Some("Issues come from GitHub")
        );
        assert_eq!(view.status_tone, Tone::Success);
        assert!(view.status_reason.is_none());
    }

    #[test]
    fn switching_the_tracker_sets_or_clears_the_setting() {
        let mut rig = Rig::new();
        rig.show_apex();
        rig.asked.clear();
        rig.choose("linear");
        assert_eq!(
            rig.writes(),
            vec![(SettingKey::IssuesTracker, Some(json!("linear")))]
        );
        let view = rig.model.view();
        assert_eq!(view.tracker.selected, "linear");
        assert_eq!(view.tracker.info.source_label, "Set for this repository");
        assert_eq!(
            view.resolved_label.as_deref(),
            Some("Issues come from Linear")
        );
        assert_eq!(view.status_tone, Tone::Warning);
        assert_eq!(
            view.status_reason.as_deref(),
            Some("Choose the Linear team for apex in Issues settings")
        );
        let linear = view.linear.expect("the Linear section");
        assert!(!linear.api_key.is_set);
        assert_eq!(
            linear.team.reason.as_deref(),
            Some("Linear is not connected: add an API key in Issues settings")
        );

        // The same choice again writes nothing.
        rig.asked.clear();
        rig.choose("linear");
        assert!(rig.writes().is_empty());

        // Follow the forge clears it.
        rig.choose(FOLLOW_FORGE);
        assert_eq!(rig.writes(), vec![(SettingKey::IssuesTracker, None)]);
        let view = rig.model.view();
        assert_eq!(view.tracker.selected, FOLLOW_FORGE);
        assert!(view.linear.is_none());
        assert_eq!(
            view.resolved_label.as_deref(),
            Some("Issues come from GitHub")
        );
    }

    #[test]
    fn saving_a_linear_key_shows_its_hint_and_the_team_picker_sets_the_key() {
        let mut rig = Rig::new();
        rig.choose("linear");
        // A blank key is refused before anything is sent.
        rig.asked.clear();
        rig.input(IssueSettingsInput::CredentialSubmitted {
            tracker: "linear".to_owned(),
            credential: IssueCredentialInput {
                username: String::new(),
                secret: "  ".to_owned(),
            },
        });
        assert!(rig.asked.is_empty());
        let linear = rig.model.view().linear.expect("Linear");
        assert_eq!(
            linear.api_key.error.as_deref(),
            Some("Paste an API key first")
        );

        rig.input(IssueSettingsInput::CredentialSubmitted {
            tracker: "linear".to_owned(),
            credential: IssueCredentialInput {
                username: String::new(),
                secret: KEY.to_owned(),
            },
        });
        let saved = rig.asked.iter().find_map(|e| match e {
            Effect::SaveIssueCredential { update, .. } => Some(update.clone()),
            _ => None,
        });
        let saved = saved.expect("a save");
        assert_eq!(saved.kind, IssueTrackerKind::Linear);
        assert_eq!(saved.repository_id, None);
        assert!(!format!("{:?}", rig.asked).contains(KEY), "never in Debug");
        let view = rig.model.view();
        assert!(!format!("{view:?}").contains(KEY), "never in the view");
        let linear = view.linear.expect("Linear");
        assert!(linear.api_key.is_set && linear.api_key.can_clear);
        assert_eq!(linear.api_key.hint.as_deref(), Some("lin_…cdef"));
        assert_eq!(linear.api_key.status_label, "Saved for all repositories");
        assert_eq!(linear.api_key.save_label, "Replace");
        // The teams were read with the new key.
        assert_eq!(linear.team.options.len(), 3);
        assert!(linear.team.reason.is_none());
        assert_eq!(linear.team.options[1].id, "ENG");
        assert_eq!(linear.team.options[1].label, "Engineering (ENG)");

        rig.asked.clear();
        rig.input(IssueSettingsInput::LinearTeamChosen {
            team: Some("ENG".to_owned()),
        });
        assert_eq!(
            rig.writes(),
            vec![(SettingKey::IssuesLinearTeam, Some(json!("ENG")))]
        );
        let team = rig.model.view().linear.expect("Linear").team;
        assert_eq!(team.selected.as_deref(), Some("ENG"));
        assert!(team.info.can_reset);

        // A repository now reads Linear issues.
        rig.show_apex();
        let view = rig.model.view();
        assert!(view.status_reason.is_none());
        assert_eq!(view.status_tone, Tone::Success);
        assert!(
            !view.linear.expect("Linear").api_key.is_set,
            "the repository has no key of its own"
        );

        // Remove the account's key.
        rig.input(IssueSettingsInput::ScopeChanged {
            repository_id: None,
        });
        rig.input(IssueSettingsInput::CredentialCleared {
            tracker: "linear".to_owned(),
        });
        let linear = rig.model.view().linear.expect("Linear");
        assert!(!linear.api_key.is_set && linear.api_key.hint.is_none());
    }

    #[test]
    fn jira_fields_save_and_the_project_picker_fills_from_the_site_login() {
        let mut rig = Rig::new();
        rig.show_apex();
        rig.choose("jira");
        let jira = rig.model.view().jira.expect("Jira");
        assert!(jira.login.is_none(), "no site yet");
        assert_eq!(
            jira.login_note.as_deref(),
            Some("Set the site to add a login for it.")
        );
        assert_eq!(
            jira.project.reason.as_deref(),
            Some("Set the Jira site in Issues settings first")
        );

        rig.asked.clear();
        rig.input(IssueSettingsInput::JiraSiteCommitted {
            text: "acme.atlassian.net".to_owned(),
        });
        assert_eq!(
            rig.writes(),
            vec![(
                SettingKey::IssuesJiraSite,
                Some(json!("acme.atlassian.net"))
            )]
        );
        let jira = rig.model.view().jira.expect("Jira");
        assert_eq!(jira.site.value, "acme.atlassian.net");
        let login = jira.login.expect("a login form");
        assert_eq!(login.username_label.as_deref(), Some("Email"));
        assert!(!login.is_set);
        assert_eq!(
            jira.project.reason.as_deref(),
            Some("Jira is not connected: add your email and API token in Issues settings")
        );

        // Email and token are both needed.
        rig.asked.clear();
        rig.input(IssueSettingsInput::CredentialSubmitted {
            tracker: "jira".to_owned(),
            credential: IssueCredentialInput {
                username: String::new(),
                secret: "token-0123456789abcdef".to_owned(),
            },
        });
        assert!(rig.asked.is_empty());
        rig.input(IssueSettingsInput::CredentialSubmitted {
            tracker: "jira".to_owned(),
            credential: IssueCredentialInput {
                username: "me@acme.com".to_owned(),
                secret: "token-0123456789abcdef".to_owned(),
            },
        });
        let update = rig.asked.iter().find_map(|e| match e {
            Effect::SaveIssueCredential { update, .. } => Some(update.clone()),
            _ => None,
        });
        let update = update.expect("a save");
        assert_eq!(update.site.as_deref(), Some("acme.atlassian.net"));
        assert_eq!(update.username.as_deref(), Some("me@acme.com"));
        assert_eq!(update.repository_id, Some(rig.apex));
        let jira = rig.model.view().jira.expect("Jira");
        let login = jira.login.expect("a login");
        assert!(login.is_set);
        assert_eq!(login.username.as_deref(), Some("me@acme.com"));
        assert_eq!(login.hint.as_deref(), Some("toke…cdef"));
        assert_eq!(login.status_label, "Saved for this repository");
        assert_eq!(jira.project.options.len(), 2);

        rig.asked.clear();
        rig.input(IssueSettingsInput::JiraProjectChosen {
            project: Some("OPS".to_owned()),
        });
        assert_eq!(
            rig.writes(),
            vec![(SettingKey::IssuesJiraProject, Some(json!("OPS")))]
        );
        let view = rig.model.view();
        assert_eq!(
            view.jira.expect("Jira").project.selected.as_deref(),
            Some("OPS")
        );
        assert!(view.status_reason.is_none(), "Jira is bound and connected");

        // Reset makes the project inherit again.
        rig.input(IssueSettingsInput::Reset {
            key: "issues.jira.project".to_owned(),
        });
        let view = rig.model.view();
        assert!(view.jira.expect("Jira").project.selected.is_none());
    }

    #[test]
    fn the_scope_picker_reads_each_scope_and_ignores_junk() {
        let mut rig = Rig::new();
        rig.asked.clear();
        rig.show_apex();
        assert_eq!(
            rig.asked.first(),
            Some(&Effect::LoadIssueSettings {
                scope: SettingsScope::Repository(rig.apex)
            })
        );
        assert_eq!(
            rig.model.view().scope_repository_id,
            Some(rig.apex.to_string())
        );
        rig.asked.clear();
        rig.show_apex();
        rig.input(IssueSettingsInput::ScopeChanged {
            repository_id: Some("junk".to_owned()),
        });
        assert!(rig.asked.is_empty());

        // A global choice is inherited by the repository.
        rig.input(IssueSettingsInput::ScopeChanged {
            repository_id: None,
        });
        rig.choose("linear");
        rig.show_apex();
        let view = rig.model.view();
        assert_eq!(view.tracker.selected, "linear");
        assert_eq!(view.tracker.info.source_label, "From All repositories");
        assert!(!view.tracker.info.can_reset);
        // Following the forge here overrides the inherited choice.
        rig.asked.clear();
        rig.choose(FOLLOW_FORGE);
        assert_eq!(
            rig.writes(),
            vec![(SettingKey::IssuesTracker, Some(Value::Null))]
        );
        let view = rig.model.view();
        assert_eq!(view.tracker.selected, FOLLOW_FORGE);
        assert_eq!(
            view.resolved_label.as_deref(),
            Some("Issues come from GitHub")
        );
    }

    #[test]
    fn reset_to_defaults_clears_what_the_repository_stores_on_this_page() {
        let mut rig = Rig::new();
        rig.show_apex();
        assert!(!rig.model.view().scope_can_reset);
        rig.choose("linear");
        let view = rig.model.view();
        assert!(view.scope_can_reset);
        assert!(view.scope_status.starts_with("Its own settings"));
        rig.asked.clear();
        rig.input(IssueSettingsInput::ResetScope);
        assert_eq!(rig.writes(), vec![(SettingKey::IssuesTracker, None)]);
        let view = rig.model.view();
        assert!(!view.scope_can_reset);
        assert!(view.scope_status.starts_with("Same as All repositories"));
        assert_eq!(view.tracker.selected, FOLLOW_FORGE);
    }

    #[test]
    fn a_phone_reads_but_never_writes() {
        let mut rig = Rig::new();
        rig.model.set_read_only(Some("phone".to_owned()));
        rig.asked.clear();
        rig.choose("linear");
        assert!(rig.asked.is_empty());
        let view = rig.model.view();
        assert!(view.read_only && !view.can_change);
        assert_eq!(view.disabled_reason.as_deref(), Some(READ_ONLY_REASON));
    }
}
