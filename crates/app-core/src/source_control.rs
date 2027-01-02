//! The Source control section of Settings (OT plan 9be2c046): the version control systems on this
//! machine, which forges are switched on and signed in, how a repository's remote maps to a forge,
//! and the pull request defaults (remote, draft, base branch), for all repositories or one.
//!
//! **Where it lives.** Like Worktrees it is a sub-model of the settings screen: [`SourceControl`] is
//! owned by `SettingsScreen`, its events travel as `settings::Event::SourceControl`, and its
//! [`SourceControlView`] is the `source_control` field of the `SettingsView`. It is read when the
//! page is opened (`SourceControlInput::Open`), not with the rest of Settings, because reading it
//! asks the forge CLIs what they are.
//!
//! **Scopes and inheritance.** The picker chooses `All repositories` or one repository. The daemon
//! resolves each setting for the scope and says which layer the value came from; a row shows that
//! as a [`SourceControlSourceKind`] marker (inherited, overridden or default) and, when the shown
//! scope itself stores a value, a reset that makes it inherit again (`settings.clear`).
//!
//! **Saving.** A toggle saves at once, a text field when committed (return or blur). Nothing is
//! applied optimistically: after a write the model asks for the status again, so a row always shows
//! what the daemon resolved; a refused value leaves the last good one on screen with the daemon's
//! reason as that row's error.
//!
//! **Read-only.** A phone never changes the daemon's configuration, so on iOS the model is
//! read-only ([`SourceControl::set_read_only`]): every write input is ignored and every control is
//! disabled with a reason. Reading, refreshing and switching scope still work.
//!
//! **Credentials.** Bitbucket has no CLI; it signs in with an API token. The token travels from the
//! input to the effect and is never stored in the model or the view; only the hint the daemon
//! returned (`ATBB…A3F9`) is kept.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ot_client::domain::{ForgeKind, RepositoryId, SettingKey, SettingSource, SettingsScope};
use ot_client::{
    ForgeAuth, ForgeCredentialStatus, ForgeCredentialUpdate, ForgeRow, Resolved, SettingsOverrides,
    SourceControlStatus, VcsRow, VcsState,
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
use crate::worktree_settings::WorktreeScopeGroupView;

/// The host Bitbucket Cloud's login is saved for.
pub const BITBUCKET_HOST: &str = "bitbucket.org";

const READ_ONLY_REASON: &str = "Source control can only be changed from the Mac app";

/// What the user typed to sign in to Bitbucket. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq)]
pub struct SourceControlCredential {
    /// The forge's id (`bitbucket`).
    pub forge: String,
    /// The account name or email the token belongs to.
    pub username: String,
    /// The API token or app password.
    pub token: String,
}

impl fmt::Debug for SourceControlCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceControlCredential")
            .field("forge", &self.forge)
            .field("username", &self.username)
            .field("token", &"<hidden>")
            .finish()
    }
}

/// What the user can do in the section. A UI sends these through `Intent::SourceControl`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceControlInput {
    /// The page was shown: read the shown scope (the forge CLIs are probed, with the daemon's
    /// short cache).
    Open,
    /// "Refresh": ask the forge CLIs again, whatever the daemon has cached.
    Refresh,
    /// "Reset to defaults" in the scope bar: every setting of this page the shown repository
    /// stores inherits again. Only for a repository.
    ResetScope,
    /// The scope picker: a repository id, or `None` for All repositories.
    ScopeChanged {
        repository_id: Option<String>,
    },
    /// A forge's switch (`forge` is a [`ForgeRowView::forge`]).
    ForgeToggled {
        forge: String,
        on: bool,
    },
    /// The remote box was committed (return or blur). Empty inherits again.
    RemoteCommitted {
        text: String,
    },
    DraftToggled {
        on: bool,
    },
    /// "Automatically pull the default branch".
    AutoPullToggled {
        on: bool,
    },
    /// The base branch box was committed. Empty inherits again.
    BaseBranchCommitted {
        text: String,
    },
    /// A repository's forge, forced: a forge id, or `None` to detect it from the remote again.
    ForgeKindChosen {
        forge: Option<String>,
    },
    /// "Add" in the host mappings: a self-hosted `host` and the forge it runs.
    HostMappingAdded {
        host: String,
        forge: String,
    },
    HostMappingRemoved {
        host: String,
    },
    /// "Reset" on one row: its `key` (a [`SourceControlRowInfo::key`]) inherits again.
    Reset {
        key: String,
    },
    /// "Save" on a forge's token.
    CredentialSubmitted {
        credential: SourceControlCredential,
    },
    /// "Remove" on a forge's saved token.
    CredentialCleared {
        forge: String,
    },
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(SourceControlInput),
    /// A scope's status arrived.
    Loaded {
        status: SourceControlStatus,
    },
    LoadFailed {
        scope: SettingsScope,
        failure: ClientFailure,
    },
    /// A setting write was accepted.
    Written {
        scope: SettingsScope,
    },
    /// A setting write was refused or failed.
    WriteFailed {
        scope: SettingsScope,
        key: SettingKey,
        failure: ClientFailure,
    },
    /// A login was saved or removed.
    CredentialChanged {
        scope: SettingsScope,
        status: ForgeCredentialStatus,
    },
    CredentialFailed {
        scope: SettingsScope,
        kind: ForgeKind,
        failure: ClientFailure,
    },
}

/// Where a row's effective value comes from, from the shown scope's point of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceControlSourceKind {
    Default,
    /// The value of a layer above: a project's, or All repositories'.
    Inherited,
    /// Set in the shown scope itself.
    Own,
}

/// What every row shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceControlRowInfo {
    /// The setting's name (`forge.github.enabled`), the id of `Reset` and of errors.
    pub key: String,
    pub label: String,
    pub description: String,
    pub source: SourceControlSourceKind,
    /// Empty for a default value at All repositories, else "Default", "From project Apex", "Set for this
    /// repository" or "Changed from the default".
    pub source_label: String,
    /// Whether "Reset" is offered: the shown scope stores a value for the row.
    pub can_reset: bool,
    /// "Inherit" for a project or repository, "Reset to default" for All repositories.
    pub reset_label: String,
    /// Whether the control works now.
    pub enabled: bool,
    /// Why the daemon refused the last value, when it did.
    pub error: Option<String>,
}

/// A switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceControlToggleView {
    pub info: SourceControlRowInfo,
    pub on: bool,
}

/// A text box that saves when committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceControlTextView {
    pub info: SourceControlRowInfo,
    /// The effective value (empty for "none").
    pub value: String,
    /// Shown when `value` is empty.
    pub placeholder: String,
    /// What was typed and refused, to leave in the box beside `info.error`.
    pub rejected_value: Option<String>,
}

/// A forge a host can be mapped to, or the forge kind forced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeChoiceView {
    /// The forge's id (`github`).
    pub id: String,
    pub label: String,
}

/// A version control system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VcsRowView {
    pub name: String,
    /// "2.43.0", "Coming soon" or "Not installed".
    pub detail: String,
    pub tone: Tone,
    pub available: bool,
    pub coming_soon: bool,
}

/// Bitbucket's token entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeCredentialView {
    /// "API token".
    pub title: String,
    /// Where to make one, in a sentence.
    pub help: String,
    pub username_label: String,
    pub token_label: String,
    pub save_label: String,
    pub clear_label: String,
    /// A token is saved (for the shown repository, or for the host).
    pub is_set: bool,
    /// The masked token just saved, until the section is left or reloaded; or the 1Password
    /// reference it is saved as.
    pub hint: Option<String>,
    /// Whether the fields and buttons work now.
    pub can_edit: bool,
    pub can_clear: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// One forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeRowView {
    /// The forge's id, for the inputs.
    pub forge: String,
    pub name: String,
    pub enabled: SourceControlToggleView,
    /// "Signed in as octo", "Not signed in", "Not installed" or "Unknown".
    pub status_label: String,
    pub tone: Tone,
    /// "gh 2.60.1"; none without a CLI.
    pub cli_label: Option<String>,
    pub account: Option<String>,
    /// What is missing or what to do.
    pub reason: Option<String>,
    /// Bitbucket's token entry; none for the forges that sign in through a CLI.
    pub credential: Option<ForgeCredentialView>,
}

/// One host to forge mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostMappingView {
    pub host: String,
    pub forge: String,
    pub forge_label: String,
}

/// The host mappings: self-hosted forges the remote's host name does not give away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostMappingsView {
    pub info: SourceControlRowInfo,
    pub rows: Vec<HostMappingView>,
    pub options: Vec<ForgeChoiceView>,
    pub add_label: String,
    pub remove_label: String,
    pub empty_message: String,
}

/// A repository's forced forge. Shown for a repository only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeKindView {
    pub info: SourceControlRowInfo,
    pub options: Vec<ForgeChoiceView>,
    /// The forced forge's id; none detects it.
    pub selected: Option<String>,
    /// Shown for "none".
    pub detect_label: String,
}

/// The section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceControlView {
    /// "Settings for", before the picker.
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
    /// Whether the picker works (reading, so also on a phone).
    pub scope_enabled: bool,
    /// Values for the shown scope have arrived.
    pub loaded: bool,
    /// Offline or loading: the shown values may be out of date.
    pub stale: bool,
    /// Every write control follows this: online, loaded and not read-only.
    pub can_change: bool,
    pub disabled_reason: Option<String>,
    /// This client cannot change the daemon's configuration (a phone).
    pub read_only: bool,
    /// Shown instead of the rows when nothing is known.
    pub empty_message: Option<String>,
    /// A write is in flight.
    pub busy: bool,
    /// "Refresh".
    pub refresh_label: String,
    pub can_refresh: bool,
    pub refreshing: bool,
    /// What went wrong that belongs to no row.
    pub error: Option<String>,

    /// "Version control".
    pub version_control_heading: String,
    pub version_control: Vec<VcsRowView>,
    /// "Forges".
    pub forges_heading: String,
    pub forges: Vec<ForgeRowView>,
    pub host_mappings: HostMappingsView,
    /// Only for a repository.
    pub forge_kind: Option<ForgeKindView>,
    /// "Pull requests".
    pub pull_requests_heading: String,
    pub remote: SourceControlTextView,
    pub draft: SourceControlToggleView,
    pub base_branch: SourceControlTextView,
    /// "Default branch".
    pub default_branch_heading: String,
    pub auto_pull: SourceControlToggleView,
}

/// The Source control section's model.
#[derive(Debug)]
pub struct SourceControl {
    scope: SettingsScope,
    online: bool,
    read_only: Option<String>,
    catalog: Catalog,
    /// The last status read; it describes `status.scope`, which may not be the shown one while
    /// the next arrives.
    status: Option<SourceControlStatus>,
    loading: bool,
    refreshing: bool,
    in_flight: u32,
    field_errors: BTreeMap<String, String>,
    rejected: BTreeMap<String, String>,
    /// What was typed for each text row, until its write answers.
    attempted: BTreeMap<String, String>,
    credential_errors: BTreeMap<ForgeKind, String>,
    credential_hints: BTreeMap<ForgeKind, String>,
    credential_busy: BTreeSet<ForgeKind>,
    error: Option<String>,
    /// Who has settings of their own on this page; none until the list arrives.
    overriding: Option<Overriding>,
}

impl Default for SourceControl {
    fn default() -> Self {
        Self::new()
    }
}

const fn enabled_key(kind: ForgeKind) -> SettingKey {
    match kind {
        ForgeKind::GitHub => SettingKey::ForgeGithubEnabled,
        ForgeKind::GitLab => SettingKey::ForgeGitlabEnabled,
        ForgeKind::Bitbucket => SettingKey::ForgeBitbucketEnabled,
        ForgeKind::Forgejo => SettingKey::ForgeForgejoEnabled,
        ForgeKind::AzureDevOps => SettingKey::ForgeAzureDevOpsEnabled,
    }
}

fn choices() -> Vec<ForgeChoiceView> {
    ForgeKind::ALL
        .into_iter()
        .map(|kind| ForgeChoiceView {
            id: kind.as_str().to_owned(),
            label: kind.display_name().to_owned(),
        })
        .collect()
}

fn mappings_json(map: &BTreeMap<String, ForgeKind>) -> Value {
    Value::Object(
        map.iter()
            .map(|(host, kind)| (host.clone(), json!(kind.as_str())))
            .collect(),
    )
}

impl SourceControl {
    #[must_use]
    pub fn new() -> Self {
        Self {
            scope: SettingsScope::Global,
            online: false,
            read_only: None,
            catalog: Catalog::default(),
            status: None,
            loading: false,
            refreshing: false,
            in_flight: 0,
            field_errors: BTreeMap::new(),
            rejected: BTreeMap::new(),
            attempted: BTreeMap::new(),
            credential_errors: BTreeMap::new(),
            credential_hints: BTreeMap::new(),
            credential_busy: BTreeSet::new(),
            error: None,
            overriding: None,
        }
    }

    /// Which projects and repositories have settings of their own arrived (`settings.overrides`).
    pub(crate) fn set_overrides(&mut self, overrides: &SettingsOverrides) {
        self.overriding = Some(ScopedPage::SourceControl.overriding(overrides));
    }

    /// The keys of this page the shown scope itself stores.
    fn own_keys(&self) -> Vec<SettingKey> {
        SettingKey::ALL
            .into_iter()
            .filter(|&key| ScopedPage::SourceControl.has_key(key) && self.is_own(key))
            .collect()
    }

    /// The shown scope stores at least one setting of this page.
    fn stores_any(&self) -> bool {
        !self.own_keys().is_empty()
    }

    /// This client cannot change the daemon's configuration, for the reason given (a phone).
    pub(crate) fn set_read_only(&mut self, reason: Option<String>) {
        self.read_only = reason.map(|_| READ_ONLY_REASON.to_owned());
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.refreshing = false;
            self.in_flight = 0;
            self.credential_busy.clear();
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

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Loaded { status } => {
                if status.scope == self.scope {
                    self.loading = false;
                    self.refreshing = false;
                    self.error = None;
                    self.status = Some(status);
                }
                Vec::new()
            }
            Event::LoadFailed { scope, failure } => {
                if scope != self.scope {
                    return Vec::new();
                }
                self.loading = false;
                self.refreshing = false;
                if failure.kind == FailureKind::NotFound && scope != SettingsScope::Global {
                    return self.switch_scope(SettingsScope::Global);
                }
                self.error = failure.display();
                Vec::new()
            }
            Event::Written { scope } => {
                self.in_flight = self.in_flight.saturating_sub(1);
                self.attempted.clear();
                if scope == self.scope {
                    self.error = None;
                    return self.load(false);
                }
                Vec::new()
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
                        // What is on screen may be out of date.
                        self.load(false)
                    }
                }
            }
            Event::CredentialChanged { scope, status } => {
                self.credential_busy.remove(&status.kind);
                if scope != self.scope {
                    return Vec::new();
                }
                self.credential_errors.remove(&status.kind);
                match (status.is_set, status.hint) {
                    (true, Some(hint)) => {
                        self.credential_hints.insert(status.kind, hint);
                    }
                    _ => {
                        self.credential_hints.remove(&status.kind);
                    }
                }
                self.load(false)
            }
            Event::CredentialFailed {
                scope,
                kind,
                failure,
            } => {
                self.credential_busy.remove(&kind);
                if scope == self.scope
                    && let Some(message) = failure.display()
                {
                    self.credential_errors.insert(kind, message);
                }
                Vec::new()
            }
        }
    }

    // ----- state -----

    /// The status of the shown scope, once it has arrived.
    fn current(&self) -> Option<&SourceControlStatus> {
        self.status.as_ref().filter(|s| s.scope == self.scope)
    }

    fn can_edit(&self) -> bool {
        self.online && self.read_only.is_none() && self.current().is_some()
    }

    fn repository_id(&self) -> Option<RepositoryId> {
        match self.scope {
            SettingsScope::Global | SettingsScope::Project(_) => None,
            SettingsScope::Repository(id) => Some(id),
        }
    }

    /// A project is on show: it has no logins of its own.
    const fn is_project(&self) -> bool {
        matches!(self.scope, SettingsScope::Project(_))
    }

    fn load(&mut self, refresh: bool) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        self.refreshing = refresh;
        vec![Effect::LoadSourceControl {
            scope: self.scope,
            refresh,
        }]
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

    fn forget_scope(&mut self) {
        self.field_errors.clear();
        self.rejected.clear();
        self.attempted.clear();
        self.credential_errors.clear();
        self.credential_hints.clear();
        self.error = None;
        self.loading = false;
    }

    fn switch_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        self.show_scope(scope);
        self.load(false)
    }

    // ----- input -----

    fn input(&mut self, input: SourceControlInput) -> Vec<Effect> {
        match input {
            SourceControlInput::Open => return self.load(false),
            SourceControlInput::Refresh => return self.load(true),
            SourceControlInput::ScopeChanged { repository_id } => {
                return self.scope_changed(repository_id.as_deref());
            }
            _ => {}
        }
        if !self.can_edit() {
            return Vec::new();
        }
        match input {
            SourceControlInput::ForgeToggled { forge, on } => match forge.parse::<ForgeKind>() {
                Ok(kind) => {
                    let current = self
                        .current()
                        .and_then(|s| s.forges.iter().find(|f| f.kind == kind))
                        .map(|f| f.enabled.value);
                    if current == Some(on) {
                        return Vec::new();
                    }
                    self.write(enabled_key(kind), Some(json!(on)))
                }
                Err(_) => Vec::new(),
            },
            SourceControlInput::DraftToggled { on } => {
                if self.current().map(|s| s.draft.value) == Some(on) {
                    return Vec::new();
                }
                self.write(SettingKey::SourceControlDraft, Some(json!(on)))
            }
            SourceControlInput::AutoPullToggled { on } => {
                if self.current().map(|s| s.auto_pull.value) == Some(on) {
                    return Vec::new();
                }
                self.write(SettingKey::SourceControlAutoPull, Some(json!(on)))
            }
            SourceControlInput::RemoteCommitted { text } => {
                let remote = self.current().map(|s| s.remote.value.clone());
                self.text_committed(SettingKey::SourceControlRemote, &text, remote.as_deref())
            }
            SourceControlInput::BaseBranchCommitted { text } => {
                let base = self.current().and_then(|s| s.base_branch.value.clone());
                self.text_committed(SettingKey::SourceControlBaseBranch, &text, base.as_deref())
            }
            SourceControlInput::ForgeKindChosen { forge } => self.forge_kind_chosen(forge),
            SourceControlInput::HostMappingAdded { host, forge } => {
                self.host_mapping_added(&host, &forge)
            }
            SourceControlInput::HostMappingRemoved { host } => {
                let Some(mut map) = self.current().map(|s| s.host_mappings.value.clone()) else {
                    return Vec::new();
                };
                if map.remove(&host.trim().to_ascii_lowercase()).is_none() {
                    return Vec::new();
                }
                self.write(SettingKey::ForgeHostMappings, Some(mappings_json(&map)))
            }
            SourceControlInput::Reset { key } => match SettingKey::parse(&key) {
                Ok(key) if self.is_own(key) => self.write(key, None),
                _ => Vec::new(),
            },
            SourceControlInput::ResetScope => {
                if self.scope == SettingsScope::Global {
                    return Vec::new();
                }
                self.own_keys()
                    .into_iter()
                    .flat_map(|key| self.write(key, None))
                    .collect()
            }
            SourceControlInput::CredentialSubmitted { credential } => {
                self.credential_submitted(credential)
            }
            SourceControlInput::CredentialCleared { forge } => self.credential_cleared(&forge),
            SourceControlInput::Open
            | SourceControlInput::Refresh
            | SourceControlInput::ScopeChanged { .. } => Vec::new(),
        }
    }

    fn scope_changed(&mut self, repository_id: Option<&str>) -> Vec<Effect> {
        match repository_id.map(str::parse) {
            None => self.choose_scope(SettingsScope::Global),
            Some(Ok(id)) => self.choose_scope(SettingsScope::Repository(id)),
            Some(Err(_)) => Vec::new(),
        }
    }

    /// The source of a setting in the shown scope's status.
    fn source_of(&self, key: SettingKey) -> Option<SettingSource> {
        let status = self.current()?;
        Some(match key {
            SettingKey::ForgeGithubEnabled => forge_source(status, ForgeKind::GitHub),
            SettingKey::ForgeGitlabEnabled => forge_source(status, ForgeKind::GitLab),
            SettingKey::ForgeBitbucketEnabled => forge_source(status, ForgeKind::Bitbucket),
            SettingKey::ForgeForgejoEnabled => forge_source(status, ForgeKind::Forgejo),
            SettingKey::ForgeAzureDevOpsEnabled => forge_source(status, ForgeKind::AzureDevOps),
            SettingKey::ForgeHostMappings => status.host_mappings.source,
            SettingKey::ForgeKind => status.forge_kind.source,
            SettingKey::SourceControlRemote => status.remote.source,
            SettingKey::SourceControlDraft => status.draft.source,
            SettingKey::SourceControlBaseBranch => status.base_branch.source,
            SettingKey::SourceControlAutoPull => status.auto_pull.source,
            // Not source-control settings: Settings > Worktrees, Issues, Terminal and Loops own
            // them.
            SettingKey::RepositoriesLocation
            | SettingKey::BrowserLocation
            | SettingKey::BrowserAllowedSites
            | SettingKey::BrowserPageZoom
            | SettingKey::BrowserPageColorScheme
            | SettingKey::BrowserNewWindowTarget
            | SettingKey::BrowserSearchEngine
            | SettingKey::BrowserOpenedLinkTarget
            | SettingKey::BrowserAgentTabsFloat
            | SettingKey::BrowserRecordingFrameRate
            | SettingKey::BrowserRecordingShowInput
            | SettingKey::DevicesAgentsAllowed
            | SettingKey::AttachmentsLocation
            | SettingKey::IssuesTracker
            | SettingKey::IssuesLinearTeam
            | SettingKey::IssuesJiraSite
            | SettingKey::IssuesJiraProject
            | SettingKey::TerminalShell
            | SettingKey::TerminalShellArgs
            | SettingKey::TerminalOpenPagesIn
            | SettingKey::LoopsMaxConcurrent
            | SettingKey::AutomationsMaxConcurrent
            | SettingKey::ChatDefaultAccess
            | SettingKey::ChatDefaultAgent
            | SettingKey::ChatDefaultThreadMode
            | SettingKey::ChatAutoResume
            | SettingKey::ChatContinueAfterRestart
            | SettingKey::UpdatesTrack
            | SettingKey::UpdatesCheckAutomatically
            | SettingKey::AppWelcomeDone
            | SettingKey::HostNoticeThresholds
            | SettingKey::AgentsNiceness
            | SettingKey::LogsRetentionDays
            | SettingKey::CapturesRetentionDays
            | SettingKey::DiagnosticsOtlpTracesUrl
            | SettingKey::PowerProfile
            | SettingKey::FeedbackAgents
            | SettingKey::AgentsEnabled
            | SettingKey::EnvironmentName
            | SettingKey::ProjectHostWeights => return None,
        })
    }

    /// Whether the shown scope itself stores a value for `key`.
    fn is_own(&self, key: SettingKey) -> bool {
        self.source_of(key)
            .is_some_and(|source| source_kind(source, self.scope) == SourceControlSourceKind::Own)
    }

    /// Set (`Some`) or clear (`None`) `key` in the shown scope.
    fn write(&mut self, key: SettingKey, value: Option<Value>) -> Vec<Effect> {
        self.in_flight += 1;
        self.error = None;
        self.field_errors.remove(key.as_str());
        self.rejected.remove(key.as_str());
        vec![Effect::WriteSourceControl {
            scope: self.scope,
            key,
            value,
        }]
    }

    fn text_committed(
        &mut self,
        key: SettingKey,
        text: &str,
        effective: Option<&str>,
    ) -> Vec<Effect> {
        let text = text.trim();
        if text.is_empty() {
            self.field_errors.remove(key.as_str());
            self.rejected.remove(key.as_str());
            return if self.is_own(key) {
                self.write(key, None)
            } else {
                Vec::new()
            };
        }
        if Some(text) == effective {
            self.field_errors.remove(key.as_str());
            self.rejected.remove(key.as_str());
            return Vec::new();
        }
        let effects = self.write(key, Some(json!(text)));
        self.attempted
            .insert(key.as_str().to_owned(), text.to_owned());
        effects
    }

    fn forge_kind_chosen(&mut self, forge: Option<String>) -> Vec<Effect> {
        if self.repository_id().is_none() {
            return Vec::new();
        }
        match forge {
            None => {
                if self.is_own(SettingKey::ForgeKind) {
                    self.write(SettingKey::ForgeKind, None)
                } else {
                    Vec::new()
                }
            }
            Some(id) => match id.parse::<ForgeKind>() {
                Ok(kind) => {
                    if self.current().and_then(|s| s.forge_kind.value) == Some(kind) {
                        return Vec::new();
                    }
                    self.write(SettingKey::ForgeKind, Some(json!(kind.as_str())))
                }
                Err(_) => Vec::new(),
            },
        }
    }

    fn host_mapping_added(&mut self, host: &str, forge: &str) -> Vec<Effect> {
        let Ok(kind) = forge.parse::<ForgeKind>() else {
            return Vec::new();
        };
        let host = host.trim().to_ascii_lowercase();
        let key = SettingKey::ForgeHostMappings;
        if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '/') {
            self.field_errors.insert(
                key.as_str().to_owned(),
                "Enter a host name such as git.example.com".to_owned(),
            );
            return Vec::new();
        }
        let Some(mut map) = self.current().map(|s| s.host_mappings.value.clone()) else {
            return Vec::new();
        };
        if map.get(&host) == Some(&kind) {
            return Vec::new();
        }
        map.insert(host, kind);
        self.write(key, Some(mappings_json(&map)))
    }

    fn credential_submitted(&mut self, credential: SourceControlCredential) -> Vec<Effect> {
        let SourceControlCredential {
            forge,
            username,
            token,
        } = credential;
        let Ok(kind) = forge.parse::<ForgeKind>() else {
            return Vec::new();
        };
        if kind != ForgeKind::Bitbucket || self.credential_busy.contains(&kind) || self.is_project()
        {
            return Vec::new();
        }
        let (username, token) = (username.trim().to_owned(), token.trim().to_owned());
        if username.is_empty() || token.is_empty() {
            self.credential_errors
                .insert(kind, "Enter both your username and an API token".to_owned());
            return Vec::new();
        }
        self.credential_errors.remove(&kind);
        self.credential_busy.insert(kind);
        vec![Effect::SaveForgeCredential {
            scope: self.scope,
            update: ForgeCredentialUpdate {
                kind,
                host: BITBUCKET_HOST.to_owned(),
                repository_id: self.repository_id(),
                username,
                secret: token,
            },
        }]
    }

    fn credential_cleared(&mut self, forge: &str) -> Vec<Effect> {
        let Ok(kind) = forge.parse::<ForgeKind>() else {
            return Vec::new();
        };
        if kind != ForgeKind::Bitbucket || self.credential_busy.contains(&kind) || self.is_project()
        {
            return Vec::new();
        }
        self.credential_errors.remove(&kind);
        self.credential_busy.insert(kind);
        vec![Effect::ClearForgeCredential {
            scope: self.scope,
            kind,
            host: BITBUCKET_HOST.to_owned(),
            repository_id: self.repository_id(),
        }]
    }

    // ----- view -----

    #[must_use]
    pub fn view(&self) -> SourceControlView {
        let status = self.current();
        let loaded = status.is_some();
        let can_change = self.can_edit();
        let bar = ScopeBar::new(
            &self.catalog,
            self.scope,
            self.stores_any(),
            self.overriding.as_ref(),
        );
        let default_status;
        let status = match status {
            Some(status) => status,
            None => {
                default_status = placeholder_status(self.scope);
                &default_status
            }
        };
        let info = |key: SettingKey, label: &str, description: &str, source: SettingSource| {
            self.info(key, label, description, source, can_change)
        };
        let toggle = |key: SettingKey, label: &str, description: &str, r: &Resolved<bool>| {
            SourceControlToggleView {
                info: info(key, label, description, r.source),
                on: r.value,
            }
        };
        let text = |key: SettingKey,
                    label: &str,
                    description: &str,
                    source: SettingSource,
                    value: String,
                    placeholder: &str| SourceControlTextView {
            info: info(key, label, description, source),
            value,
            placeholder: placeholder.to_owned(),
            rejected_value: self.rejected.get(key.as_str()).cloned(),
        };
        let forges = status
            .forges
            .iter()
            .map(|row| self.forge_view(row, can_change))
            .collect();
        let host_mappings = HostMappingsView {
            info: info(
                SettingKey::ForgeHostMappings,
                "Host mappings",
                "Tell OpenThrottle which forge a self-hosted host runs, so its repositories use the right CLI.",
                status.host_mappings.source,
            ),
            rows: status
                .host_mappings
                .value
                .iter()
                .map(|(host, kind)| HostMappingView {
                    host: host.clone(),
                    forge: kind.as_str().to_owned(),
                    forge_label: kind.display_name().to_owned(),
                })
                .collect(),
            options: choices(),
            add_label: "Add".to_owned(),
            remove_label: "Remove".to_owned(),
            empty_message: "No host mappings.".to_owned(),
        };
        let forge_kind = self.repository_id().map(|_| ForgeKindView {
            info: info(
                SettingKey::ForgeKind,
                "Forge",
                "Use this forge for the repository instead of detecting it from the remote.",
                status.forge_kind.source,
            ),
            options: choices(),
            selected: status.forge_kind.value.map(|k| k.as_str().to_owned()),
            detect_label: "Detect from remote".to_owned(),
        });
        SourceControlView {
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
                "Source control settings have not been loaded yet. Connect to the daemon to see them."
                    .to_owned()
            }),
            busy: self.in_flight > 0,
            refresh_label: "Refresh".to_owned(),
            can_refresh: self.online && !self.refreshing,
            refreshing: self.refreshing,
            error: self.error.clone(),
            version_control_heading: "Version control".to_owned(),
            version_control: status.version_control.iter().map(vcs_view).collect(),
            forges_heading: "Forges".to_owned(),
            forges,
            host_mappings,
            forge_kind,
            pull_requests_heading: "Pull requests".to_owned(),
            remote: text(
                SettingKey::SourceControlRemote,
                "Remote",
                "The git remote branches are pushed to.",
                status.remote.source,
                status.remote.value.clone(),
                "origin",
            ),
            draft: toggle(
                SettingKey::SourceControlDraft,
                "Open pull requests as drafts",
                "New pull requests start as drafts.",
                &status.draft,
            ),
            base_branch: text(
                SettingKey::SourceControlBaseBranch,
                "Base branch",
                "The branch pull requests target. Empty uses the repository's default branch.",
                status.base_branch.source,
                status.base_branch.value.clone().unwrap_or_default(),
                "Default branch",
            ),
            default_branch_heading: "Default branch".to_owned(),
            auto_pull: toggle(
                SettingKey::SourceControlAutoPull,
                "Automatically pull the default branch",
                "Every 15 minutes, fetch and fast-forward the main checkout while it is on its default branch and nothing in it is changed. A checkout with work in it is left alone.",
                &status.auto_pull,
            ),
        }
    }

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

    fn forge_view(&self, row: &ForgeRow, can_change: bool) -> ForgeRowView {
        let key = enabled_key(row.kind);
        let (status_label, tone) = match (&row.authenticated, &row.cli, row.needs_credential) {
            (ForgeAuth::Yes, _, _) => (
                row.account
                    .as_ref()
                    .map_or_else(|| "Signed in".to_owned(), |a| format!("Signed in as {a}")),
                Tone::Success,
            ),
            (ForgeAuth::No, ..) => ("Not signed in".to_owned(), Tone::Warning),
            (ForgeAuth::Unknown, None, false) => ("Not installed".to_owned(), Tone::Neutral),
            (ForgeAuth::Unknown, ..) => ("Unknown".to_owned(), Tone::Neutral),
        };
        let credential = row.needs_credential.then(|| {
            let busy = self.credential_busy.contains(&row.kind);
            ForgeCredentialView {
                title: "API token".to_owned(),
                help: if self.is_project() {
                    "Tokens are saved for all repositories or for one repository, not for a project."
                } else {
                    "Create an API token for your Atlassian account with pull request and repository access, then paste it here with the email it belongs to."
                }
                .to_owned(),
                username_label: "Email or username".to_owned(),
                token_label: "API token".to_owned(),
                save_label: if row.credential_set { "Replace token" } else { "Save token" }
                    .to_owned(),
                clear_label: "Remove token".to_owned(),
                is_set: row.credential_set,
                hint: self
                    .credential_hints
                    .get(&row.kind)
                    .or(row.credential_reference.as_ref())
                    .cloned(),
                can_edit: can_change && !busy && !self.is_project(),
                can_clear: can_change && !busy && row.credential_set && !self.is_project(),
                busy,
                error: self.credential_errors.get(&row.kind).cloned(),
            }
        });
        ForgeRowView {
            forge: row.kind.as_str().to_owned(),
            name: row.display_name.clone(),
            enabled: SourceControlToggleView {
                info: self.info(
                    key,
                    &format!("Use {}", row.display_name),
                    &format!("Open pull requests on {} repositories.", row.display_name),
                    row.enabled.source,
                    can_change,
                ),
                on: row.enabled.value,
            },
            status_label,
            tone,
            cli_label: row.cli.as_ref().map(|cli| match &row.version {
                Some(version) => format!("{cli} {version}"),
                None => cli.clone(),
            }),
            account: row.account.clone(),
            reason: row.reason.clone(),
            credential,
        }
    }
}

fn forge_source(status: &SourceControlStatus, kind: ForgeKind) -> SettingSource {
    status
        .forges
        .iter()
        .find(|f| f.kind == kind)
        .map_or(SettingSource::Default, |f| f.enabled.source)
}

pub(crate) const fn source_kind(
    source: SettingSource,
    scope: SettingsScope,
) -> SourceControlSourceKind {
    match (source, scope) {
        // No source control setting comes from the project file.
        (SettingSource::Default | SettingSource::ProjectFile, _) => {
            SourceControlSourceKind::Default
        }
        (SettingSource::Global, SettingsScope::Global)
        | (SettingSource::Project, SettingsScope::Project(_))
        | (SettingSource::Repository, _) => SourceControlSourceKind::Own,
        (SettingSource::Global | SettingSource::Project, _) => SourceControlSourceKind::Inherited,
    }
}

fn vcs_view(row: &VcsRow) -> VcsRowView {
    let (detail, tone) = match row.state {
        VcsState::Available => (
            row.version
                .clone()
                .unwrap_or_else(|| "Installed".to_owned()),
            Tone::Success,
        ),
        VcsState::ComingSoon => ("Coming soon".to_owned(), Tone::Neutral),
        VcsState::Unavailable => ("Not installed".to_owned(), Tone::Warning),
    };
    VcsRowView {
        name: row.name.clone(),
        detail,
        tone,
        available: row.state == VcsState::Available,
        coming_soon: row.state == VcsState::ComingSoon,
    }
}

/// What the section shows before the daemon has answered: the defaults, disabled.
fn placeholder_status(scope: SettingsScope) -> SourceControlStatus {
    let default = |key: SettingKey| Resolved {
        value: key.default_value().as_bool().unwrap_or(true),
        source: SettingSource::Default,
    };
    SourceControlStatus {
        scope,
        version_control: Vec::new(),
        forges: ForgeKind::ALL
            .into_iter()
            .map(|kind| ForgeRow {
                kind,
                display_name: kind.display_name().to_owned(),
                cli: None,
                version: None,
                authenticated: ForgeAuth::Unknown,
                account: None,
                reason: None,
                needs_credential: kind == ForgeKind::Bitbucket,
                credential_set: false,
                credential_reference: None,
                enabled: default(enabled_key(kind)),
            })
            .collect(),
        host_mappings: Resolved {
            value: BTreeMap::new(),
            source: SettingSource::Default,
        },
        forge_kind: Resolved {
            value: None,
            source: SettingSource::Default,
        },
        detected_kind: None,
        remote: Resolved {
            value: "origin".to_owned(),
            source: SettingSource::Default,
        },
        draft: default(SettingKey::SourceControlDraft),
        auto_pull: default(SettingKey::SourceControlAutoPull),
        base_branch: Resolved {
            value: None,
            source: SettingSource::Default,
        },
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{Repository, UnixMillis};

    use super::*;
    use crate::client::AppClient as _;
    use crate::memory::MemoryDaemon;

    const TOKEN: &str = "ATBB0123456789abcdefghijA3F9";

    struct Rig {
        daemon: MemoryDaemon,
        model: SourceControl,
        asked: Vec<Effect>,
        apex: RepositoryId,
    }

    impl Rig {
        fn new() -> Self {
            let daemon = MemoryDaemon::empty();
            let apex = daemon.add_repository("apex", None);
            let ot = daemon.add_repository("ot", None);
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
                repositories: vec![repository(apex, "apex"), repository(ot, "ot")],
            });
            let mut model = SourceControl::new();
            model.set_online(true);
            model.set_catalog(&catalog);
            let mut rig = Self {
                daemon,
                model,
                asked: Vec::new(),
                apex,
            };
            rig.input(SourceControlInput::Open);
            rig
        }

        fn input(&mut self, input: SourceControlInput) {
            let effects = self.model.update(Event::Input(input));
            self.run(effects);
        }

        fn run(&mut self, effects: Vec<Effect>) {
            let mut queue = std::collections::VecDeque::from(effects);
            while let Some(effect) = queue.pop_front() {
                self.asked.push(effect.clone());
                let event = match effect {
                    Effect::LoadSourceControl { scope, refresh } => {
                        match self.daemon.source_control_status_now(scope, refresh) {
                            Ok(status) => Event::Loaded { status },
                            Err(failure) => Event::LoadFailed { scope, failure },
                        }
                    }
                    Effect::WriteSourceControl { scope, key, value } => {
                        let result = match value {
                            Some(value) => self.daemon.set_setting_now(scope, key, &value),
                            None => self.daemon.clear_setting_now(scope, key),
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
                    Effect::SaveForgeCredential { scope, update } => {
                        let kind = update.kind;
                        match self.daemon.set_forge_credential_now(update) {
                            Ok(status) => Event::CredentialChanged { scope, status },
                            Err(failure) => Event::CredentialFailed {
                                scope,
                                kind,
                                failure,
                            },
                        }
                    }
                    Effect::ClearForgeCredential {
                        scope,
                        kind,
                        host,
                        repository_id,
                    } => match self
                        .daemon
                        .clear_forge_credential_now(kind, host, repository_id)
                    {
                        Ok(status) => Event::CredentialChanged { scope, status },
                        Err(failure) => Event::CredentialFailed {
                            scope,
                            kind,
                            failure,
                        },
                    },
                    other => panic!("unexpected effect {other:?}"),
                };
                queue.extend(self.model.update(event));
            }
        }

        fn show_apex(&mut self) {
            self.input(SourceControlInput::ScopeChanged {
                repository_id: Some(self.apex.to_string()),
            });
        }

        fn github(&self) -> ForgeRowView {
            self.model
                .view()
                .forges
                .into_iter()
                .find(|f| f.forge == "github")
                .expect("github row")
        }
    }

    #[test]
    fn opening_shows_git_jujutsu_and_all_five_forges() {
        let rig = Rig::new();
        let view = rig.model.view();
        assert!(view.loaded && view.can_change && !view.read_only);
        assert_eq!(view.version_control[0].name, "Git");
        assert_eq!(view.version_control[0].detail, "2.43.0");
        assert!(view.version_control[1].coming_soon);
        assert_eq!(view.version_control[1].detail, "Coming soon");
        let names: Vec<_> = view.forges.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names.len(), 5);
        assert_eq!(view.forges[0].status_label, "Signed in as octo");
        assert_eq!(view.forges[0].cli_label.as_deref(), Some("gh 2.60.1"));
        assert!(view.forges[0].enabled.on);
        assert_eq!(
            view.forges[0].enabled.info.source,
            SourceControlSourceKind::Default
        );
        assert!(
            view.forge_kind.is_none(),
            "forge kind is for a repository only"
        );
        assert_eq!(view.scope_selected_label, "All repositories");
    }

    #[test]
    fn switching_scope_reloads_with_that_scope() {
        let mut rig = Rig::new();
        rig.asked.clear();
        rig.show_apex();
        assert_eq!(
            rig.asked.first(),
            Some(&Effect::LoadSourceControl {
                scope: SettingsScope::Repository(rig.apex),
                refresh: false
            })
        );
        let view = rig.model.view();
        assert_eq!(view.scope_selected_label, "apex");
        assert_eq!(view.scope_repository_id, Some(rig.apex.to_string()));
        assert!(view.forge_kind.is_some());
        // Same scope again, an unknown repository and junk change nothing.
        rig.asked.clear();
        rig.show_apex();
        rig.input(SourceControlInput::ScopeChanged {
            repository_id: Some("junk".to_owned()),
        });
        assert!(rig.asked.is_empty());
        rig.input(SourceControlInput::ScopeChanged {
            repository_id: None,
        });
        assert_eq!(rig.model.view().scope_selected_label, "All repositories");
    }

    #[test]
    fn the_scope_bar_counts_overrides_and_resets_a_repository_to_the_defaults() {
        let mut rig = Rig::new();
        let view = rig.model.view();
        assert_eq!(view.scope_label, "Settings for");
        assert_eq!(view.scope_reset_label, "Reset to defaults");
        // Until the list arrives there is no count; All repositories never resets from the bar.
        assert_eq!(view.scope_status, "The defaults");
        assert!(!view.scope_can_reset);
        rig.model
            .set_overrides(&rig.daemon.settings_overrides_now());
        assert_eq!(
            rig.model.view().scope_status,
            "The defaults · No project or repository has its own"
        );

        rig.show_apex();
        let view = rig.model.view();
        assert_eq!(
            view.scope_status,
            "Same as All repositories · No project or repository has its own"
        );
        assert!(!view.scope_can_reset, "nothing of its own to reset");

        rig.input(SourceControlInput::DraftToggled { on: false });
        rig.input(SourceControlInput::BaseBranchCommitted {
            text: "develop".to_owned(),
        });
        let view = rig.model.view();
        assert_eq!(
            view.scope_status,
            "Its own settings · 1 repository has its own"
        );
        assert!(view.scope_can_reset);
        let listed = rig.daemon.settings_overrides_now().repositories;
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].keys,
            vec![
                SettingKey::SourceControlDraft,
                SettingKey::SourceControlBaseBranch
            ]
        );

        rig.asked.clear();
        rig.input(SourceControlInput::ResetScope);
        let cleared: Vec<_> = rig
            .asked
            .iter()
            .filter_map(|e| match e {
                Effect::WriteSourceControl {
                    scope,
                    key,
                    value: None,
                } => Some((*scope, *key)),
                _ => None,
            })
            .collect();
        let apex = SettingsScope::Repository(rig.apex);
        assert_eq!(
            cleared,
            vec![
                (apex, SettingKey::SourceControlDraft),
                (apex, SettingKey::SourceControlBaseBranch)
            ]
        );
        assert!(rig.daemon.settings_overrides_now().repositories.is_empty());
        let view = rig.model.view();
        assert_eq!(
            view.scope_status,
            "Same as All repositories · No project or repository has its own"
        );
        assert!(!view.scope_can_reset);
        assert!(view.draft.on, "back to the default");

        // At All repositories the bar's reset does nothing.
        rig.input(SourceControlInput::ScopeChanged {
            repository_id: None,
        });
        rig.input(SourceControlInput::DraftToggled { on: false });
        rig.asked.clear();
        rig.input(SourceControlInput::ResetScope);
        assert!(rig.asked.is_empty());
    }

    #[test]
    fn a_repository_toggle_overrides_and_reset_inherits_again() {
        let mut rig = Rig::new();
        // All repositories turns GitHub off: that is a global override.
        rig.input(SourceControlInput::ForgeToggled {
            forge: "github".to_owned(),
            on: false,
        });
        let github = rig.github();
        assert!(!github.enabled.on);
        assert_eq!(github.enabled.info.source, SourceControlSourceKind::Own);
        assert_eq!(github.enabled.info.source_label, "Changed from the default");
        assert!(github.enabled.info.can_reset);

        rig.show_apex();
        let github = rig.github();
        assert!(!github.enabled.on);
        assert_eq!(
            github.enabled.info.source,
            SourceControlSourceKind::Inherited
        );
        assert_eq!(github.enabled.info.source_label, "From All repositories");
        assert!(!github.enabled.info.can_reset);

        // The repository turns it back on: an override of its own.
        rig.input(SourceControlInput::ForgeToggled {
            forge: "github".to_owned(),
            on: true,
        });
        let github = rig.github();
        assert!(github.enabled.on);
        assert_eq!(github.enabled.info.source, SourceControlSourceKind::Own);
        assert_eq!(github.enabled.info.source_label, "Set for this repository");
        assert_eq!(github.enabled.info.reset_label, "Inherit");
        // The global row is untouched.
        rig.input(SourceControlInput::ScopeChanged {
            repository_id: None,
        });
        assert!(!rig.github().enabled.on);
        rig.show_apex();

        // Reset: the repository inherits All repositories' value again.
        rig.input(SourceControlInput::Reset {
            key: "forge.github.enabled".to_owned(),
        });
        let github = rig.github();
        assert!(!github.enabled.on);
        assert_eq!(
            github.enabled.info.source,
            SourceControlSourceKind::Inherited
        );

        // Resetting something that is not overridden asks for nothing.
        rig.asked.clear();
        rig.input(SourceControlInput::Reset {
            key: "forge.github.enabled".to_owned(),
        });
        assert!(rig.asked.is_empty());
    }

    #[test]
    fn text_fields_commit_clear_and_reject() {
        let mut rig = Rig::new();
        rig.show_apex();
        rig.input(SourceControlInput::RemoteCommitted {
            text: " upstream ".to_owned(),
        });
        let view = rig.model.view();
        assert_eq!(view.remote.value, "upstream");
        assert_eq!(view.remote.info.source, SourceControlSourceKind::Own);
        // Committing what already applies saves nothing.
        rig.asked.clear();
        rig.input(SourceControlInput::RemoteCommitted {
            text: "upstream".to_owned(),
        });
        assert!(rig.asked.is_empty());
        // Empty inherits again.
        rig.input(SourceControlInput::RemoteCommitted {
            text: String::new(),
        });
        let view = rig.model.view();
        assert_eq!(view.remote.value, "origin");
        assert_eq!(view.remote.info.source, SourceControlSourceKind::Default);

        rig.input(SourceControlInput::BaseBranchCommitted {
            text: "develop".to_owned(),
        });
        assert_eq!(rig.model.view().base_branch.value, "develop");
        rig.input(SourceControlInput::DraftToggled { on: false });
        assert!(!rig.model.view().draft.on);
        assert_eq!(
            rig.model.view().draft.info.source,
            SourceControlSourceKind::Own
        );

        // A refused value leaves the last good one and the daemon's reason on the row.
        let effects = rig.model.update(Event::WriteFailed {
            scope: SettingsScope::Repository(rig.apex),
            key: SettingKey::SourceControlRemote,
            failure: ClientFailure::new(FailureKind::Invalid, "bad remote"),
        });
        assert!(effects.is_empty());
        assert_eq!(
            rig.model.view().remote.info.error.as_deref(),
            Some("bad remote")
        );
    }

    #[test]
    fn forge_kind_is_forced_for_a_repository_only() {
        let mut rig = Rig::new();
        rig.input(SourceControlInput::ForgeKindChosen {
            forge: Some("gitlab".to_owned()),
        });
        assert_eq!(
            rig.daemon.source_control_writes(),
            0,
            "not at all repositories"
        );
        rig.show_apex();
        rig.input(SourceControlInput::ForgeKindChosen {
            forge: Some("gitlab".to_owned()),
        });
        let kind = rig.model.view().forge_kind.expect("shown for a repository");
        assert_eq!(kind.selected.as_deref(), Some("gitlab"));
        assert_eq!(kind.info.source, SourceControlSourceKind::Own);
        rig.input(SourceControlInput::ForgeKindChosen { forge: None });
        let kind = rig.model.view().forge_kind.expect("shown for a repository");
        assert_eq!(kind.selected, None);
    }

    #[test]
    fn host_mappings_are_added_and_removed_as_one_map() {
        let mut rig = Rig::new();
        rig.input(SourceControlInput::HostMappingAdded {
            host: " Git.Example.com ".to_owned(),
            forge: "gitlab".to_owned(),
        });
        rig.input(SourceControlInput::HostMappingAdded {
            host: "code.corp.test".to_owned(),
            forge: "forgejo".to_owned(),
        });
        let view = rig.model.view();
        let rows: Vec<_> = view
            .host_mappings
            .rows
            .iter()
            .map(|r| (r.host.as_str(), r.forge.as_str()))
            .collect();
        assert_eq!(
            rows,
            [("code.corp.test", "forgejo"), ("git.example.com", "gitlab")]
        );
        assert_eq!(view.host_mappings.info.source, SourceControlSourceKind::Own);

        rig.input(SourceControlInput::HostMappingRemoved {
            host: "CODE.corp.test".to_owned(),
        });
        let rows = rig.model.view().host_mappings.rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host, "git.example.com");

        // A host that is not a host is refused on the row, without asking the daemon.
        rig.asked.clear();
        rig.input(SourceControlInput::HostMappingAdded {
            host: "https://x/y".to_owned(),
            forge: "gitlab".to_owned(),
        });
        assert!(rig.asked.is_empty());
        assert!(rig.model.view().host_mappings.info.error.is_some());

        rig.input(SourceControlInput::Reset {
            key: "forge.hostMappings".to_owned(),
        });
        assert!(rig.model.view().host_mappings.rows.is_empty());
    }

    #[test]
    fn read_only_blocks_every_write_but_not_reading() {
        let mut rig = Rig::new();
        rig.model.set_read_only(Some("phone".to_owned()));
        let view = rig.model.view();
        assert!(view.read_only && !view.can_change);
        assert_eq!(view.disabled_reason.as_deref(), Some(READ_ONLY_REASON));
        assert!(!view.forges[0].enabled.info.enabled);
        assert!(view.can_refresh && view.scope_enabled);

        let writes = [
            SourceControlInput::ForgeToggled {
                forge: "github".to_owned(),
                on: false,
            },
            SourceControlInput::DraftToggled { on: false },
            SourceControlInput::RemoteCommitted {
                text: "upstream".to_owned(),
            },
            SourceControlInput::BaseBranchCommitted {
                text: "main".to_owned(),
            },
            SourceControlInput::HostMappingAdded {
                host: "git.example.com".to_owned(),
                forge: "gitlab".to_owned(),
            },
            SourceControlInput::Reset {
                key: "forge.github.enabled".to_owned(),
            },
            SourceControlInput::CredentialSubmitted {
                credential: SourceControlCredential {
                    forge: "bitbucket".to_owned(),
                    username: "me".to_owned(),
                    token: TOKEN.to_owned(),
                },
            },
            SourceControlInput::CredentialCleared {
                forge: "bitbucket".to_owned(),
            },
        ];
        rig.asked.clear();
        for write in writes {
            rig.input(write);
        }
        assert!(rig.asked.is_empty());
        assert_eq!(rig.daemon.source_control_writes(), 0);

        // Reading still works: refresh asks the CLIs again, and the scope can change.
        rig.input(SourceControlInput::Refresh);
        assert_eq!(rig.daemon.source_control_refreshes(), 1);
        rig.show_apex();
        assert_eq!(rig.model.view().scope_selected_label, "apex");
    }

    #[test]
    fn refresh_asks_the_clis_again() {
        let mut rig = Rig::new();
        assert_eq!(rig.daemon.source_control_refreshes(), 0);
        rig.input(SourceControlInput::Refresh);
        assert_eq!(rig.daemon.source_control_refreshes(), 1);
        assert!(!rig.model.view().refreshing);
    }

    #[test]
    fn a_bitbucket_token_is_never_kept() {
        let mut rig = Rig::new();
        let before = rig.model.view().forges[2].clone();
        assert_eq!(before.forge, "bitbucket");
        let credential = before.credential.expect("bitbucket takes a token");
        assert!(!credential.is_set);

        // Both boxes are needed.
        rig.asked.clear();
        rig.input(SourceControlInput::CredentialSubmitted {
            credential: SourceControlCredential {
                forge: "bitbucket".to_owned(),
                username: String::new(),
                token: TOKEN.to_owned(),
            },
        });
        assert!(rig.asked.is_empty());
        assert!(
            rig.model.view().forges[2]
                .credential
                .as_ref()
                .is_some_and(|c| c.error.is_some())
        );

        rig.input(SourceControlInput::CredentialSubmitted {
            credential: SourceControlCredential {
                forge: "bitbucket".to_owned(),
                username: "me@example.com".to_owned(),
                token: TOKEN.to_owned(),
            },
        });
        let saved = rig
            .asked
            .iter()
            .find_map(|e| match e {
                Effect::SaveForgeCredential { update, .. } => Some(update.clone()),
                _ => None,
            })
            .expect("a save was asked for");
        assert_eq!(saved.host, BITBUCKET_HOST);
        assert_eq!(saved.repository_id, None);
        assert_eq!(saved.secret, TOKEN);

        let view = rig.model.view();
        let credential = view.forges[2].credential.clone().expect("token entry");
        assert!(credential.is_set && credential.error.is_none());
        assert_eq!(credential.hint.as_deref(), Some("ATBB…A3F9"));
        assert_eq!(view.forges[2].status_label, "Signed in as me@example.com");
        // The token is nowhere: not in the effects as logged, the model or the view.
        assert!(!format!("{:?}", rig.asked).contains(TOKEN));
        assert!(!format!("{:?}", rig.model).contains(TOKEN));
        assert!(!format!("{view:?}").contains(TOKEN));
        assert!(
            !format!(
                "{:?}",
                SourceControlInput::CredentialSubmitted {
                    credential: SourceControlCredential {
                        forge: "bitbucket".to_owned(),
                        username: "me".to_owned(),
                        token: TOKEN.to_owned(),
                    },
                }
            )
            .contains(TOKEN)
        );

        // A repository can have its own, and removing it works.
        rig.show_apex();
        rig.input(SourceControlInput::CredentialSubmitted {
            credential: SourceControlCredential {
                forge: "bitbucket".to_owned(),
                username: "repo-user".to_owned(),
                token: TOKEN.to_owned(),
            },
        });
        assert!(rig.asked.iter().any(|e| matches!(
            e,
            Effect::SaveForgeCredential { update, .. } if update.repository_id == Some(rig.apex)
        )));
        rig.input(SourceControlInput::CredentialCleared {
            forge: "bitbucket".to_owned(),
        });
        assert!(rig.asked.iter().any(|e| matches!(
            e,
            Effect::ClearForgeCredential { repository_id, .. } if *repository_id == Some(rig.apex)
        )));
        // Only Bitbucket takes one.
        rig.asked.clear();
        rig.input(SourceControlInput::CredentialSubmitted {
            credential: SourceControlCredential {
                forge: "github".to_owned(),
                username: "me".to_owned(),
                token: TOKEN.to_owned(),
            },
        });
        assert!(rig.asked.is_empty());
    }

    #[test]
    fn offline_shows_nothing_known_and_disables_everything() {
        let mut model = SourceControl::new();
        model.set_online(false);
        let view = model.view();
        assert!(!view.loaded && !view.can_change && !view.scope_enabled);
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(view.empty_message.is_some());
        assert!(
            model
                .update(Event::Input(SourceControlInput::Open))
                .is_empty()
        );
    }

    #[tokio::test]
    async fn the_memory_daemon_answers_for_a_missing_repository() {
        let daemon = MemoryDaemon::empty();
        let missing = SettingsScope::Repository(RepositoryId::new_v7());
        let err = daemon.source_control_status(missing, false).await;
        assert!(err.is_err_and(|f| f.kind == FailureKind::NotFound));
    }
}
