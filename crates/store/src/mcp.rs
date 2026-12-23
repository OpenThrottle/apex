//! MCP server instances, where each is enabled, and which ones a run got (OT plan c95247a4).
//!
//! A run's set is the global set, plus what its repository turns on, minus what it turns off
//! ([`Store::resolve_effective_mcp`]). Secrets are not stored here: an instance's transport keeps
//! only markers with masked hints.

use ot_api::domain::{
    McpAuth, McpField, McpInstance, McpInstanceId, McpName, McpScope, McpTransport, McpValue,
    RepositoryId, RunId, RunMcpServer, UnixMillis, check_allowed_tools, check_auth,
    effective_enabled, same_origin,
};
use ot_api::{McpRepositoryOverride, McpRepositoryTransport};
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
    /// Repositories that run it with their own transport (OT plan 01a23a7f).
    pub transports: Vec<McpRepositoryTransport>,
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

/// One import from a repository's MCP config file (OT plan 01a23052).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpImportRecord {
    pub repository_id: RepositoryId,
    /// Relative to the checkout's root, e.g. `.mcp.json`.
    pub source_path: String,
    /// Lower-case hex sha256 of the file as it was imported.
    pub sha256: String,
    pub imported_at: UnixMillis,
    /// The instances the import created.
    pub instance_names: Vec<String>,
}

/// An instance to create by import: its id is chosen beforehand, so its secrets can be saved
/// under it before the row exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpImportRow {
    pub id: McpInstanceId,
    pub source_path: String,
    pub row: NewMcpRow,
}

/// One set of copies to merge: the instance kept and the copies removed into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpMerge {
    pub keep: McpInstanceId,
    pub remove: Vec<McpInstanceId>,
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

/// Whether `transport` may replace `instance`'s own for a repository.
fn check_repository_transport(
    instance: &McpInstance,
    transport: &McpTransport,
) -> Result<(), StoreError> {
    let refuse = |why: String| Err(StoreError::Invalid(why));
    if instance.builtin {
        return refuse(
            "the built-in OpenThrottle MCP server cannot run differently for a repository"
                .to_owned(),
        );
    }
    if instance.auth.oauth().is_some() {
        let (McpTransport::Http { url: own, .. }, McpTransport::Http { url, .. }) =
            (&instance.transport, transport)
        else {
            return refuse(format!(
                "{} signs in with OAuth, so a repository can only point it at another URL",
                instance.name
            ));
        };
        // The run sends the instance's access token to this URL: keep it on the origin it was
        // issued for, so an override cannot hand the token to another host.
        if !same_origin(own, url) {
            return refuse(format!(
                "{} signs in with OAuth to {own}, so a repository can only point it at a URL on \
                 the same origin (scheme, host and port), not {url}",
                instance.name
            ));
        }
    }
    let own: Vec<McpField> = instance
        .transport
        .fields()
        .into_iter()
        .filter(|(_, value)| value.is_secret())
        .map(|(field, _)| field)
        .collect();
    if let Some((field, _)) = transport
        .fields()
        .into_iter()
        .find(|(field, value)| value.is_secret() && !own.contains(field))
    {
        return refuse(format!(
            "{field} is not a secret of {}: add it to the server first, or use a ${{NAME}} reference",
            instance.name
        ));
    }
    check(transport, &instance.auth, &instance.allowed_tools)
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

/// Every repository transport row: (instance id, repository, transport).
async fn transport_rows(
    conn: &mut SqliteConnection,
) -> Result<Vec<(McpInstanceId, McpRepositoryTransport)>, StoreError> {
    sqlx::query!(
        "SELECT instance_id, repository_id, transport_json FROM mcp_repository_transports
         ORDER BY instance_id, repository_id"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            row.instance_id.parse().map_err(StoreError::corrupt)?,
            McpRepositoryTransport {
                repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
                transport: serde_json::from_str(&row.transport_json)
                    .map_err(StoreError::corrupt)?,
            },
        ))
    })
    .collect()
}

/// `transport` as it runs in place of `instance`'s own: every secret field carries the hint saved
/// for the instance's same field, so it resolves to the same stored value.
fn with_instance_hints(instance: &McpInstance, transport: &McpTransport) -> McpTransport {
    let mut transport = transport.clone();
    transport.keep_hints_from(&instance.transport);
    transport
}

/// How an instance runs in a repository with its own transport (OT plan 01a23a7f): the
/// repository's command and arguments, or its URL, with the instance's environment or headers as
/// they are now, so a later change to the instance reaches the repository too. An override of the
/// other kind runs as saved; one an OAuth instance can no longer use (it is not HTTP, or its URL is
/// on another origin than the instance's) is ignored.
fn effective_transport(instance: &McpInstance, own: &McpTransport) -> Option<McpTransport> {
    match (&instance.transport, own) {
        (McpTransport::Stdio { env, .. }, McpTransport::Stdio { command, args, .. }) => {
            Some(McpTransport::Stdio {
                command: command.clone(),
                args: args.clone(),
                env: env.clone(),
            })
        }
        // An OAuth instance's token goes only to its own origin: an override saved before that
        // rule, or left behind when the instance moved, is ignored.
        (McpTransport::Http { url: own, .. }, McpTransport::Http { url, .. })
            if instance.auth.oauth().is_some() && !same_origin(own, url) =>
        {
            None
        }
        (McpTransport::Http { headers, .. }, McpTransport::Http { url, .. }) => {
            Some(McpTransport::Http {
                url: url.clone(),
                headers: headers.clone(),
            })
        }
        _ if instance.auth.oauth().is_some() => None,
        _ => Some(with_instance_hints(instance, own)),
    }
}

impl Store {
    /// Every instance, the built-in one first and then by name, each with where it is enabled.
    pub async fn list_mcp_instances(
        &self,
    ) -> Result<Vec<(McpInstance, McpEnablements)>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let instances = all_in(&mut conn).await?;
        let rows = enablement_rows(&mut conn).await?;
        let transports = transport_rows(&mut conn).await?;
        Ok(instances
            .into_iter()
            .map(|instance| {
                let mut enablements = McpEnablements {
                    transports: transports
                        .iter()
                        .filter(|(id, _)| *id == instance.id)
                        .map(|(_, transport)| McpRepositoryTransport {
                            repository_id: transport.repository_id,
                            transport: with_instance_hints(&instance, &transport.transport),
                        })
                        .collect(),
                    ..McpEnablements::default()
                };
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

    /// Create an instance, optionally on globally or for one repository, and record a change
    /// event. A taken name or an
    /// invalid transport is [`StoreError::Invalid`].
    pub async fn create_mcp_instance(
        &self,
        new: NewMcpRow,
        enable_globally: bool,
        enable_for_repository: Option<RepositoryId>,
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
        let mut tx = self.begin().await?;
        insert_in(&mut tx, &instance).await?;
        if enable_globally {
            set_enabled_in(&mut tx, instance.id, McpScope::Global, Some(true), now).await?;
        }
        if let Some(repository_id) = enable_for_repository {
            let scope = McpScope::Repository(repository_id);
            set_enabled_in(&mut tx, instance.id, scope, Some(true), now).await?;
        }
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(instance)
    }

    /// Create imported instances, each enabled for `repository_id` only (never globally), and
    /// record one import per file in `files` (path and sha256), in one transaction with one change
    /// event. A taken name or a missing repository fails the whole import.
    pub async fn import_mcp_instances(
        &self,
        repository_id: RepositoryId,
        rows: Vec<McpImportRow>,
        files: &[(String, String)],
    ) -> Result<Vec<McpInstance>, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let mut created = Vec::with_capacity(rows.len());
        for import in rows {
            let new = import.row;
            check(&new.transport, &new.auth, &new.allowed_tools)?;
            let instance = McpInstance {
                id: import.id,
                name: new.name,
                preset_key: new.preset_key,
                transport: new.transport,
                auth: new.auth,
                allowed_tools: new.allowed_tools,
                builtin: false,
                created_at: now,
                updated_at: now,
            };
            insert_in(&mut tx, &instance).await?;
            set_enabled_in(
                &mut tx,
                instance.id,
                McpScope::Repository(repository_id),
                Some(true),
                now,
            )
            .await?;
            created.push((import.source_path, instance));
        }
        for (path, sha256) in files {
            let names: Vec<&str> = created
                .iter()
                .filter(|(source, _)| source == path)
                .map(|(_, instance)| instance.name.as_str())
                .collect();
            record_import_in(&mut tx, repository_id, path, sha256, &names, now).await?;
        }
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(created.into_iter().map(|(_, instance)| instance).collect())
    }

    /// Record that `instance_names` were imported from a repository's file with this digest.
    pub async fn record_mcp_import(
        &self,
        repository_id: RepositoryId,
        source_path: &str,
        sha256: &str,
        instance_names: &[&str],
    ) -> Result<McpImportRecord, StoreError> {
        let now = UnixMillis::now();
        let mut conn = self.pool.acquire().await?;
        record_import_in(
            &mut conn,
            repository_id,
            source_path,
            sha256,
            instance_names,
            now,
        )
        .await?;
        Ok(McpImportRecord {
            repository_id,
            source_path: source_path.to_owned(),
            sha256: sha256.to_owned(),
            imported_at: now,
            instance_names: instance_names.iter().map(|n| (*n).to_owned()).collect(),
        })
    }

    /// The latest import from each of a repository's files, by path.
    pub async fn latest_mcp_imports(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Vec<McpImportRecord>, StoreError> {
        let repository = repository_id.to_string();
        let mut conn = self.pool.acquire().await?;
        sqlx::query!(
            r#"SELECT source_path, sha256, imported_at, instance_names_json
               FROM mcp_imports AS i
               WHERE repository_id = ?1
                 AND id = (SELECT id FROM mcp_imports
                           WHERE repository_id = i.repository_id
                             AND source_path = i.source_path
                           ORDER BY imported_at DESC, id DESC LIMIT 1)
               ORDER BY source_path"#,
            repository,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|row| {
            Ok(McpImportRecord {
                repository_id,
                source_path: row.source_path,
                sha256: row.sha256,
                imported_at: UnixMillis(row.imported_at),
                instance_names: serde_json::from_str(&row.instance_names_json)
                    .map_err(StoreError::corrupt)?,
            })
        })
        .collect()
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

    /// Merge sets of copies in one transaction (OT plan 01a29ee7). For each set a repository's On
    /// override on any copy, and a global On, carry over to the kept instance; then the copies
    /// go, with their enablements and repository transports (cascading), and the names in the
    /// import records that listed a copy now list the kept instance. Returns the removed
    /// instances, so the caller can delete their secrets once this has committed. A missing or
    /// built-in instance fails the whole merge.
    pub async fn merge_mcp_copies(
        &self,
        merges: &[McpMerge],
    ) -> Result<Vec<McpInstance>, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let mut removed = Vec::new();
        for merge in merges {
            let kept = get_in(&mut tx, &McpLookup::Id(merge.keep)).await?;
            let rows = enablement_rows(&mut tx).await?;
            let mut copies = Vec::with_capacity(merge.remove.len());
            for id in &merge.remove {
                let copy = get_in(&mut tx, &McpLookup::Id(*id)).await?;
                if copy.builtin || copy.id == kept.id {
                    return Err(StoreError::Invalid(format!(
                        "{} cannot be merged away",
                        copy.name
                    )));
                }
                copies.push(copy);
            }
            let on = |row: &(McpInstanceId, Option<RepositoryId>, bool)| {
                row.2 && (row.0 == kept.id || merge.remove.contains(&row.0))
            };
            if rows.iter().any(|row| row.1.is_none() && on(row)) {
                set_enabled_in(&mut tx, kept.id, McpScope::Global, Some(true), now).await?;
            }
            for row in rows.iter().filter(|row| on(row)) {
                if let Some(repository_id) = row.1 {
                    let scope = McpScope::Repository(repository_id);
                    set_enabled_in(&mut tx, kept.id, scope, Some(true), now).await?;
                }
            }
            let names: Vec<&str> = copies.iter().map(|copy| copy.name.as_str()).collect();
            for copy in &copies {
                let id = copy.id.to_string();
                sqlx::query!("DELETE FROM mcp_instances WHERE id = ?1", id)
                    .execute(&mut *tx)
                    .await?;
            }
            rename_in_imports(&mut tx, &names, kept.name.as_str()).await?;
            removed.extend(copies);
        }
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(removed)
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
    /// by it. `None` (a checkout no repository is registered for) gets the global set only. Then,
    /// global → repository (OT plan 01a23a7f), each one the repository gives its own transport
    /// runs with that transport.
    pub async fn resolve_effective_mcp(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> Result<Vec<McpInstance>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let instances = all_in(&mut conn).await?;
        let rows = enablement_rows(&mut conn).await?;
        let transports = match repository_id {
            Some(id) => transport_rows(&mut conn)
                .await?
                .into_iter()
                .filter(|(_, transport)| transport.repository_id == id)
                .collect(),
            None => Vec::new(),
        };
        Ok(instances
            .into_iter()
            .map(|mut instance| {
                if let Some(transport) = transports
                    .iter()
                    .find(|(id, _)| *id == instance.id)
                    .and_then(|(_, own)| effective_transport(&instance, &own.transport))
                {
                    instance.transport = transport;
                }
                instance
            })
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

    /// Give an instance its own transport for one repository, or with `None` drop that override,
    /// and record a change event (OT plan 01a23a7f). The built-in instance cannot be overridden;
    /// an OAuth instance stays HTTP; the transport may keep the instance's secret fields (their
    /// saved values are used) but add none. A missing repository is [`StoreError::NotFound`].
    pub async fn set_mcp_repository_transport(
        &self,
        lookup: &McpLookup,
        repository_id: RepositoryId,
        transport: Option<McpTransport>,
    ) -> Result<McpInstance, StoreError> {
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let instance = get_in(&mut tx, lookup).await?;
        let instance_id = instance.id.to_string();
        let repository = repository_id.to_string();
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            repository
        )
        .fetch_one(&mut *tx)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("repository"));
        }
        match transport {
            None => {
                sqlx::query!(
                    "DELETE FROM mcp_repository_transports
                     WHERE instance_id = ?1 AND repository_id = ?2",
                    instance_id,
                    repository,
                )
                .execute(&mut *tx)
                .await?;
            }
            Some(transport) => {
                check_repository_transport(&instance, &transport)?;
                let json = serde_json::to_string(&transport).map_err(StoreError::corrupt)?;
                sqlx::query!(
                    "INSERT INTO mcp_repository_transports
                         (instance_id, repository_id, transport_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT (instance_id, repository_id)
                     DO UPDATE SET transport_json = excluded.transport_json,
                                   updated_at = excluded.updated_at",
                    instance_id,
                    repository,
                    json,
                    now.0,
                )
                .execute(&mut *tx)
                .await?;
            }
        }
        let event = record_change(&mut tx, Change::McpServersChanged, now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(instance)
    }

    /// The names of the instances `repository_id` gives its own transport, for a run's record.
    pub async fn mcp_repository_transport_names(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Vec<String>, StoreError> {
        let repository = repository_id.to_string();
        let mut conn = self.pool.acquire().await?;
        Ok(sqlx::query_scalar!(
            "SELECT i.name FROM mcp_repository_transports t
             JOIN mcp_instances i ON i.id = t.instance_id
             WHERE t.repository_id = ?1 ORDER BY i.name",
            repository,
        )
        .fetch_all(&mut *conn)
        .await?)
    }

    /// Record which MCP servers a run got and which enabled ones it was left without.
    /// `repository_transports` names the servers that ran with their repository's own transport
    /// (OT plan 01a23a7f).
    pub async fn record_run_mcp_servers(
        &self,
        run_id: RunId,
        servers: &[(String, Option<String>)],
        repository_transports: &[String],
    ) -> Result<(), StoreError> {
        self.record_run_mcp_servers_with_sites(run_id, servers, repository_transports, None)
            .await
    }

    /// [`record_run_mcp_servers`](Self::record_run_mcp_servers), noting in the same write the
    /// sites one of them was held to: `held` is that server's name and its hosts.
    pub async fn record_run_mcp_servers_with_sites(
        &self,
        run_id: RunId,
        servers: &[(String, Option<String>)],
        repository_transports: &[String],
        held: Option<(&str, &[String])>,
    ) -> Result<(), StoreError> {
        let run = run_id.to_string();
        let mut tx = self.begin().await?;
        for (name, skip_reason) in servers {
            let included = skip_reason.is_none();
            let scope = if repository_transports.contains(name) {
                "repository"
            } else {
                "global"
            };
            let sites = held
                .filter(|(holder, _)| included && *holder == name.as_str())
                .map(|(_, sites)| sites.join("\n"));
            sqlx::query!(
                "INSERT INTO run_mcp_servers
                     (run_id, name, included, skip_reason, transport_scope, sites)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (run_id, name)
                 DO UPDATE SET included = excluded.included, skip_reason = excluded.skip_reason,
                               transport_scope = excluded.transport_scope,
                               sites = excluded.sites",
                run,
                name,
                included,
                skip_reason,
                scope,
                sites,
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
            r#"SELECT name, included AS "included: bool", skip_reason, transport_scope, sites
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
            repository_transport: row.transport_scope == "repository",
            sites: row
                .sites
                .map(|sites| sites.lines().map(str::to_owned).collect())
                .unwrap_or_default(),
        })
        .collect())
    }
}

async fn insert_in(conn: &mut SqliteConnection, instance: &McpInstance) -> Result<(), StoreError> {
    let id = instance.id.to_string();
    let name = instance.name.as_str();
    let transport = serde_json::to_string(&instance.transport).map_err(StoreError::corrupt)?;
    let tools = serde_json::to_string(&instance.allowed_tools).map_err(StoreError::corrupt)?;
    let auth = serde_json::to_string(&instance.auth).map_err(StoreError::corrupt)?;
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
        instance.created_at.0,
        auth,
    )
    .execute(conn)
    .await
    .map_err(|err| or_name_taken(err, &instance.name))?;
    Ok(())
}

/// In every import record, replace each of `old` with `kept`, once.
async fn rename_in_imports(
    conn: &mut SqliteConnection,
    old: &[&str],
    kept: &str,
) -> Result<(), StoreError> {
    let rows = sqlx::query!("SELECT id, instance_names_json FROM mcp_imports")
        .fetch_all(&mut *conn)
        .await?;
    for row in rows {
        let names: Vec<String> =
            serde_json::from_str(&row.instance_names_json).map_err(StoreError::corrupt)?;
        if !names.iter().any(|name| old.contains(&name.as_str())) {
            continue;
        }
        let mut merged: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            let name = if old.contains(&name.as_str()) {
                kept.to_owned()
            } else {
                name
            };
            if !merged.contains(&name) {
                merged.push(name);
            }
        }
        let json = serde_json::to_string(&merged).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "UPDATE mcp_imports SET instance_names_json = ?2 WHERE id = ?1",
            row.id,
            json,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn record_import_in(
    conn: &mut SqliteConnection,
    repository_id: RepositoryId,
    source_path: &str,
    sha256: &str,
    instance_names: &[&str],
    now: UnixMillis,
) -> Result<(), StoreError> {
    if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(StoreError::Invalid(format!(
            "{sha256:?} is not a sha256 digest"
        )));
    }
    let repository = repository_id.to_string();
    let names = serde_json::to_string(instance_names).map_err(StoreError::corrupt)?;
    sqlx::query!(
        "INSERT INTO mcp_imports
             (repository_id, source_path, sha256, imported_at, instance_names_json)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        repository,
        source_path,
        sha256,
        now.0,
        names,
    )
    .execute(conn)
    .await
    .map_err(|err| StoreError::or_missing(err, "repository"))?;
    Ok(())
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
