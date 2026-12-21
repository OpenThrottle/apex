//! The demo daemon's source control settings: typed settings per scope (the same validation and
//! inheritance as the real daemon), pretend forge CLIs, and Bitbucket's saved login.

use std::collections::BTreeMap;

use ot_client::domain::{
    AccessDefaults, ChatAccess, ForgeKind, RepositoryAccessDefault, RepositoryId, SettingKey,
    SettingSource, SettingsScope, WorktreeOverrides, host_mappings, mask_secret, resolve_setting,
};
use ot_client::{
    ForgeAuth, ForgeCredentialStatus, ForgeCredentialUpdate, ForgeRow, RepositoryOverrides,
    Resolved, SettingEntry, SourceControlStatus, VcsRow, VcsState,
};
use serde_json::Value;

use super::{MemoryDaemon, State};
use crate::client::{ClientFailure, FailureKind, Fallible};

/// What the demo daemon holds of source control settings.
#[derive(Debug, Default)]
pub(super) struct SourceControlState {
    global: BTreeMap<SettingKey, Value>,
    repositories: Vec<(RepositoryId, BTreeMap<SettingKey, Value>)>,
    /// Saved forge logins: the repository (none for the host's) and the username.
    credentials: Vec<(Option<RepositoryId>, String)>,
    /// How many `status` calls asked for a refresh.
    refreshes: usize,
    /// How many writes (`settings.set`, `.clear`, credentials) were answered.
    writes: usize,
}

fn failure(kind: FailureKind, message: impl Into<String>) -> ClientFailure {
    ClientFailure::new(kind, message)
}

fn check_scope(state: &State, scope: SettingsScope) -> Fallible<()> {
    match scope {
        SettingsScope::Repository(id) if !state.repositories.iter().any(|r| r.id == id) => Err(
            failure(FailureKind::NotFound, format!("no repository {id}")),
        ),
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
        let (enabled, _) = self.resolve(enabled_key(kind), None);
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

    fn row(&mut self, id: RepositoryId) -> &mut BTreeMap<SettingKey, Value> {
        let index = match self.repositories.iter().position(|(r, _)| *r == id) {
            Some(index) => index,
            None => {
                self.repositories.push((id, BTreeMap::new()));
                self.repositories.len() - 1
            }
        };
        &mut self.repositories[index].1
    }

    pub(super) fn resolve(
        &self,
        key: SettingKey,
        repository: Option<RepositoryId>,
    ) -> (Value, SettingSource) {
        let own = repository.and_then(|id| {
            self.repositories
                .iter()
                .find(|(r, _)| *r == id)
                .and_then(|(_, row)| row.get(&key).cloned())
        });
        let resolved = resolve_setting(key, own, self.global.get(&key).cloned());
        (resolved.value, resolved.source)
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

impl MemoryDaemon {
    /// `sourceControl.status` as the demo daemon answers it: `gh` installed and signed in,
    /// `glab` installed but not, the rest missing.
    ///
    /// # Errors
    ///
    /// `NotFound` for a repository that does not exist.
    pub fn source_control_status_now(
        &self,
        repository: Option<RepositoryId>,
        refresh: bool,
    ) -> Fallible<SourceControlStatus> {
        let mut state = self.state();
        let scope = repository.map_or(SettingsScope::Global, SettingsScope::Repository);
        check_scope(&state, scope)?;
        if refresh {
            state.source_control.refreshes += 1;
        }
        let sc = &state.source_control;
        let text = |key| {
            let (value, source) = sc.resolve(key, repository);
            (value.as_str().map(str::to_owned), source)
        };
        let flag = |key| {
            let (value, source) = sc.resolve(key, repository);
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
                let (enabled, source) = sc.resolve(enabled_key(kind), repository);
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
                            .any(|(r, _)| r.is_none() || *r == repository),
                    enabled: Resolved {
                        value: enabled.as_bool().unwrap_or(true),
                        source,
                    },
                }
            })
            .collect();
        let (hosts, hosts_source) = sc.resolve(SettingKey::ForgeHostMappings, repository);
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
            base_branch: Resolved {
                value: base,
                source: base_source,
            },
        })
    }

    fn entry(state: &State, scope: SettingsScope, key: SettingKey) -> SettingEntry {
        let stored = match scope {
            SettingsScope::Global => state.source_control.global.get(&key).cloned(),
            SettingsScope::Repository(id) => state
                .source_control
                .repositories
                .iter()
                .find(|(r, _)| *r == id)
                .and_then(|(_, row)| row.get(&key).cloned()),
        };
        SettingEntry {
            scope,
            key,
            is_set: stored.is_some(),
            value: stored.unwrap_or_else(|| key.default_value()),
        }
    }

    /// `chat.accessDefaults` as the demo daemon answers it.
    #[must_use]
    pub fn access_defaults_now(&self) -> AccessDefaults {
        let state = self.state();
        let key = SettingKey::ChatDefaultAccess;
        let mode = |value: &Value| value.as_str().and_then(|v| v.parse::<ChatAccess>().ok());
        AccessDefaults {
            global: state.source_control.global.get(&key).and_then(mode),
            repositories: state
                .source_control
                .repositories
                .iter()
                .filter_map(|(repository_id, row)| {
                    Some(RepositoryAccessDefault {
                        repository_id: *repository_id,
                        access: mode(row.get(&key)?),
                    })
                })
                .collect(),
        }
    }

    /// `settings.get` as the demo daemon answers it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown repository.
    pub fn get_setting_now(&self, scope: SettingsScope, key: SettingKey) -> Fallible<SettingEntry> {
        let state = self.state();
        check_scope(&state, scope)?;
        Ok(Self::entry(&state, scope, key))
    }

    /// `settings.set` as the demo daemon answers it, with the real validation.
    ///
    /// # Errors
    ///
    /// `Invalid` for a value the key refuses, `NotFound` for an unknown repository.
    pub fn set_setting_now(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: &Value,
    ) -> Fallible<SettingEntry> {
        let mut state = self.state();
        check_scope(&state, scope)?;
        let value = key
            .validate_for(value, scope == SettingsScope::Global)
            .map_err(|err| failure(FailureKind::Invalid, err.to_string()))?;
        match scope {
            SettingsScope::Global => {
                state.source_control.global.insert(key, value);
            }
            SettingsScope::Repository(id) => {
                state.source_control.row(id).insert(key, value);
            }
        }
        state.source_control.writes += 1;
        Ok(Self::entry(&state, scope, key))
    }

    /// `settings.overrides` as the demo daemon answers it: each repository that stores a setting
    /// or a worktree field of its own, by id.
    pub fn repository_overrides_now(&self) -> Vec<RepositoryOverrides> {
        let state = self.state();
        let mut by_repository: BTreeMap<RepositoryId, (Vec<SettingKey>, bool)> = BTreeMap::new();
        for (id, row) in &state.source_control.repositories {
            if !row.is_empty() {
                let mut keys: Vec<_> = row.keys().copied().collect();
                keys.sort_by_key(|key| SettingKey::ALL.iter().position(|k| k == key));
                by_repository.entry(*id).or_default().0 = keys;
            }
        }
        for (id, stored) in &state.worktree_repositories {
            if *stored != WorktreeOverrides::default() {
                by_repository.entry(*id).or_default().1 = true;
            }
        }
        by_repository
            .into_iter()
            .map(|(repository_id, (keys, worktrees))| RepositoryOverrides {
                repository_id,
                keys,
                worktrees,
            })
            .collect()
    }

    /// `settings.clear` as the demo daemon answers it.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown repository.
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
                state.source_control.row(id).remove(&key);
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
            hint: Some(mask_secret(&secret)),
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
