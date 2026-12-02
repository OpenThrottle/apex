//! MCP server instances, where each is enabled, and which ones a run got (OT plan c95247a4).
//!
//! A run's set is the global set, plus what its repository turns on, minus what it turns off
//! ([`Store::resolve_effective_mcp`]). Secrets are not stored here: an instance's transport keeps
//! only markers with masked hints.

use ot_api::McpRepositoryOverride;
use ot_api::domain::{
    McpAuth, McpField, McpInstance, McpInstanceId, McpName, McpScope, McpTransport, McpValue,
    RepositoryId, RunId, RunMcpServer, UnixMillis, check_allowed_tools, check_auth,
    effective_enabled,
};
use sqlx::SqliteConnection;

use crate::events::{Change, record_change};
use crate::{Store, StoreError};

/// An instance by id or by name, as the store looks it up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpLookup {
    Id(McpInstanceId),
    Name(McpName),
}

impl From<ot_api::McpInstanceRef> for McpLookup {
    fn from(value: ot_api::McpInstanceRef) -> Self {
        match value {
            ot_api::McpInstanceRef::Id(id) => Self::Id(id),
            ot_api::McpInstanceRef::Name(name) => Self::Name(name),
        }
    }
}

/// Where an instance is enabled: the global setting and the repositories that override it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpEnablements {
    pub global: bool,
    pub overrides: Vec<McpRepositoryOverride>,
}

/// What the store needs to create an instance; the service fills it in from a preset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMcpRow {
    pub name: McpName,
    pub preset_key: Option<String>,
    pub transport: McpTransport,
    pub auth: McpAuth,
    pub allowed_tools: Vec<String>,
}

/// A partial update the store applies; `None` keeps a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpRowPatch {
    pub name: Option<McpName>,
    pub transport: Option<McpTransport>,
    pub auth: Option<McpAuth>,
    pub allowed_tools: Option<Vec<String>>,
}

/// An `mcp_instances` row as SQLite returns it.
struct InstanceRow {
    id: String,
    name: String,
    preset_key: Option<String>,
    transport_json: String,
    auth_json: String,
    allowed_tools_json: String,
    builtin: bool,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<InstanceRow> for McpInstance {
    type Error = StoreError;

    fn try_from(row: InstanceRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name.parse().map_err(StoreError::corrupt)?,
            preset_key: row.preset_key,
            transport: serde_json::from_str(&row.transport_json).map_err(StoreError::corrupt)?,
            auth: serde_json::from_str(&row.auth_json).map_err(StoreError::corrupt)?,
            allowed_tools: serde_json::from_str(&row.allowed_tools_json)
                .map_err(StoreError::corrupt)?,
            builtin: row.builtin,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

fn check(
    transport: &McpTransport,
    auth: &McpAuth,
    allowed_tools: &[String],
) -> Result<(), StoreError> {
    transport
        .check()
        .and_then(|()| check_auth(auth, transport))
        .and_then(|()| check_allowed_tools(allowed_tools))
        .map_err(|err| StoreError::Invalid(err.to_string()))
}

/// A unique-name collision as a readable refusal.
fn or_name_taken(err: sqlx::Error, name: &McpName) -> StoreError {
    match &err {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid(format!("an MCP server named {name:?} already exists"))
        }
        _ => StoreError::Database(err),
    }
}

async fn all_in(conn: &mut SqliteConnection) -> Result<Vec<McpInstance>, StoreError> {
    sqlx::query_as!(
        InstanceRow,
        r#"SELECT id, name, preset_key, transport_json, auth_json, allowed_tools_json,
                  builtin AS "builtin: bool", created_at, updated_at
           FROM mcp_instances ORDER BY builtin DESC, name"#
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(McpInstance::try_from)
    .collect()
}

async fn find_in(
    conn: &mut SqliteConnection,
    lookup: &McpLookup,
) -> Result<Option<McpInstance>, StoreError> {
    let (id, name) = match lookup {
        McpLookup::Id(id) => (Some(id.to_string()), None),
        McpLookup::Name(name) => (None, Some(name.as_str().to_owned())),
    };
    sqlx::query_as!(
        InstanceRow,
        r#"SELECT id, name, preset_key, transport_json, auth_json, allowed_tools_json,
                  builtin AS "builtin: bool", created_at, updated_at
           FROM mcp_instances WHERE id = ?1 OR name = ?2"#,
        id,
        name,
    )
    .fetch_optional(conn)
    .await?
    .map(McpInstance::try_from)
    .transpose()
}

async fn get_in(
    conn: &mut SqliteConnection,
    lookup: &McpLookup,
) -> Result<McpInstance, StoreError> {
    find_in(conn, lookup)
        .await?
        .ok_or(StoreError::NotFound("MCP server"))
}

async fn write_instance(
    conn: &mut SqliteConnection,
    instance: &McpInstance,
) -> Result<(), StoreError> {
    let id = instance.id.to_string();
    let name = instance.name.as_str();
    let transport = serde_json::to_string(&instance.transport).map_err(StoreError::corrupt)?;
    let tools = serde_json::to_string(&instance.allowed_tools).map_err(StoreError::corrupt)?;
    let auth = serde_json::to_string(&instance.auth).map_err(StoreError::corrupt)?;
    sqlx::query!(
        "UPDATE mcp_instances
         SET name = ?2, transport_json = ?3, allowed_tools_json = ?4, updated_at = ?5,
             auth_json = ?6
         WHERE id = ?1",
        id,
        name,
        transport,
        tools,
        instance.updated_at.0,
        auth,
    )
    .execute(conn)
    .await
    .map_err(|err| or_name_taken(err, &instance.name))?;
    Ok(())
}

/// Every enablement row: (instance id, repository id or `None` for global, enabled).
async fn enablement_rows(
    conn: &mut SqliteConnection,
) -> Result<Vec<(McpInstanceId, Option<RepositoryId>, bool)>, StoreError> {
    sqlx::query!(
        r#"SELECT instance_id, repository_id, enabled AS "enabled: bool"
           FROM mcp_enablements ORDER BY id"#
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            row.instance_id.parse().map_err(StoreError::corrupt)?,
            row.repository_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            row.enabled,
        ))
    })
    .collect()
}

impl Store {
    /// Every instance, the built-in one first and then by name, each with where it is enabled.
    pub async fn list_mcp_instances(
        &self,
    ) -> Result<Vec<(McpInstance, McpEnablements)>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let instances = all_in(&mut conn).await?;
        let rows = enablement_rows(&mut conn).await?;
        Ok(instances
            .into_iter()
            .map(|instance| {
                let mut enablements = McpEnablements::default();
                for (_, repository, enabled) in rows.iter().filter(|row| row.0 == instance.id) {
                    match repository {
                        None => enablements.global = *enabled,
                        Some(repository_id) => enablements.overrides.push(McpRepositoryOverride {
                            repository_id: *repository_id,
                            enabled: *enabled,
                        }),
                    }
                }
                (instance, enablements)
            })
            .collect())
    }

    /// One instance, by id or name.
    pub async fn get_mcp_instance(
        &self,
        lookup: &McpLookup,
    ) -> Result<Option<McpInstance>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        find_in(&mut conn, lookup).await
    }

    /// Create an instance, optionally on globally, and record a change event. A taken name or an
    /// invalid transport is [`StoreError::Invalid`].
    pub async fn create_mcp_instance(
        &self,
        new: NewMcpRow,
        enable_globally: bool,
    ) -> Result<McpInstance, StoreError> {
        check(&new.transport, &new.auth, &new.allowed_tools)?;
        let now = UnixMillis::now();
        let instance = McpInstance {
            id: McpInstanceId::new_v7(),
            name: new.name,
            preset_key: new.preset_key,
            transport: new.transport,
            auth: new.auth,
            allowed_tools: new.allowed_tools,
            builtin: false,
            created_at: now,
            updated_at: now,
        };
        let id = instance.id.to_string();
        let name = instance.name.as_str();
        let transport = serde_json::to_string(&instance.transport).map_err(StoreError::corrupt)?;
        let tools = serde_json::to_string(&instance.allowed_tools).map_err(StoreError::corrupt)?;
        let auth = serde_json::to_string(&instance.auth).map_err(StoreError::corrupt)?;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO mcp_instances
                 (id, name, preset_key, transport_json, allowed_tools_json, builtin,
                  created_at, updated_at, auth_json)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6, ?7)",
            id,
            name,
            instance.preset_key,
            transport,
            tools,
            now.0,
            auth,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| or_name_taken(err, &instance.name))?;
        if enable_globally {
            set_enabled_in(&mut tx, instance.id, McpScope::Global, Some(true), now).await?;
        }
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(instance)
    }

    /// Apply a patch and record a change event. Returns the instance before and after, so the
    /// caller can delete the secrets of fields the new transport dropped. The built-in instance
    /// cannot be renamed or have its transport changed; its allowed tools can.
    pub async fn update_mcp_instance(
        &self,
        lookup: &McpLookup,
        patch: McpRowPatch,
    ) -> Result<(McpInstance, McpInstance), StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let old = get_in(&mut tx, lookup).await?;
        if old.builtin
            && (patch.name.is_some() || patch.transport.is_some() || patch.auth.is_some())
        {
            return Err(StoreError::Invalid(
                "the built-in OpenThrottle MCP server cannot be renamed or reconfigured".to_owned(),
            ));
        }
        let mut new = old.clone();
        if let Some(name) = patch.name {
            new.name = name;
        }
        if let Some(mut transport) = patch.transport {
            transport.keep_hints_from(&old.transport);
            new.transport = transport;
        }
        if let Some(auth) = patch.auth {
            new.auth = auth;
        }
        if let Some(tools) = patch.allowed_tools {
            new.allowed_tools = tools;
        }
        check(&new.transport, &new.auth, &new.allowed_tools)?;
        new.updated_at = now;
        write_instance(&mut tx, &new).await?;
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok((old, new))
    }

    /// Record a secret field's masked hint after its value was saved (`Some`) or deleted
    /// (`None`), and record a change event. The field must be a secret of the instance.
    pub async fn set_mcp_secret_hint(
        &self,
        lookup: &McpLookup,
        field: &McpField,
        new_hint: Option<String>,
    ) -> Result<McpInstance, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let mut instance = get_in(&mut tx, lookup).await?;
        match instance.transport.field_mut(field) {
            Some(McpValue::Secret { hint, .. }) => *hint = new_hint,
            Some(McpValue::Plain { .. }) => {
                return Err(StoreError::Invalid(format!(
                    "{field} of {} is not a secret",
                    instance.name
                )));
            }
            None => {
                return Err(StoreError::Invalid(format!(
                    "{} has no {field}",
                    instance.name
                )));
            }
        }
        instance.updated_at = now;
        write_instance(&mut tx, &instance).await?;
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(instance)
    }

    /// Change an instance's auth with `change` (OAuth status, tokens' expiry, its own client)
    /// inside one transaction, and record a change event. `change` sees the current auth and
    /// returns `false` to leave it alone (no write, no event). Returns the instance after.
    pub async fn update_mcp_auth(
        &self,
        lookup: &McpLookup,
        change: impl FnOnce(&mut McpAuth) -> Result<bool, StoreError> + Send,
    ) -> Result<McpInstance, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let mut instance = get_in(&mut tx, lookup).await?;
        if !change(&mut instance.auth)? {
            return Ok(instance);
        }
        check(&instance.transport, &instance.auth, &instance.allowed_tools)?;
        instance.updated_at = now;
        write_instance(&mut tx, &instance).await?;
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(instance)
    }

    /// Delete an instance and its enablements, and record a change event. Returns what was
    /// deleted, so the caller can delete its secrets. The built-in instance is refused.
    pub async fn delete_mcp_instance(&self, lookup: &McpLookup) -> Result<McpInstance, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let instance = get_in(&mut tx, lookup).await?;
        if instance.builtin {
            return Err(StoreError::Invalid(
                "the built-in OpenThrottle MCP server cannot be removed; disable it instead"
                    .to_owned(),
            ));
        }
        let id = instance.id.to_string();
        sqlx::query!("DELETE FROM mcp_instances WHERE id = ?1", id)
            .execute(&mut *tx)
            .await?;
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(instance)
    }

    /// Turn an instance on or off for a scope, and record a change event. For a repository,
    /// `None` clears its override so it follows the global setting again; for the global scope
    /// `None` is off. A repository that does not exist is [`StoreError::NotFound`].
    pub async fn set_mcp_enabled(
        &self,
        lookup: &McpLookup,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> Result<McpInstance, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let instance = get_in(&mut tx, lookup).await?;
        set_enabled_in(&mut tx, instance.id, scope, enabled, now).await?;
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(instance)
    }

    /// The instances a run gets: on globally and not turned off by the repository, or turned on
    /// by it. `None` (a checkout no repository is registered for) gets the global set only.
    pub async fn resolve_effective_mcp(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> Result<Vec<McpInstance>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let instances = all_in(&mut conn).await?;
        let rows = enablement_rows(&mut conn).await?;
        Ok(instances
            .into_iter()
            .filter(|instance| {
                let mine = || rows.iter().filter(|row| row.0 == instance.id);
                let global = mine().any(|row| row.1.is_none() && row.2);
                let repository = repository_id.and_then(|repository_id| {
                    mine()
                        .find(|row| row.1 == Some(repository_id))
                        .map(|row| row.2)
                });
                effective_enabled(global, repository)
            })
            .collect())
    }

    /// Record which MCP servers a run got and which enabled ones it was left without.
    pub async fn record_run_mcp_servers(
        &self,
        run_id: RunId,
        servers: &[(String, Option<String>)],
    ) -> Result<(), StoreError> {
        let run = run_id.to_string();
        let mut tx = self.begin().await?;
        for (name, skip_reason) in servers {
            let included = skip_reason.is_none();
            sqlx::query!(
                "INSERT INTO run_mcp_servers (run_id, name, included, skip_reason)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (run_id, name)
                 DO UPDATE SET included = excluded.included, skip_reason = excluded.skip_reason",
                run,
                name,
                included,
                skip_reason,
            )
            .execute(&mut *tx)
            .await
            .map_err(|err| StoreError::or_missing(err, "run"))?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The MCP servers recorded for a run, by name.
    pub async fn run_mcp_servers(&self, run_id: RunId) -> Result<Vec<RunMcpServer>, StoreError> {
        let run = run_id.to_string();
        let mut conn = self.pool.acquire().await?;
        Ok(sqlx::query!(
            r#"SELECT name, included AS "included: bool", skip_reason
               FROM run_mcp_servers WHERE run_id = ?1 ORDER BY name"#,
            run,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| RunMcpServer {
            run_id,
            name: row.name,
            included: row.included,
            skip_reason: row.skip_reason,
        })
        .collect())
    }
}

async fn set_enabled_in(
    conn: &mut SqliteConnection,
    instance: McpInstanceId,
    scope: McpScope,
    enabled: Option<bool>,
    now: UnixMillis,
) -> Result<(), StoreError> {
    let instance = instance.to_string();
    let repository = match scope {
        McpScope::Global => None,
        McpScope::Repository(id) => Some(id.to_string()),
    };
    if let Some(id) = &repository {
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            id
        )
        .fetch_one(&mut *conn)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("repository"));
        }
    }
    match (repository.is_some(), enabled) {
        (true, None) => {
            sqlx::query!(
                "DELETE FROM mcp_enablements WHERE instance_id = ?1 AND repository_id IS ?2",
                instance,
                repository,
            )
            .execute(conn)
            .await?;
        }
        (_, enabled) => {
            let enabled = enabled.unwrap_or(false);
            let updated = sqlx::query!(
                "UPDATE mcp_enablements SET enabled = ?3, updated_at = ?4
                 WHERE instance_id = ?1 AND repository_id IS ?2",
                instance,
                repository,
                enabled,
                now.0,
            )
            .execute(&mut *conn)
            .await?;
            if updated.rows_affected() == 0 {
                sqlx::query!(
                    "INSERT INTO mcp_enablements (instance_id, repository_id, enabled, updated_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    instance,
                    repository,
                    enabled,
                    now.0,
                )
                .execute(conn)
                .await?;
            }
        }
    }
    Ok(())
}
