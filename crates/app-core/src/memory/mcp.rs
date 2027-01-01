//! The demo daemon's MCP servers (OT plan c95247a4): the built-in OpenThrottle instance, a few
//! seeded ones, and the `mcp.*` methods with the checks the real daemon makes (a slug name, a taken
//! name, a valid transport, the built-in instance being disable-only). Secret values are dropped
//! after a hint is made from them, as the real daemon keeps them in the Keychain.

use std::collections::BTreeMap;
use std::str::FromStr;

use ot_client::domain::secret_reference::credential_hint;
use ot_client::domain::{
    BUILTIN_MCP_NAME, McpAuth, McpField, McpImportSource, McpInstance, McpInstanceId, McpName,
    McpOAuth, McpOAuthStatus, McpOwnClient, McpPreset, McpRuntime, McpScope, McpTransport,
    McpValue, RepositoryId, UnixMillis, check_allowed_tools, check_auth, default_allowed_tools,
    group_mcp_servers, mcp_preset, mcp_presets, parse_mcp_file, same_server, transport_env_refs,
    unique_name,
};
use ot_client::domain::{SkillName, SkillRepositoryOverride, SkillScope, SkillVisibility};
use ot_client::{
    Change, McpCatalogEntry, McpImportCandidateState, McpImportFileState, McpImportPick,
    McpImportScan, McpImported, McpInstancePatch, McpInstanceRef, McpInstanceState,
    McpOAuthStarted, McpRepositoryOverride, McpRepositoryTransport, McpSecretSaved, NewMcpInstance,
};

use super::MemoryDaemon;
use crate::client::{ClientFailure, FailureKind, Fallible};

#[derive(Debug)]
struct Entry {
    instance: McpInstance,
    enabled: bool,
    overrides: Vec<(RepositoryId, bool)>,
    /// Repositories that run it with their own transport (OT plan 01a23a7f).
    transports: Vec<(RepositoryId, McpTransport)>,
}

/// What the demo daemon holds of MCP servers.
#[derive(Debug)]
pub(super) struct McpState {
    entries: Vec<Entry>,
    /// Runtimes the pretend machine lacks.
    missing: Vec<McpRuntime>,
    /// Each repository's pretend `.mcp.json` (OT plan 01a23052); [`DEMO_MCP_JSON`] when unset.
    files: BTreeMap<RepositoryId, String>,
    /// The file's text at each repository's last import, standing in for its digest.
    imported: BTreeMap<RepositoryId, (String, UnixMillis)>,
    /// Hidden skills and their repository overrides (OT plan 01a23a7f), by name.
    skills: Vec<SkillVisibility>,
}

/// The `.mcp.json` every demo repository has until a test sets another. Its token is a
/// placeholder, never a real credential.
pub(super) const DEMO_MCP_JSON: &str = r#"{
  "mcpServers": {
    "linear": { "type": "http", "url": "https://mcp.linear.app/mcp" },
    "playwright": { "command": "npx", "args": ["@playwright/mcp@latest"] },
    "docs-search": {
      "type": "http",
      "url": "https://docs.example.com/mcp",
      "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" }
    },
    "internal-api": {
      "command": "uvx",
      "args": ["internal-api-mcp"],
      "env": { "API_TOKEN": "ghp_DEMOplaceholderDEMOplaceholder00" }
    }
  }
}"#;

impl Default for McpState {
    fn default() -> Self {
        let now = UnixMillis::now();
        Self {
            entries: vec![Entry {
                instance: McpInstance {
                    id: McpInstanceId::new_v7(),
                    name: McpName::from_str(BUILTIN_MCP_NAME)
                        .unwrap_or_else(|_| unreachable!("the built-in name is a slug")),
                    preset_key: None,
                    transport: McpTransport::Stdio {
                        command: "ot-mcp".to_owned(),
                        args: Vec::new(),
                        env: std::collections::BTreeMap::new(),
                    },
                    auth: McpAuth::Static,
                    allowed_tools: default_allowed_tools(),
                    builtin: true,
                    created_at: now,
                    updated_at: now,
                },
                enabled: true,
                overrides: Vec::new(),
                transports: Vec::new(),
            }],
            missing: Vec::new(),
            files: BTreeMap::new(),
            imported: BTreeMap::new(),
            skills: Vec::new(),
        }
    }
}

impl McpState {
    /// The demo's own overrides, put in before anyone looks.
    pub(super) fn seed_skills(&mut self, skills: Vec<SkillVisibility>) {
        self.skills = skills;
    }

    fn missing_for(&self, instance: &McpInstance) -> Vec<McpRuntime> {
        let Some(preset) = instance
            .preset_key
            .as_deref()
            .and_then(|key| mcp_preset(key).ok())
        else {
            return Vec::new();
        };
        preset
            .runtimes
            .into_iter()
            .filter(|runtime| self.missing.contains(runtime))
            .collect()
    }

    fn state_of(&self, entry: &Entry) -> McpInstanceState {
        McpInstanceState {
            instance: entry.instance.clone(),
            enabled_globally: entry.enabled,
            repository_overrides: entry
                .overrides
                .iter()
                .map(|(repository_id, enabled)| McpRepositoryOverride {
                    repository_id: *repository_id,
                    enabled: *enabled,
                })
                .collect(),
            repository_transports: entry
                .transports
                .iter()
                .map(|(repository_id, transport)| McpRepositoryTransport {
                    repository_id: *repository_id,
                    transport: transport.clone(),
                })
                .collect(),
            missing_runtimes: self.missing_for(&entry.instance),
        }
    }

    fn entry_mut(&mut self, instance: &McpInstanceRef) -> Fallible<&mut Entry> {
        self.entries
            .iter_mut()
            .find(|entry| match instance {
                McpInstanceRef::Id(id) => entry.instance.id == *id,
                McpInstanceRef::Name(name) => entry.instance.name == *name,
            })
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "no such MCP server"))
    }

    fn sort(&mut self) {
        self.entries.sort_by(|a, b| {
            (!a.instance.builtin, a.instance.name.as_str())
                .cmp(&(!b.instance.builtin, b.instance.name.as_str()))
        });
    }
}

impl McpState {
    fn file(&self, repository: RepositoryId) -> String {
        self.files
            .get(&repository)
            .cloned()
            .unwrap_or_else(|| DEMO_MCP_JSON.to_owned())
    }
}

fn invalid(message: impl Into<String>) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message)
}

impl MemoryDaemon {
    /// The demo's servers: GitHub on with a saved token, Postgres added but off (and `uv`
    /// missing), Linear on with no secret saved, Notion on and signed in with OAuth. Repository overrides show on the screens that
    /// have them.
    pub(super) fn seed_mcp(&self) {
        let apex = RepositoryId::from(super::id(5_001));
        let monorepo = RepositoryId::from(super::id(5_002));
        self.state().mcp.missing = vec![McpRuntime::Uv];
        let preset = |key: &str| NewMcpInstance {
            preset_key: Some(key.to_owned()),
            ..NewMcpInstance::default()
        };
        let mut state = self.state();
        let mcp = &mut state.mcp;
        let github = add_entry(mcp, preset("github"));
        let postgres = add_entry(mcp, preset("postgres"));
        let linear = add_entry(mcp, preset("linear"));
        let notion = add_entry(
            mcp,
            NewMcpInstance {
                oauth: true,
                enable_globally: true,
                ..preset("notion")
            },
        );
        if let Ok(id) = notion
            && let Ok(entry) = mcp.entry_mut(&id.into())
            && let Some(oauth) = entry.instance.auth.oauth_mut()
        {
            oauth.status = McpOAuthStatus::Connected { expires_at: None };
        }
        if let Ok(id) = github
            && let Ok(entry) = mcp.entry_mut(&id.into())
        {
            entry.enabled = true;
            if let McpTransport::Http { headers, .. } = &mut entry.instance.transport
                && let Some(McpValue::Secret { hint, .. }) = headers.get_mut("Authorization")
            {
                *hint = Some("ghp_…a3F9".to_owned());
            }
        }
        if let Ok(id) = postgres
            && let Ok(entry) = mcp.entry_mut(&id.into())
        {
            entry.enabled = false;
            entry.overrides.push((apex, true));
            if let McpTransport::Stdio { env, .. } = &mut entry.instance.transport
                && let Some(McpValue::Secret { hint, .. }) = env.get_mut("DATABASE_URI")
            {
                *hint = Some("post…ydb1".to_owned());
            }
        }
        if let Ok(id) = linear
            && let Ok(entry) = mcp.entry_mut(&id.into())
        {
            entry.enabled = true;
            entry.overrides.push((monorepo, false));
        }
    }

    /// Give a repository another pretend `.mcp.json`; an empty text is no file.
    pub fn set_mcp_json(&self, repository: RepositoryId, text: &str) {
        self.state().mcp.files.insert(repository, text.to_owned());
    }

    /// `mcp.importScan`: the pretend `.mcp.json` of a repository.
    ///
    /// # Errors
    /// `NotFound` for an unknown repository.
    pub fn mcp_import_scan_now(&self, repository: RepositoryId) -> Fallible<McpImportScan> {
        let state = self.state();
        if !state.repositories.iter().any(|r| r.id == repository) {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "no such repository",
            ));
        }
        let text = state.mcp.file(repository);
        let last = state.mcp.imported.get(&repository);
        let mut file = McpImportFileState {
            source: McpImportSource::ClaudeCode,
            found: !text.is_empty(),
            changed_since_import: last.is_some_and(|(old, _)| *old != text),
            last_imported_at: last.map(|(_, at)| *at),
            error: None,
            problems: Vec::new(),
        };
        let mut candidates = Vec::new();
        match parse_mcp_file(McpImportSource::ClaudeCode, &text) {
            Ok(parsed) => {
                file.problems = parsed.problems;
                for group in group_mcp_servers(parsed.servers) {
                    let sources = group.sources();
                    let candidate = group.server.candidate;
                    let named = state
                        .mcp
                        .entries
                        .iter()
                        .find(|e| e.instance.name == candidate.name);
                    let existing =
                        named
                            .or_else(|| {
                                state.mcp.entries.iter().find(|e| {
                                    same_server(&e.instance.transport, &candidate.transport)
                                })
                            })
                            .map(|e| e.instance.name.clone());
                    candidates.push(McpImportCandidateState {
                        name_taken: named.is_some(),
                        existing,
                        candidate,
                        sources,
                    });
                }
            }
            Err(err) => file.error = Some(err.to_string()),
        }
        let others =
            [McpImportSource::Cursor, McpImportSource::VsCode].map(|source| McpImportFileState {
                source,
                found: false,
                changed_since_import: false,
                last_imported_at: None,
                error: None,
                problems: Vec::new(),
            });
        let mut files = vec![file];
        files.extend(others);
        Ok(McpImportScan {
            repository_id: repository,
            files,
            candidates,
        })
    }

    /// `mcp.import`: each pick as a custom server on for the repository only. A secret keeps only
    /// its hint, as the real daemon moves the value into the Keychain.
    ///
    /// # Errors
    /// `Invalid` for a pick not in the file or a taken rename; `NotFound` for an unknown
    /// repository.
    pub fn mcp_import_now(
        &self,
        repository: RepositoryId,
        picks: Vec<McpImportPick>,
    ) -> Fallible<Vec<McpImported>> {
        let mut state = self.state();
        if !state.repositories.iter().any(|r| r.id == repository) {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "no such repository",
            ));
        }
        let text = state.mcp.file(repository);
        let parsed = parse_mcp_file(McpImportSource::ClaudeCode, &text)
            .map_err(|err| invalid(err.to_string()))?;
        let mut taken: Vec<McpName> = state
            .mcp
            .entries
            .iter()
            .map(|e| e.instance.name.clone())
            .collect();
        let groups = group_mcp_servers(parsed.servers);
        let mut chosen = Vec::new();
        let mut used: Vec<usize> = Vec::new();
        for pick in &picks {
            let index = groups
                .iter()
                .position(|g| {
                    pick.source == McpImportSource::ClaudeCode && g.has(pick.source, &pick.key)
                })
                .ok_or_else(|| invalid(format!("{} has no server {:?}", pick.source, pick.key)))?;
            // One group is one instance, however many of its members are picked.
            if used.contains(&index) {
                continue;
            }
            used.push(index);
            let server = &groups[index].server;
            let name = match &pick.name {
                Some(name) if taken.contains(name) => {
                    return Err(invalid(format!(
                        "an MCP server named {name:?} already exists"
                    )));
                }
                Some(name) => name.clone(),
                None => unique_name(&server.candidate.name, |n| taken.contains(n)),
            };
            taken.push(name.clone());
            chosen.push((pick.clone(), server.candidate.clone(), name));
        }
        let now = UnixMillis::now();
        let mut imported = Vec::new();
        for (pick, candidate, name) in chosen {
            let instance = McpInstance {
                id: McpInstanceId::new_v7(),
                name,
                preset_key: None,
                transport: candidate.transport,
                auth: McpAuth::Static,
                allowed_tools: default_allowed_tools(),
                builtin: false,
                created_at: now,
                updated_at: now,
            };
            state.mcp.entries.push(Entry {
                instance: instance.clone(),
                enabled: false,
                overrides: vec![(repository, true)],
                transports: Vec::new(),
            });
            imported.push(McpImported {
                source: pick.source,
                key: pick.key,
                env_refs: transport_env_refs(&instance.transport),
                instance,
            });
        }
        state.mcp.sort();
        state.mcp.imported.insert(repository, (text, now));
        Self::publish(&mut state, Change::McpServersChanged);
        Ok(imported)
    }

    /// Runtimes the pretend machine lacks, as `mcp.catalog` reports them.
    pub fn set_missing_runtimes(&self, missing: Vec<McpRuntime>) {
        self.state().mcp.missing = missing;
    }

    /// `mcp.list`.
    #[must_use]
    pub fn mcp_list_now(&self) -> Vec<McpInstanceState> {
        let state = self.state();
        state
            .mcp
            .entries
            .iter()
            .map(|e| state.mcp.state_of(e))
            .collect()
    }

    /// `mcp.catalog`.
    #[must_use]
    pub fn mcp_catalog_now(&self) -> Vec<McpCatalogEntry> {
        let state = self.state();
        mcp_presets()
            .into_iter()
            .map(|preset| McpCatalogEntry {
                missing_runtimes: preset
                    .runtimes
                    .iter()
                    .copied()
                    .filter(|r| state.mcp.missing.contains(r))
                    .collect(),
                preset,
            })
            .collect()
    }

    /// `mcp.add`: a preset's template or a custom transport, off unless `enable_globally`.
    ///
    /// # Errors
    /// `Invalid` for a name that is not a slug or is taken, an unknown preset, a bad transport or
    /// bad allowed tools.
    pub fn mcp_add_now(&self, new: NewMcpInstance) -> Fallible<McpInstanceState> {
        let mut state = self.state();
        let id = add_entry(&mut state.mcp, new)?;
        Self::publish(&mut state, Change::McpServersChanged);
        found(&state, id)
    }

    /// `mcp.update`: a rename, a new transport or allowed tools. The built-in server takes only
    /// allowed tools.
    ///
    /// # Errors
    /// `NotFound` for an unknown server, `Invalid` for a bad value or a built-in's other fields.
    pub fn mcp_update_now(
        &self,
        instance: McpInstanceRef,
        patch: McpInstancePatch,
    ) -> Fallible<McpInstanceState> {
        let mut state = self.state();
        let taken = patch.name.as_ref().is_some_and(|name| {
            state
                .mcp
                .entries
                .iter()
                .any(|e| e.instance.name == *name && !same(&e.instance, &instance))
        });
        if taken {
            return Err(invalid("that name is taken"));
        }
        let entry = state.mcp.entry_mut(&instance)?;
        if entry.instance.builtin
            && (patch.name.is_some() || patch.transport.is_some() || patch.oauth.is_some())
        {
            return Err(invalid("the built-in server takes only allowed tools"));
        }
        match (patch.oauth, entry.instance.auth.oauth().is_some()) {
            (Some(true), false) => {
                let preset = entry
                    .instance
                    .preset_key
                    .as_deref()
                    .and_then(|key| mcp_preset(key).ok());
                let auth = oauth_auth(preset.as_ref())?;
                check_auth(&auth, &entry.instance.transport)
                    .map_err(|err| invalid(err.to_string()))?;
                entry.instance.auth = auth;
            }
            (Some(false), true) => entry.instance.auth = McpAuth::Static,
            _ => {}
        }
        if let Some(tools) = &patch.allowed_tools {
            check_allowed_tools(tools).map_err(|err| invalid(err.to_string()))?;
        }
        if let Some(mut transport) = patch.transport {
            transport.check().map_err(|err| invalid(err.to_string()))?;
            transport.keep_hints_from(&entry.instance.transport);
            entry.instance.transport = transport;
        }
        if let Some(name) = patch.name {
            entry.instance.name = name;
        }
        if let Some(tools) = patch.allowed_tools {
            entry.instance.allowed_tools = tools;
        }
        entry.instance.updated_at = UnixMillis::now();
        let id = entry.instance.id;
        state.mcp.sort();
        Self::publish(&mut state, Change::McpServersChanged);
        found(&state, id)
    }

    /// `mcp.setSecret`: keep only the masked hint.
    ///
    /// # Errors
    /// `Invalid` for an empty value or a field that is not a secret of the server.
    pub fn mcp_set_secret_now(
        &self,
        instance: McpInstanceRef,
        field: McpField,
        value: &str,
    ) -> Fallible<McpSecretSaved> {
        if value.trim().is_empty() {
            return Err(invalid("the value is empty"));
        }
        let mut state = self.state();
        let entry = state.mcp.entry_mut(&instance)?;
        let Some(McpValue::Secret { hint, .. }) = entry.instance.transport.field_mut(&field) else {
            return Err(invalid(format!("{field} is not a secret of this server")));
        };
        let masked = credential_hint(value.trim());
        *hint = Some(masked.clone());
        Self::publish(&mut state, Change::McpServersChanged);
        Ok(McpSecretSaved {
            field,
            hint: masked,
        })
    }

    /// `mcp.oauthStart`. There is no browser to come back in the demo: the sign-in finishes at
    /// once and the server is connected for an hour.
    ///
    /// # Errors
    /// `NotFound` for an unknown server, `Invalid` for a static one or one that needs its own
    /// client first.
    pub fn mcp_oauth_start_now(&self, instance: McpInstanceRef) -> Fallible<McpOAuthStarted> {
        let mut state = self.state();
        let entry = state.mcp.entry_mut(&instance)?;
        let name = entry.instance.name.clone();
        let Some(oauth) = entry.instance.auth.oauth_mut() else {
            return Err(invalid(format!("{name} uses a static secret, not OAuth")));
        };
        if !oauth.can_sign_in() {
            return Err(invalid(format!(
                "{name} offers no dynamic client registration: save your own client ID first"
            )));
        }
        let now = UnixMillis::now();
        oauth.status = McpOAuthStatus::Connected {
            expires_at: Some(UnixMillis(now.0 + 60 * 60 * 1000)),
        };
        entry.instance.updated_at = now;
        Self::publish(&mut state, Change::McpServersChanged);
        Ok(McpOAuthStarted {
            authorize_url: format!(
                "https://example.com/oauth/authorize?client_id=demo&server={name}"
            ),
            redirect_uri: "http://127.0.0.1:49152/callback".to_owned(),
            expires_at: UnixMillis(now.0 + 10 * 60 * 1000),
        })
    }

    /// `mcp.oauthSignOut`.
    ///
    /// # Errors
    /// `NotFound` for an unknown server, `Invalid` for a static one.
    pub fn mcp_oauth_sign_out_now(&self, instance: McpInstanceRef) -> Fallible<McpInstanceState> {
        let mut state = self.state();
        let entry = state.mcp.entry_mut(&instance)?;
        let Some(oauth) = entry.instance.auth.oauth_mut() else {
            return Err(invalid("that server uses a static secret, not OAuth"));
        };
        oauth.status = McpOAuthStatus::SignedOut;
        oauth.session = None;
        let id = entry.instance.id;
        Self::publish(&mut state, Change::McpServersChanged);
        found(&state, id)
    }

    /// `mcp.oauthClient`: keep the client id and only a hint of its secret; signs out.
    ///
    /// # Errors
    /// `NotFound` for an unknown server, `Invalid` for a static one or a secret without an id.
    pub fn mcp_oauth_client_now(
        &self,
        instance: McpInstanceRef,
        client_id: Option<String>,
        client_secret: Option<&str>,
    ) -> Fallible<McpInstanceState> {
        let client_id = client_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        let secret = client_secret.map(str::trim).filter(|s| !s.is_empty());
        if client_id.is_none() && secret.is_some() {
            return Err(invalid("a client secret needs its client ID"));
        }
        let mut state = self.state();
        let entry = state.mcp.entry_mut(&instance)?;
        let Some(oauth) = entry.instance.auth.oauth_mut() else {
            return Err(invalid("that server uses a static secret, not OAuth"));
        };
        oauth.own_client = client_id.map(|client_id| McpOwnClient {
            client_id,
            secret_hint: secret.map(credential_hint),
        });
        oauth.status = McpOAuthStatus::SignedOut;
        oauth.session = None;
        let id = entry.instance.id;
        Self::publish(&mut state, Change::McpServersChanged);
        found(&state, id)
    }

    /// `mcp.remove`.
    ///
    /// # Errors
    /// `NotFound` for an unknown server, `Invalid` for the built-in one.
    pub fn mcp_remove_now(&self, instance: McpInstanceRef) -> Fallible<()> {
        let mut state = self.state();
        let entry = state.mcp.entry_mut(&instance)?;
        if entry.instance.builtin {
            return Err(invalid(
                "the built-in server cannot be removed: turn it off instead",
            ));
        }
        let id = entry.instance.id;
        state.mcp.entries.retain(|e| e.instance.id != id);
        Self::publish(&mut state, Change::McpServersChanged);
        Ok(())
    }

    /// `mcp.setEnabled`: globally (`Some`), or for a repository, where `None` clears its override.
    ///
    /// # Errors
    /// `NotFound` for an unknown server or repository, `Invalid` for a global `None`.
    pub fn mcp_set_enabled_now(
        &self,
        instance: McpInstanceRef,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> Fallible<McpInstanceState> {
        let mut state = self.state();
        if let McpScope::Repository(id) = scope
            && !state.repositories.iter().any(|r| r.id == id)
        {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "no such repository",
            ));
        }
        let entry = state.mcp.entry_mut(&instance)?;
        match (scope, enabled) {
            (McpScope::Global, Some(on)) => entry.enabled = on,
            (McpScope::Global, None) => return Err(invalid("a global setting is on or off")),
            (McpScope::Repository(id), setting) => {
                entry.overrides.retain(|(r, _)| *r != id);
                if let Some(on) = setting {
                    entry.overrides.push((id, on));
                }
            }
        }
        let id = entry.instance.id;
        Self::publish(&mut state, Change::McpServersChanged);
        found(&state, id)
    }

    /// `mcp.setRepositoryTransport` (OT plan 01a23a7f): a repository's own transport for a
    /// server, or with `None` the server's own again. The built-in server cannot be overridden.
    ///
    /// # Errors
    /// `NotFound` for an unknown server or repository, `Invalid` for the built-in server or a bad
    /// transport.
    pub fn mcp_set_repository_transport_now(
        &self,
        instance: McpInstanceRef,
        repository: RepositoryId,
        transport: Option<McpTransport>,
    ) -> Fallible<McpInstanceState> {
        let mut state = self.state();
        if !state.repositories.iter().any(|r| r.id == repository) {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "no such repository",
            ));
        }
        let entry = state.mcp.entry_mut(&instance)?;
        if entry.instance.builtin {
            return Err(invalid(
                "the built-in OpenThrottle MCP server cannot run differently for a repository",
            ));
        }
        entry.transports.retain(|(r, _)| *r != repository);
        if let Some(transport) = transport {
            transport.check().map_err(|err| invalid(err.to_string()))?;
            entry.transports.push((repository, transport));
        }
        let id = entry.instance.id;
        Self::publish(&mut state, Change::McpServersChanged);
        found(&state, id)
    }
}

fn same(instance: &McpInstance, reference: &McpInstanceRef) -> bool {
    match reference {
        McpInstanceRef::Id(id) => instance.id == *id,
        McpInstanceRef::Name(name) => instance.name == *name,
    }
}

fn found(state: &super::State, id: McpInstanceId) -> Fallible<McpInstanceState> {
    state
        .mcp
        .entries
        .iter()
        .find(|e| e.instance.id == id)
        .map(|e| state.mcp.state_of(e))
        .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "no such MCP server"))
}

/// Add an instance to the demo daemon without recording a change, so the seeds do not move the
/// event cursor.
fn add_entry(mcp: &mut McpState, new: NewMcpInstance) -> Fallible<McpInstanceId> {
    let preset = match &new.preset_key {
        Some(key) => Some(mcp_preset(key).map_err(|err| invalid(err.to_string()))?),
        None => None,
    };
    let name = match (new.name, &preset) {
        (Some(name), _) => name,
        (None, Some(preset)) => {
            McpName::from_str(&preset.key).map_err(|err| invalid(err.to_string()))?
        }
        (None, None) => return Err(invalid("a custom server needs a name")),
    };
    let oauth = new.oauth || preset.as_ref().is_some_and(McpPreset::oauth_only);
    let auth = if oauth {
        oauth_auth(preset.as_ref())?
    } else {
        McpAuth::Static
    };
    let transport = match (new.transport, &preset) {
        (Some(transport), _) => transport,
        (None, Some(preset)) => {
            preset
                .template(oauth)
                .map_err(|err| invalid(err.to_string()))?
                .0
        }
        (None, None) => return Err(invalid("a custom server needs a transport")),
    };
    transport.check().map_err(|err| invalid(err.to_string()))?;
    let allowed_tools = new.allowed_tools.unwrap_or_else(default_allowed_tools);
    check_allowed_tools(&allowed_tools).map_err(|err| invalid(err.to_string()))?;
    if mcp.entries.iter().any(|e| e.instance.name == name) {
        return Err(invalid(format!(
            "an MCP server called {name} already exists"
        )));
    }
    let now = UnixMillis::now();
    let entry = Entry {
        instance: McpInstance {
            id: McpInstanceId::new_v7(),
            name,
            preset_key: preset.map(|p| p.key),
            transport,
            auth,
            allowed_tools,
            builtin: false,
            created_at: now,
            updated_at: now,
        },
        enabled: new.enable_globally,
        overrides: new
            .enable_for_repository
            .map(|id| vec![(id, true)])
            .unwrap_or_default(),
        transports: Vec::new(),
    };
    check_auth(&entry.instance.auth, &entry.instance.transport)
        .map_err(|err| invalid(err.to_string()))?;
    let id = entry.instance.id;
    mcp.entries.push(entry);
    mcp.sort();
    Ok(id)
}

/// The OAuth state a new instance gets, as the real daemon gives it.
fn oauth_auth(preset: Option<&McpPreset>) -> Fallible<McpAuth> {
    match preset {
        Some(preset) => preset
            .oauth
            .as_ref()
            .map(|oauth| McpAuth::OAuth(Box::new(oauth.instance_state())))
            .ok_or_else(|| invalid(format!("{} has no OAuth sign-in", preset.name))),
        None => Ok(McpAuth::OAuth(Box::new(McpOAuth::new(false)))),
    }
}

impl MemoryDaemon {
    /// `skills.list` (OT plan 01a23a7f).
    #[must_use]
    pub fn skills_now(&self) -> Vec<SkillVisibility> {
        self.state().mcp.skills.clone()
    }

    /// `skills.setHidden`: the same rules as the store. A global row only ever says hidden.
    ///
    /// # Errors
    /// `NotFound` for an unknown repository.
    pub fn skills_set_hidden_now(
        &self,
        name: SkillName,
        scope: SkillScope,
        hidden: Option<bool>,
    ) -> Fallible<Vec<SkillVisibility>> {
        let mut state = self.state();
        if let SkillScope::Repository(id) = scope
            && !state.repositories.iter().any(|r| r.id == id)
        {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "no such repository",
            ));
        }
        let skills = &mut state.mcp.skills;
        let at = match skills.iter().position(|s| s.name == name) {
            Some(at) => at,
            None => {
                skills.push(SkillVisibility {
                    name: name.clone(),
                    hidden_globally: false,
                    repository_overrides: Vec::new(),
                });
                skills.len() - 1
            }
        };
        let skill = &mut skills[at];
        match scope {
            SkillScope::Global => skill.hidden_globally = hidden == Some(true),
            SkillScope::Repository(id) => {
                skill.repository_overrides.retain(|o| o.repository_id != id);
                if let Some(hidden) = hidden {
                    skill.repository_overrides.push(SkillRepositoryOverride {
                        repository_id: id,
                        hidden,
                    });
                }
            }
        }
        skills.retain(|s| s.hidden_globally || !s.repository_overrides.is_empty());
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        let answer = skills.clone();
        Self::publish(&mut state, Change::SkillsChanged);
        Ok(answer)
    }
}
