//! The `settings` table: typed values per scope (`global`, `project:<id>` or a repository id),
//! resolved repository, then the project it follows, then global, then the built-in default.

use std::collections::BTreeMap;

use ot_api::domain::{
    AccessDefaults, AgentDefaults, AgentOff, AgentSwitches, AgentsOff, ChatAccess, ChatId,
    ChatTurn, DefaultAgent, ProjectThreadMode, RepositoryAccessDefault, RepositoryAgentDefault,
    RepositoryAgentsOff, RepositoryId, RepositoryThreadMode, ResolvedSetting, SettingKey,
    SettingSource, SettingsScope, ThreadMode, ThreadModeDefaults, UnixMillis, agents_off_in,
    resolve_setting,
};
use ot_api::{ProjectOverrides, RepositoryOverrides, SettingsOverrides};
use serde_json::Value;
use sqlx::SqliteConnection;

use crate::projects::{project_followed_by, repository_of_chat, require_project};
use crate::{Store, StoreError};

pub(crate) const GLOBAL: &str = "global";
/// In front of a project's id in `settings.scope` and in a settings event's `entity_id`; a
/// repository's id is stored bare.
const PROJECT_PREFIX: &str = "project:";

pub(crate) fn scope_text(scope: SettingsScope) -> String {
    match scope {
        SettingsScope::Global => GLOBAL.to_owned(),
        SettingsScope::Project(id) => format!("{PROJECT_PREFIX}{id}"),
        SettingsScope::Repository(id) => id.to_string(),
    }
}

/// The inverse of [`scope_text`].
pub(crate) fn parse_scope(text: &str) -> Result<SettingsScope, StoreError> {
    if text == GLOBAL {
        return Ok(SettingsScope::Global);
    }
    match text.strip_prefix(PROJECT_PREFIX) {
        Some(id) => id
            .parse()
            .map(SettingsScope::Project)
            .map_err(StoreError::corrupt),
        None => text
            .parse()
            .map(SettingsScope::Repository)
            .map_err(StoreError::corrupt),
    }
}

/// The scopes a value at `scope` may come from, the most specific first: a repository, the
/// project it follows, then global.
pub(crate) async fn layers_of(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
) -> Result<Vec<SettingsScope>, StoreError> {
    let mut layers = vec![scope];
    if let SettingsScope::Repository(id) = scope
        && let Some(project) = project_followed_by(conn, &id.to_string()).await?
    {
        layers.push(SettingsScope::Project(
            project.parse().map_err(StoreError::corrupt)?,
        ));
    }
    if scope != SettingsScope::Global {
        layers.push(SettingsScope::Global);
    }
    Ok(layers)
}

pub(crate) fn parse_value(text: &str) -> Result<Value, StoreError> {
    serde_json::from_str(text).map_err(StoreError::corrupt)
}

/// Refuse a scope whose project or repository does not exist.
pub(crate) async fn ensure_scope(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
) -> Result<(), StoreError> {
    if let SettingsScope::Project(id) = scope {
        require_project(conn, &id.to_string()).await?;
    } else if let SettingsScope::Repository(id) = scope {
        let id = id.to_string();
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            id
        )
        .fetch_one(conn)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("repository"));
        }
    }
    Ok(())
}

pub(crate) async fn value_in(
    conn: &mut SqliteConnection,
    scope: &str,
    key: SettingKey,
) -> Result<Option<Value>, StoreError> {
    let name = key.as_str();
    sqlx::query_scalar!(
        "SELECT value_json FROM settings WHERE scope = ?1 AND key = ?2",
        scope,
        name
    )
    .fetch_optional(conn)
    .await?
    .map(|text| parse_value(&text))
    .transpose()
}

/// The effective value of a key at `scope`, with the layer it came from.
async fn resolve_in(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
    key: SettingKey,
) -> Result<ResolvedSetting, StoreError> {
    let (mut repository, mut project, mut global) = (None, None, None);
    let mut followed = None;
    for layer in layers_of(conn, scope).await? {
        let slot = match layer {
            SettingsScope::Repository(_) => &mut repository,
            SettingsScope::Project(id) => {
                followed = Some(id);
                &mut project
            }
            SettingsScope::Global => &mut global,
        };
        *slot = value_in(conn, &scope_text(layer), key).await?;
    }
    let mut resolved = resolve_setting(key, repository, project, global);
    if matches!(scope, SettingsScope::Repository(_)) {
        resolved.project_id = followed;
    }
    Ok(resolved)
}

/// The effective value of a key for a chat: that of the repository of its first checkout, else
/// the global one.
pub(crate) async fn chat_value_in(
    conn: &mut SqliteConnection,
    chat_id: ChatId,
    key: SettingKey,
) -> Result<Value, StoreError> {
    let scope = match repository_of_chat(conn, chat_id).await? {
        Some(id) => SettingsScope::Repository(id.parse().map_err(StoreError::corrupt)?),
        None => SettingsScope::Global,
    };
    Ok(resolve_in(conn, scope, key).await?.value)
}

/// Store a validated `value` for `key` at `scope`.
pub(crate) async fn put_in(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
    key: SettingKey,
    value: &Value,
) -> Result<(), StoreError> {
    let text = value.to_string();
    let scope_text = scope_text(scope);
    let name = key.as_str();
    let now = UnixMillis::now().0;
    sqlx::query!(
        "INSERT INTO settings (scope, key, value_json, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (scope, key) DO UPDATE
                 SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        scope_text,
        name,
        text,
        now,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Delete what `scope` stores for `key`.
pub(crate) async fn clear_in(
    conn: &mut SqliteConnection,
    scope: SettingsScope,
    key: SettingKey,
) -> Result<(), StoreError> {
    let scope_text = scope_text(scope);
    let name = key.as_str();
    sqlx::query!(
        "DELETE FROM settings WHERE scope = ?1 AND key = ?2",
        scope_text,
        name
    )
    .execute(conn)
    .await?;
    Ok(())
}

impl Store {
    /// The name the user gave this daemon, if they did.
    pub async fn environment_name(&self) -> Result<Option<String>, StoreError> {
        Ok(self
            .get_setting(SettingsScope::Global, SettingKey::EnvironmentName)
            .await?
            .and_then(|value| value.as_str().map(str::to_owned)))
    }

    /// Name this daemon (`None` goes back to the host's name) and tell every subscriber.
    pub async fn set_environment_name(&self, name: Option<&str>) -> Result<(), StoreError> {
        match name {
            Some(name) => {
                self.set_setting(
                    SettingsScope::Global,
                    SettingKey::EnvironmentName,
                    &Value::String(name.to_owned()),
                )
                .await?;
            }
            None => {
                self.clear_setting(SettingsScope::Global, SettingKey::EnvironmentName)
                    .await?;
            }
        }
        let mut tx = self.begin().await?;
        let event = crate::events::record_change(
            &mut tx,
            ot_api::Change::EnvironmentChanged,
            UnixMillis::now(),
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }

    /// The value a scope itself stores for a key (`None` inherits). A project or repository
    /// that does not exist has none.
    pub async fn get_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> Result<Option<Value>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        value_in(&mut conn, &scope_text(scope), key).await
    }

    /// Store an override. The value is validated against the key's type and the scopes it may be
    /// set at first ([`SettingKey::validate_for`]); an invalid one is [`StoreError::Invalid`] and
    /// nothing is written. A project or repository scope must exist. Returns the
    /// stored (normalized) value.
    pub async fn set_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: &Value,
    ) -> Result<Value, StoreError> {
        let value = key
            .validate_for(value, scope)
            .map_err(|err| StoreError::Invalid(err.to_string()))?;
        let mut tx = self.begin().await?;
        ensure_scope(&mut tx, scope).await?;
        put_in(&mut tx, scope, key, &value).await?;
        tx.commit().await?;
        Ok(value)
    }

    /// Delete an override so the key inherits again. Clearing what is not set is not an error.
    pub async fn clear_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        ensure_scope(&mut tx, scope).await?;
        clear_in(&mut tx, scope, key).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Every override a scope stores, by key name.
    pub async fn list_settings(
        &self,
        scope: SettingsScope,
    ) -> Result<Vec<(SettingKey, Value)>, StoreError> {
        let scope_text = scope_text(scope);
        let rows = sqlx::query!(
            "SELECT key, value_json FROM settings WHERE scope = ?1 ORDER BY key",
            scope_text
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let key = SettingKey::parse(&row.key).map_err(StoreError::corrupt)?;
                Ok((key, parse_value(&row.value_json)?))
            })
            .collect()
    }

    /// The effective value of a key for a repository: its own override, else that of the project it
    /// follows, else the global one, else the built-in default, with the layer it came from.
    /// `None` is the global scope.
    pub async fn resolve_setting(
        &self,
        key: SettingKey,
        repository_id: Option<RepositoryId>,
    ) -> Result<ResolvedSetting, StoreError> {
        let scope = repository_id.map_or(SettingsScope::Global, SettingsScope::Repository);
        self.resolve_setting_at(scope, key).await
    }

    /// The effective value of a key at any scope ([`Self::resolve_setting`]): a project's is its
    /// own, else the global one, else the default.
    pub async fn resolve_setting_at(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> Result<ResolvedSetting, StoreError> {
        let mut conn = self.pool.acquire().await?;
        resolve_in(&mut conn, scope, key).await
    }

    /// The effective value of a key for a chat: that of the repository of its first checkout
    /// ([`Self::resolve_setting`]), else the global one.
    pub async fn chat_setting(&self, id: ChatId, key: SettingKey) -> Result<Value, StoreError> {
        let mut conn = self.pool.acquire().await?;
        chat_value_in(&mut conn, id, key).await
    }
}

impl Store {
    /// The global default permission mode and every repository's override of it, its own or that of
    /// the project it follows.
    pub async fn access_defaults(&self) -> Result<AccessDefaults, StoreError> {
        let key = SettingKey::ChatDefaultAccess.as_str();
        let rows = sqlx::query!(
            "SELECT scope, value_json FROM settings WHERE key = ?1 ORDER BY scope",
            key
        )
        .fetch_all(&self.pool)
        .await?;
        let mut defaults = AccessDefaults::default();
        let mut projects = Vec::new();
        for row in rows {
            let value = parse_value(&row.value_json)?;
            let access = value
                .as_str()
                .map(|text| text.parse::<ChatAccess>().map_err(StoreError::corrupt))
                .transpose()?;
            match parse_scope(&row.scope)? {
                SettingsScope::Global => defaults.global = access,
                SettingsScope::Project(id) => projects.push((id, access)),
                SettingsScope::Repository(repository_id) => {
                    defaults.repositories.push(RepositoryAccessDefault {
                        repository_id,
                        access,
                        from_project: false,
                    });
                }
            }
        }
        for (project, access) in projects {
            for repository_id in self.repositories_following(project).await? {
                let has_own = |r: &RepositoryAccessDefault| r.repository_id == repository_id;
                if !defaults.repositories.iter().any(has_own) {
                    defaults.repositories.push(RepositoryAccessDefault {
                        repository_id,
                        access,
                        from_project: true,
                    });
                }
            }
        }
        Ok(defaults)
    }

    /// The global default thread mode and every repository's own, or that of the project it
    /// follows. What the repositories' files say is not the store's to read, so `files` is empty.
    pub async fn thread_mode_defaults(&self) -> Result<ThreadModeDefaults, StoreError> {
        let key = SettingKey::ChatDefaultThreadMode.as_str();
        let rows = sqlx::query!(
            "SELECT scope, value_json FROM settings WHERE key = ?1 ORDER BY scope",
            key
        )
        .fetch_all(&self.pool)
        .await?;
        let mut defaults = ThreadModeDefaults::default();
        let mut projects = Vec::new();
        for row in rows {
            let value = parse_value(&row.value_json)?;
            // A stored `null` is the same as no value.
            let Some(text) = value.as_str() else {
                continue;
            };
            let mode = ThreadMode::parse(text)
                .ok_or_else(|| StoreError::corrupt(format!("thread mode {text:?}")))?;
            match parse_scope(&row.scope)? {
                SettingsScope::Global => defaults.global = Some(mode),
                SettingsScope::Project(id) => projects.push((id, mode)),
                SettingsScope::Repository(repository_id) => {
                    defaults.repositories.push(RepositoryThreadMode {
                        repository_id,
                        mode,
                        from_project: false,
                    });
                }
            }
        }
        for (project_id, mode) in projects {
            defaults
                .projects
                .push(ProjectThreadMode { project_id, mode });
            for repository_id in self.repositories_following(project_id).await? {
                let has_own = |r: &RepositoryThreadMode| r.repository_id == repository_id;
                if !defaults.repositories.iter().any(has_own) {
                    defaults.repositories.push(RepositoryThreadMode {
                        repository_id,
                        mode,
                        from_project: true,
                    });
                }
            }
        }
        Ok(defaults)
    }

    /// Every repository with a default agent for its new threads, its own or that of the project
    /// it follows. A repository's stored `null` leaves it out, whatever its project says.
    pub async fn agent_defaults(&self) -> Result<AgentDefaults, StoreError> {
        let key = SettingKey::ChatDefaultAgent.as_str();
        let rows = sqlx::query!(
            "SELECT scope, value_json FROM settings WHERE key = ?1 ORDER BY scope",
            key
        )
        .fetch_all(&self.pool)
        .await?;
        let mut found: BTreeMap<RepositoryId, (Option<DefaultAgent>, bool)> = BTreeMap::new();
        let mut projects = Vec::new();
        for row in rows {
            let agent = DefaultAgent::from_value(&parse_value(&row.value_json)?);
            match parse_scope(&row.scope)? {
                // Never stored: the key has no global value.
                SettingsScope::Global => {}
                SettingsScope::Project(id) => projects.push((id, agent)),
                SettingsScope::Repository(id) => {
                    found.insert(id, (agent, false));
                }
            }
        }
        for (project, agent) in projects {
            for id in self.repositories_following(project).await? {
                found.entry(id).or_insert_with(|| (agent.clone(), true));
            }
        }
        let repositories = found
            .into_iter()
            .filter_map(|(repository_id, (agent, from_project))| {
                Some(RepositoryAgentDefault {
                    repository_id,
                    agent: agent?,
                    from_project,
                })
            })
            .collect();
        Ok(AgentDefaults { repositories })
    }

    /// The agents that are switched off (`agents.enabled`), globally and in each repository that,
    /// or whose project, switches any.
    pub async fn agents_off(&self) -> Result<AgentsOff, StoreError> {
        let key = SettingKey::AgentsEnabled.as_str();
        let rows = sqlx::query!(
            "SELECT scope, value_json FROM settings WHERE key = ?1 ORDER BY scope",
            key
        )
        .fetch_all(&self.pool)
        .await?;
        let mut global = AgentSwitches::default();
        let mut projects = Vec::new();
        let mut found: BTreeMap<RepositoryId, (AgentSwitches, Option<usize>)> = BTreeMap::new();
        for row in rows {
            let switches = AgentSwitches::from_value(&parse_value(&row.value_json)?);
            match parse_scope(&row.scope)? {
                SettingsScope::Global => global = switches,
                SettingsScope::Project(id) => projects.push((id, switches)),
                SettingsScope::Repository(id) => {
                    found.insert(id, (switches, None));
                }
            }
        }
        let mut names = Vec::with_capacity(projects.len());
        for (at, (id, _)) in projects.iter().enumerate() {
            for repository in self.repositories_following(*id).await? {
                found.entry(repository).or_default().1 = Some(at);
            }
            names.push(self.get_project(*id).await?.map(|found| found.project.name));
        }
        let all = (SettingSource::Global, None, &global);
        let mut repositories = Vec::with_capacity(found.len());
        for (repository_id, (own, project)) in &found {
            let name = self.get_repository(*repository_id).await?.map(|r| r.name);
            let mut layers = vec![(SettingSource::Repository, name.as_deref(), own)];
            if let Some(at) = *project {
                layers.push((
                    SettingSource::Project,
                    names[at].as_deref(),
                    &projects[at].1,
                ));
            }
            layers.push(all);
            repositories.push(RepositoryAgentsOff {
                repository_id: *repository_id,
                off: agents_off_in(&layers),
            });
        }
        Ok(AgentsOff {
            global: agents_off_in(&[all]),
            repositories,
        })
    }

    /// Why `driver` may not run in `repositories`, all of which the work touches; `None` when it
    /// may.
    pub async fn agent_off(
        &self,
        driver: &str,
        repositories: &[RepositoryId],
    ) -> Result<Option<AgentOff>, StoreError> {
        Ok(self.agents_off().await?.of(repositories, driver).cloned())
    }

    /// [`Self::agent_off`] for a turn about to start: its targets, the worktree it asks for and the
    /// repositories that join its thread with it.
    pub async fn turn_agent_off(
        &self,
        turn: &ChatTurn,
        driver: &str,
    ) -> Result<Option<AgentOff>, StoreError> {
        let off = self.agents_off().await?;
        if off == AgentsOff::default() {
            return Ok(None);
        }
        let mut repositories = Vec::new();
        for target in &turn.targets {
            if let Some(checkout) = self.get_checkout(*target).await? {
                repositories.push(checkout.repository_id);
            }
        }
        if let Some(request) = self.chat_turn_worktree(turn.id).await? {
            repositories.push(request.repository_id);
            let more = request.additional_repositories.iter();
            repositories.extend(more.map(|repository| repository.repository_id));
        }
        let pending = self.chat_pending_repositories(turn.chat_id).await?;
        repositories.extend(pending.iter().map(|repository| repository.repository_id));
        Ok(off.of(&repositories, driver).cloned())
    }

    /// Every project and every repository that stores something of its own: its overridden
    /// `settings` keys (in [`SettingKey::ALL`] order) and whether its worktree row sets any field.
    /// Those that store nothing are left out; each list is ordered by id.
    pub async fn settings_overrides(&self) -> Result<SettingsOverrides, StoreError> {
        let mut by_scope: BTreeMap<String, (Vec<SettingKey>, bool)> = BTreeMap::new();
        let rows = sqlx::query!(
            "SELECT scope, key FROM settings WHERE scope <> ?1 ORDER BY scope",
            GLOBAL
        )
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let key = SettingKey::parse(&row.key).map_err(StoreError::corrupt)?;
            by_scope.entry(row.scope).or_default().0.push(key);
        }
        for scope in self.worktree_override_scopes().await? {
            by_scope.entry(scope_text(scope)).or_default().1 = true;
        }
        let mut overrides = SettingsOverrides::default();
        for (scope, (mut keys, worktrees)) in by_scope {
            keys.sort_by_key(|key| SettingKey::ALL.iter().position(|k| k == key));
            match parse_scope(&scope)? {
                // Left out by both reads.
                SettingsScope::Global => {}
                SettingsScope::Project(project_id) => overrides.projects.push(ProjectOverrides {
                    project_id,
                    keys,
                    worktrees,
                }),
                SettingsScope::Repository(repository_id) => {
                    overrides.repositories.push(RepositoryOverrides {
                        repository_id,
                        keys,
                        worktrees,
                    });
                }
            }
        }
        Ok(overrides)
    }
}
