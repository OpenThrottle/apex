//! The demo daemon's source control settings: typed settings per scope (the same validation and
//! inheritance as the real daemon), pretend forge CLIs, and Bitbucket's saved login.

use std::collections::BTreeMap;

use ot_client::domain::secret_reference::credential_hint;
use ot_client::domain::{
    AccessDefaults, AgentDefaults, AgentSwitches, AgentsOff, ChatAccess, DefaultAgent, ForgeKind,
    ProjectId, ProjectThreadMode, RepositoryAccessDefault, RepositoryAgentDefault,
    RepositoryAgentsOff, RepositoryId, RepositoryThreadMode, ResolvedSetting, ScopedSetting,
    SettingInspection, SettingKey, SettingSource, SettingsScope, ThreadMode, ThreadModeDefaults,
    UnixMillis, WorktreeOverrides, WorktreeSettings, agents_off_in, host_mappings, resolve_setting,
};
use ot_client::{
    Change, ForgeAuth, ForgeCredentialStatus, ForgeCredentialUpdate, ForgeRow, ProjectOverrides,
    PullOutcome, PullResult, RepositoryOverrides, RepositoryPullStatus, Resolved, SettingEntry,
    SettingsOverrides, SourceControlStatus, VcsRow, VcsState,
};
use serde_json::Value;

use super::{MemoryDaemon, State, followed_project, own_row, projects_holding, row_of};
use crate::client::{ClientFailure, FailureKind, Fallible};

/// What the demo daemon holds of source control settings.
#[derive(Debug, Default)]
pub(super) struct SourceControlState {
    global: BTreeMap<SettingKey, Value>,
    repositories: Vec<(RepositoryId, BTreeMap<SettingKey, Value>)>,
    projects: Vec<(ProjectId, BTreeMap<SettingKey, Value>)>,
    /// Saved forge logins: the repository (none for the host's) and the username.
    credentials: Vec<(Option<RepositoryId>, String)>,
    /// How many `status` calls asked for a refresh.
    refreshes: usize,
    /// How many writes (`settings.set`, `.clear`, credentials) were answered.
    writes: usize,
    /// The last pull of each repository's default branch.
    pulls: Vec<(RepositoryId, PullResult)>,
}

fn failure(kind: FailureKind, message: impl Into<String>) -> ClientFailure {
    ClientFailure::new(kind, message)
}

pub(super) fn check_scope(state: &State, scope: SettingsScope) -> Fallible<()> {
    match scope {
        SettingsScope::Repository(id) if !state.repositories.iter().any(|r| r.id == id) => Err(
            failure(FailureKind::NotFound, format!("no repository {id}")),
        ),
        SettingsScope::Project(id) if !state.projects.iter().any(|p| p.id == id) => {
            Err(failure(FailureKind::NotFound, format!("no project {id}")))
        }
        _ => Ok(()),
    }
}

impl SourceControlState {
    /// The value the global scope stores for `key`.
    pub(super) fn global_value(&self, key: SettingKey) -> Option<&Value> {
        self.global.get(&key)
    }

    /// Why a forge cannot list or create repositories (turned off, not signed in), as the RPCs
    /// say it; `None` when it works.
    pub(super) fn forge_problem(&self, kind: ForgeKind) -> Option<String> {
        let (enabled, _) = self.resolve(enabled_key(kind), None, None);
        if enabled.as_bool() == Some(false) {
            return Some(format!("{} is turned off", kind.display_name()));
        }
        match kind {
            ForgeKind::GitHub => None,
            ForgeKind::GitLab => Some("Not authenticated: run `glab auth login`".to_owned()),
            ForgeKind::Bitbucket => self
                .credentials
                .iter()
                .all(|(repository, _)| repository.is_some())
                .then(|| {
                    "Not authenticated: add an API token in Source control settings".to_owned()
                }),
            ForgeKind::Forgejo => Some("Not available: install `fj` 0.6+ or `tea` 0.9+".to_owned()),
            ForgeKind::AzureDevOps => Some("Not available: install `az`".to_owned()),
        }
    }

    /// A key's effective value for `repository`, which follows `project` ([`resolved`] finds it).
    fn resolve(
        &self,
        key: SettingKey,
        repository: Option<RepositoryId>,
        project: Option<ProjectId>,
    ) -> (Value, SettingSource) {
        let stored = |row: Option<&BTreeMap<SettingKey, Value>>| row?.get(&key).cloned();
        let resolved = resolve_setting(
            key,
            stored(repository.and_then(|id| row_of(&self.repositories, id))),
            stored(project.and_then(|id| row_of(&self.projects, id))),
            self.global.get(&key).cloned(),
        );
        (resolved.value, resolved.source)
    }
}

/// A key's effective value at a scope and where it came from.
pub(super) fn resolved_at(
    state: &State,
    key: SettingKey,
    scope: SettingsScope,
) -> (Value, SettingSource) {
    match scope {
        SettingsScope::Global => resolved(state, key, None),
        SettingsScope::Project(id) => state.source_control.resolve(key, None, Some(id)),
        SettingsScope::Repository(id) => resolved(state, key, Some(id)),
    }
}

/// A key's effective value for a repository (`None` for all of them) and where it came from.
pub(super) fn resolved(
    state: &State,
    key: SettingKey,
    repository: Option<RepositoryId>,
) -> (Value, SettingSource) {
    let project = repository.and_then(|id| followed_project(state, id));
    state.source_control.resolve(key, repository, project)
}

/// Who stores something of its own, by id: its keys in [`SettingKey::ALL`] order and whether it
/// has a worktree field.
fn overriding<K: Ord + Copy>(
    settings: &[(K, BTreeMap<SettingKey, Value>)],
    worktrees: &[(K, WorktreeOverrides)],
) -> impl Iterator<Item = (K, Vec<SettingKey>, bool)> {
    let mut by_id: BTreeMap<K, (Vec<SettingKey>, bool)> = BTreeMap::new();
    for (id, row) in settings.iter().filter(|(_, row)| !row.is_empty()) {
        let mut keys: Vec<_> = row.keys().copied().collect();
        keys.sort_by_key(|key| SettingKey::ALL.iter().position(|k| k == key));
        by_id.entry(*id).or_default().0 = keys;
    }
    for (id, stored) in worktrees {
        if *stored != WorktreeOverrides::default() {
            by_id.entry(*id).or_default().1 = true;
        }
    }
    by_id
        .into_iter()
        .map(|(id, (keys, worktrees))| (id, keys, worktrees))
}

/// Every scope that sets `setting`, with its value.
fn stored_everywhere(state: &State, setting: &ScopedSetting) -> Vec<(SettingsScope, Value)> {
    let of = |settings: Option<&BTreeMap<SettingKey, Value>>, row: Option<&WorktreeOverrides>| {
        match setting {
            ScopedSetting::Key(key) => settings.and_then(|row| row.get(key).cloned()),
            ScopedSetting::Agent(driver) => settings
                .and_then(|row| row.get(&SettingKey::AgentsEnabled))
                .and_then(|value| ScopedSetting::agent_in(driver, value)),
            ScopedSetting::Worktree(field) => row.and_then(|row| field.stored(row)),
        }
    };
    let sc = &state.source_control;
    let global = of(Some(&sc.global), Some(&state.worktree_global));
    let mut found: Vec<_> = global
        .map(|value| (SettingsScope::Global, value))
        .into_iter()
        .collect();
    for project in &state.projects {
        let id = project.id;
        let own = of(
            row_of(&sc.projects, id),
            row_of(&state.worktree_projects, id),
        );
        found.extend(own.map(|value| (SettingsScope::Project(id), value)));
    }
    for repository in &state.repositories {
        let id = repository.id;
        let own = of(
            row_of(&sc.repositories, id),
            row_of(&state.worktree_repositories, id),
        );
        found.extend(own.map(|value| (SettingsScope::Repository(id), value)));
    }
    found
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

impl MemoryDaemon {
    /// `sourceControl.status` as the demo daemon answers it: `gh` installed and signed in,
    /// `glab` installed but not, the rest missing.
    ///
    /// # Errors
    ///
    /// `NotFound` for a project or repository that does not exist.
    pub fn source_control_status_now(
        &self,
        scope: SettingsScope,
        refresh: bool,
    ) -> Fallible<SourceControlStatus> {
        let mut state = self.state();
        check_scope(&state, scope)?;
        if refresh {
            state.source_control.refreshes += 1;
        }
        let sc = &state.source_control;
        let text = |key| {
            let (value, source) = resolved_at(&state, key, scope);
            (value.as_str().map(str::to_owned), source)
        };
        let flag = |key| {
            let (value, source) = resolved_at(&state, key, scope);
            Resolved {
                value: value.as_bool().unwrap_or(true),
                source,
            }
        };
        let forges = ForgeKind::ALL
            .into_iter()
            .map(|kind| {
                let (cli, version, authenticated, account, reason) = match kind {
                    ForgeKind::GitHub => (
                        Some("gh"),
                        Some("2.60.1"),
                        ForgeAuth::Yes,
                        Some("octo".to_owned()),
                        None,
                    ),
                    ForgeKind::GitLab => (
                        Some("glab"),
                        Some("1.50.0"),
                        ForgeAuth::No,
                        None,
                        Some("Not authenticated: run `glab auth login`".to_owned()),
                    ),
                    ForgeKind::Bitbucket => {
                        let saved = sc.credentials.iter().find(|(r, _)| r.is_none());
                        match saved {
                            Some((_, user)) => (None, None, ForgeAuth::Yes, Some(user.clone()), None),
                            None => (
                                None,
                                None,
                                ForgeAuth::No,
                                None,
                                Some(
                                    "Not authenticated: add an API token in Source control settings"
                                        .to_owned(),
                                ),
                            ),
                        }
                    }
                    ForgeKind::Forgejo => (
                        None,
                        None,
                        ForgeAuth::Unknown,
                        None,
                        Some("Not available: install `fj` 0.6+ or `tea` 0.9+".to_owned()),
                    ),
                    ForgeKind::AzureDevOps => (
                        None,
                        None,
                        ForgeAuth::Unknown,
                        None,
                        Some("Not available: install `az`".to_owned()),
                    ),
                };
                let (enabled, source) = resolved_at(&state, enabled_key(kind), scope);
                ForgeRow {
                    kind,
                    display_name: kind.display_name().to_owned(),
                    cli: cli.map(str::to_owned),
                    version: version.map(str::to_owned),
                    authenticated,
                    account,
                    reason,
                    needs_credential: kind == ForgeKind::Bitbucket,
                    credential_set: kind == ForgeKind::Bitbucket
                        && sc
                            .credentials
                            .iter()
                            .any(|(r, _)| r.is_none_or(|id| scope == SettingsScope::Repository(id))),
                    credential_reference: None,
                    enabled: Resolved {
                        value: enabled.as_bool().unwrap_or(true),
                        source,
                    },
                }
            })
            .collect();
        let (hosts, hosts_source) = resolved_at(&state, SettingKey::ForgeHostMappings, scope);
        let (kind, kind_source) = text(SettingKey::ForgeKind);
        let (remote, remote_source) = text(SettingKey::SourceControlRemote);
        let (base, base_source) = text(SettingKey::SourceControlBaseBranch);
        Ok(SourceControlStatus {
            scope,
            version_control: vec![
                VcsRow {
                    name: "Git".to_owned(),
                    version: Some("2.43.0".to_owned()),
                    state: VcsState::Available,
                },
                VcsRow {
                    name: "Jujutsu".to_owned(),
                    version: None,
                    state: VcsState::ComingSoon,
                },
            ],
            forges,
            host_mappings: Resolved {
                value: host_mappings(&hosts),
                source: hosts_source,
            },
            forge_kind: Resolved {
                value: kind.and_then(|name| name.parse().ok()),
                source: kind_source,
            },
            detected_kind: None,
            remote: Resolved {
                value: remote.unwrap_or_else(|| "origin".to_owned()),
                source: remote_source,
            },
            draft: flag(SettingKey::SourceControlDraft),
            auto_pull: flag(SettingKey::SourceControlAutoPull),
            base_branch: Resolved {
                value: base,
                source: base_source,
            },
        })
    }

    fn entry(state: &State, scope: SettingsScope, key: SettingKey) -> SettingEntry {
        let stored = match scope {
            SettingsScope::Global => state.source_control.global.get(&key).cloned(),
            SettingsScope::Project(id) => {
                row_of(&state.source_control.projects, id).and_then(|row| row.get(&key).cloned())
            }
            SettingsScope::Repository(id) => row_of(&state.source_control.repositories, id)
                .and_then(|row| row.get(&key).cloned()),
        };
        SettingEntry {
            scope,
            key,
            is_set: stored.is_some(),
            value: stored.unwrap_or_else(|| key.default_value()),
        }
    }

    /// `repository.pullStatus` as the demo daemon answers it.
    pub fn pull_status_now(&self, id: RepositoryId) -> Fallible<RepositoryPullStatus> {
        let state = self.state();
        check_scope(&state, SettingsScope::Repository(id))?;
        let (automatic, _) = resolved(&state, SettingKey::SourceControlAutoPull, Some(id));
        Ok(RepositoryPullStatus {
            repository_id: id,
            automatic: automatic.as_bool().unwrap_or(false),
            running: false,
            last: row_of(&state.source_control.pulls, id).cloned(),
            retry_at: None,
        })
    }

    /// `repository.pullNow` as the demo daemon answers it: there is never anything new.
    pub fn pull_now(&self, id: RepositoryId) -> Fallible<RepositoryPullStatus> {
        let mut state = self.state();
        check_scope(&state, SettingsScope::Repository(id))?;
        let result = PullResult {
            outcome: PullOutcome::UpToDate,
            commits: 0,
            reason: None,
            at: UnixMillis::now(),
        };
        let pulls = &mut state.source_control.pulls;
        pulls.retain(|(known, _)| *known != id);
        pulls.push((id, result));
        drop(state);
        self.pull_status_now(id)
    }

    /// `chat.accessDefaults` as the demo daemon answers it.
    #[must_use]
    pub fn access_defaults_now(&self) -> AccessDefaults {
        let state = self.state();
        let key = SettingKey::ChatDefaultAccess;
        let mode = |value: &Value| value.as_str().and_then(|v| v.parse::<ChatAccess>().ok());
        let repositories = state.repositories.iter().filter_map(|repository| {
            // Only what the repository or its project stores: a global value is not an override.
            let (value, source) = resolved(&state, key, Some(repository.id));
            matches!(source, SettingSource::Repository | SettingSource::Project).then(|| {
                RepositoryAccessDefault {
                    repository_id: repository.id,
                    access: mode(&value),
                    from_project: source == SettingSource::Project,
                }
            })
        });
        AccessDefaults {
            global: state.source_control.global.get(&key).and_then(mode),
            repositories: repositories.collect(),
        }
    }

    /// `chat.agentDefaults` as the demo daemon answers it.
    #[must_use]
    pub fn agent_defaults_now(&self) -> AgentDefaults {
        let state = self.state();
        let repositories = state.repositories.iter().filter_map(|repository| {
            let key = SettingKey::ChatDefaultAgent;
            let (value, source) = resolved(&state, key, Some(repository.id));
            Some(RepositoryAgentDefault {
                repository_id: repository.id,
                agent: DefaultAgent::from_value(&value)?,
                from_project: source == SettingSource::Project,
            })
        });
        AgentDefaults {
            repositories: repositories.collect(),
        }
    }

    /// How long the demo daemon keeps logs and recordings.
    pub(crate) fn retention_now(&self) -> ot_client::StorageRetention {
        let state = self.state();
        let days = |key| {
            let (value, _) = resolved(&state, key, None);
            value.as_u64().and_then(|days| u32::try_from(days).ok())
        };
        ot_client::StorageRetention {
            log_days: days(SettingKey::LogsRetentionDays).unwrap_or_default(),
            log_files: None,
            capture_days: days(SettingKey::CapturesRetentionDays),
        }
    }

    /// `chat.agentsOff` as the demo daemon answers it.
    pub fn agents_off_now(&self) -> AgentsOff {
        let state = self.state();
        let sc = &state.source_control;
        let switches = |row: Option<&BTreeMap<SettingKey, Value>>| {
            row.and_then(|row| row.get(&SettingKey::AgentsEnabled))
                .map(AgentSwitches::from_value)
                .unwrap_or_default()
        };
        let global = switches(Some(&sc.global));
        let layer = (SettingSource::Global, None, &global);
        let repositories = state.repositories.iter().map(|repository| {
            let project = followed_project(&state, repository.id);
            let own = switches(row_of(&sc.repositories, repository.id));
            let team = switches(project.and_then(|id| row_of(&sc.projects, id)));
            let name = project
                .and_then(|id| state.projects.iter().find(|p| p.id == id))
                .map(|p| p.name.as_str());
            RepositoryAgentsOff {
                repository_id: repository.id,
                off: agents_off_in(&[
                    (SettingSource::Repository, Some(&repository.name), &own),
                    (SettingSource::Project, name, &team),
                    layer,
                ]),
            }
        });
        AgentsOff {
            repositories: repositories.collect(),
            global: agents_off_in(&[layer]),
        }
    }

    /// `settings.resolve` for a repository, as the demo daemon answers it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown project or repository.
    pub fn resolve_repository_setting_now(
        &self,
        repository: RepositoryId,
        key: SettingKey,
    ) -> Fallible<ResolvedSetting> {
        let state = self.state();
        check_scope(&state, SettingsScope::Repository(repository))?;
        let (value, source) = resolved(&state, key, Some(repository));
        Ok(ResolvedSetting {
            key,
            value,
            source,
            project_id: followed_project(&state, repository),
        })
    }

    /// `chat.threadModeDefaults` as the demo daemon answers it.
    #[must_use]
    pub fn thread_mode_defaults_now(&self) -> ThreadModeDefaults {
        let state = self.state();
        let sc = &state.source_control;
        let mode = |row: Option<&BTreeMap<SettingKey, Value>>| {
            let value = row?.get(&SettingKey::ChatDefaultThreadMode)?;
            ThreadMode::parse(value.as_str()?)
        };
        let repositories = state.repositories.iter().filter_map(|repository| {
            let own = mode(row_of(&sc.repositories, repository.id));
            let project = followed_project(&state, repository.id);
            Some(RepositoryThreadMode {
                repository_id: repository.id,
                mode: own.or_else(|| mode(row_of(&sc.projects, project?)))?,
                from_project: own.is_none(),
            })
        });
        let projects = sc.projects.iter().filter_map(|(project_id, row)| {
            Some(ProjectThreadMode {
                project_id: *project_id,
                mode: mode(Some(row))?,
            })
        });
        ThreadModeDefaults {
            global: mode(Some(&sc.global)),
            projects: projects.collect(),
            repositories: repositories.collect(),
            files: state.actions_state.file_thread_modes(),
        }
    }

    /// `settings.get` as the demo daemon answers it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown project or repository.
    pub fn get_setting_now(&self, scope: SettingsScope, key: SettingKey) -> Fallible<SettingEntry> {
        let state = self.state();
        check_scope(&state, scope)?;
        Ok(Self::entry(&state, scope, key))
    }

    /// `settings.set` as the demo daemon answers it, with the real validation.
    ///
    /// # Errors
    ///
    /// `Invalid` for a value the key refuses, `NotFound` for an unknown project or repository.
    pub fn set_setting_now(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: &Value,
    ) -> Fallible<SettingEntry> {
        let mut state = self.state();
        check_scope(&state, scope)?;
        let value = key
            .validate_for(value, scope)
            .map_err(|err| failure(FailureKind::Invalid, err.to_string()))?;
        match scope {
            SettingsScope::Global => {
                state.source_control.global.insert(key, value);
            }
            SettingsScope::Repository(id) => {
                own_row(&mut state.source_control.repositories, id).insert(key, value);
            }
            SettingsScope::Project(id) => {
                own_row(&mut state.source_control.projects, id).insert(key, value);
            }
        }
        state.source_control.writes += 1;
        Ok(Self::entry(&state, scope, key))
    }

    /// `settings.overrides` as the demo daemon answers it: each project and repository that stores
    /// a setting or a worktree field of its own, by id.
    pub fn settings_overrides_now(&self) -> SettingsOverrides {
        let state = self.state();
        SettingsOverrides {
            projects: overriding(&state.source_control.projects, &state.worktree_projects)
                .map(|(project_id, keys, worktrees)| ProjectOverrides {
                    project_id,
                    keys,
                    worktrees,
                })
                .collect(),
            repositories: overriding(
                &state.source_control.repositories,
                &state.worktree_repositories,
            )
            .map(|(repository_id, keys, worktrees)| RepositoryOverrides {
                repository_id,
                keys,
                worktrees,
            })
            .collect(),
        }
    }

    /// `settings.inspect` as the demo daemon answers it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown project or repository.
    pub fn inspect_setting_now(
        &self,
        setting: ScopedSetting,
        scope: SettingsScope,
    ) -> Fallible<SettingInspection> {
        let state = self.state();
        check_scope(&state, scope)?;
        let projects = match scope {
            SettingsScope::Repository(id) => projects_holding(&state, id),
            _ => Vec::new(),
        };
        let default = match &setting {
            ScopedSetting::Agent(_) => Value::Bool(true),
            ScopedSetting::Key(key) => key.default_value(),
            ScopedSetting::Worktree(field) => field.default_value(&WorktreeSettings::default()),
        };
        let stored = stored_everywhere(&state, &setting);
        let inspection = SettingInspection::new(setting, scope, projects, default, &stored);
        let file = match scope {
            SettingsScope::Repository(id) => state.actions_state.config(id),
            _ => None,
        };
        Ok(match file {
            Some(file) => inspection.with_file(file),
            None => inspection,
        })
    }

    /// `settings.clearOverrides` as the demo daemon answers it.
    pub fn clear_setting_overrides_now(&self, setting: ScopedSetting) -> u32 {
        let mut state = self.state();
        let mut scopes = stored_everywhere(&state, &setting);
        scopes.retain(|(scope, _)| *scope != SettingsScope::Global);
        match setting {
            ScopedSetting::Key(key) => {
                let settings = &mut state.source_control;
                for (_, row) in &mut settings.projects {
                    row.remove(&key);
                }
                for (_, row) in &mut settings.repositories {
                    row.remove(&key);
                }
                settings.writes += 1;
            }
            ScopedSetting::Agent(driver) => {
                let settings = &mut state.source_control;
                let rows = settings.projects.iter_mut().map(|(_, row)| row);
                let rows = rows.chain(settings.repositories.iter_mut().map(|(_, row)| row));
                for row in rows {
                    let own = row.remove(&SettingKey::AgentsEnabled);
                    let kept = own.and_then(|value| {
                        AgentSwitches::from_value(&value)
                            .with(&driver, None)
                            .stored()
                    });
                    if let Some(value) = kept {
                        row.insert(SettingKey::AgentsEnabled, value);
                    }
                }
                settings.writes += 1;
            }
            ScopedSetting::Worktree(field) => {
                let patch = field.clearing();
                for (_, row) in &mut state.worktree_projects {
                    row.apply(&patch);
                }
                for (_, row) in &mut state.worktree_repositories {
                    row.apply(&patch);
                }
                for (scope, _) in &scopes {
                    Self::publish(&mut state, Change::WorktreeSettingsChanged(*scope));
                }
            }
        }
        u32::try_from(scopes.len()).unwrap_or(u32::MAX)
    }

    /// `settings.clear` as the demo daemon answers it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown project or repository.
    pub fn clear_setting_now(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> Fallible<SettingEntry> {
        let mut state = self.state();
        check_scope(&state, scope)?;
        match scope {
            SettingsScope::Global => {
                state.source_control.global.remove(&key);
            }
            SettingsScope::Repository(id) => {
                own_row(&mut state.source_control.repositories, id).remove(&key);
            }
            SettingsScope::Project(id) => {
                own_row(&mut state.source_control.projects, id).remove(&key);
            }
        }
        state.source_control.writes += 1;
        Ok(Self::entry(&state, scope, key))
    }

    /// `forge.setCredential`: the token is dropped after a hint is made from it.
    ///
    /// # Errors
    ///
    /// `Invalid` for an empty username or token or a forge that takes no login.
    pub fn set_forge_credential_now(
        &self,
        update: ForgeCredentialUpdate,
    ) -> Fallible<ForgeCredentialStatus> {
        let mut state = self.state();
        let ForgeCredentialUpdate {
            kind,
            host,
            repository_id,
            username,
            secret,
        } = update;
        if kind != ForgeKind::Bitbucket {
            return Err(failure(
                FailureKind::Invalid,
                format!("{} does not take a saved credential", kind.display_name()),
            ));
        }
        let (username, secret) = (username.trim().to_owned(), secret.trim().to_owned());
        if username.is_empty() || secret.is_empty() {
            return Err(failure(
                FailureKind::Invalid,
                "a forge credential needs a username and a secret",
            ));
        }
        let credentials = &mut state.source_control.credentials;
        credentials.retain(|(r, _)| *r != repository_id);
        credentials.push((repository_id, username.clone()));
        state.source_control.writes += 1;
        Ok(ForgeCredentialStatus {
            kind,
            host,
            repository_id,
            is_set: true,
            username: Some(username),
            hint: Some(credential_hint(&secret)),
        })
    }

    /// `forge.clearCredential`.
    ///
    /// # Errors
    ///
    /// Never, but it has the shape of the call.
    pub fn clear_forge_credential_now(
        &self,
        kind: ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<ForgeCredentialStatus> {
        let mut state = self.state();
        state
            .source_control
            .credentials
            .retain(|(r, _)| *r != repository_id);
        state.source_control.writes += 1;
        Ok(ForgeCredentialStatus {
            kind,
            host,
            repository_id,
            is_set: false,
            username: None,
            hint: None,
        })
    }

    /// How many source control writes the demo daemon has answered.
    #[must_use]
    pub fn source_control_writes(&self) -> usize {
        self.state().source_control.writes
    }

    /// How many status reads asked the forge CLIs again.
    #[must_use]
    pub fn source_control_refreshes(&self) -> usize {
        self.state().source_control.refreshes
    }
}
