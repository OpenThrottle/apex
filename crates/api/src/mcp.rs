//! Wire types for the MCP server methods (OT plan c95247a4).
//!
//! No type here carries a secret's value. A secret is written with `mcp.setSecret`, whose `value`
//! parameter is the only place one crosses the wire, and is read back only as the masked hint on
//! [`McpValue::Secret`](ot_domain::McpValue::Secret).

use ot_domain::{
    McpField, McpImportCandidate, McpImportProblem, McpImportSource, McpInstance, McpInstanceId,
    McpName, McpPreset, McpResolution, McpRuntime, McpTransport, RepositoryId, UnixMillis,
};
use serde::{Deserialize, Serialize};

/// An instance, by id or by name. An id is tried first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum McpInstanceRef {
    Id(McpInstanceId),
    Name(McpName),
}

impl From<McpInstanceId> for McpInstanceRef {
    fn from(id: McpInstanceId) -> Self {
        Self::Id(id)
    }
}

impl From<McpName> for McpInstanceRef {
    fn from(name: McpName) -> Self {
        Self::Name(name)
    }
}

/// A catalog preset, and which of its runtimes this machine lacks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogEntry {
    pub preset: McpPreset,
    /// Runtimes not found on the daemon's `PATH`: the apps show "needs uv".
    pub missing_runtimes: Vec<McpRuntime>,
}

/// A repository's own setting for an instance, overriding the global one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpRepositoryOverride {
    pub repository_id: RepositoryId,
    pub enabled: bool,
}

/// A repository's own transport for an instance (OT plan 01a23a7f): how the server runs for
/// every checkout of that repository. Secrets appear only as masked hints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpRepositoryTransport {
    pub repository_id: RepositoryId,
    pub transport: McpTransport,
}

/// An instance with where it is enabled, as `mcp.list` returns it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInstanceState {
    pub instance: McpInstance,
    pub enabled_globally: bool,
    /// Repositories that turn it on or off against the global setting.
    pub repository_overrides: Vec<McpRepositoryOverride>,
    /// Repositories that run it with their own transport (OT plan 01a23a7f).
    #[serde(default)]
    pub repository_transports: Vec<McpRepositoryTransport>,
    /// Runtimes its preset needs that are not on the daemon's `PATH`.
    pub missing_runtimes: Vec<McpRuntime>,
}

/// What `mcp.add` takes. With a `preset_key` and no `transport`, the preset's template is used;
/// `name` defaults to the preset's key. Every secret field is created empty: save its value with
/// `mcp.setSecret`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewMcpInstance {
    #[serde(default)]
    pub name: Option<McpName>,
    #[serde(default)]
    pub preset_key: Option<String>,
    #[serde(default)]
    pub transport: Option<McpTransport>,
    /// Defaults to every tool (`*`).
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
    /// Turn it on globally as it is created.
    #[serde(default)]
    pub enable_globally: bool,
    /// Turn it on for this repository only as it is created (OT plan 01a23a7f): a server just
    /// for one repository. Combined with `enableGlobally` it is on everywhere.
    #[serde(default)]
    pub enable_for_repository: Option<RepositoryId>,
    /// Sign in with OAuth rather than a static secret: the preset's OAuth settings are used and
    /// its secret headers dropped. A custom HTTP server may sign in too.
    #[serde(default)]
    pub oauth: bool,
}

/// A partial update of an instance: a `None` field is left alone. A new transport keeps the hints
/// (and saved values) of the secret fields it keeps; a secret field it drops is deleted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpInstancePatch {
    #[serde(default)]
    pub name: Option<McpName>,
    #[serde(default)]
    pub transport: Option<McpTransport>,
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
    /// Switch to OAuth sign-in (`true`) or back to the transport's own secrets (`false`). Leaving
    /// OAuth deletes its tokens.
    #[serde(default)]
    pub oauth: Option<bool>,
}

/// What `mcp.oauthStart` returns: the URL to open in a browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthStarted {
    pub authorize_url: String,
    /// Where the browser comes back to: `http://127.0.0.1:<port>/callback`.
    pub redirect_uri: String,
    /// When the daemon stops waiting for it.
    pub expires_at: UnixMillis,
}

/// What `mcp.setSecret` reports back: the field and its new masked hint, never the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSecretSaved {
    pub field: McpField,
    pub hint: String,
}

/// The set a run in a checkout would get, as `mcp.resolve` returns it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResolved {
    /// The repository the checkout belongs to; `None` for an unregistered folder, which gets
    /// only the global set.
    pub repository_id: Option<RepositoryId>,
    pub resolution: McpResolution,
}

/// One instance in a set of copies, as `mcp.findDuplicates` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpCopy {
    pub id: McpInstanceId,
    pub name: McpName,
    /// The repositories it is turned on for (an override of On).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_for: Vec<RepositoryId>,
    /// It is on globally.
    #[serde(default)]
    pub enabled_globally: bool,
}

/// Copies of one server that are the same in everything: merging keeps `kept` and removes
/// `removed` (OT plan 01a29ee7).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDuplicateSet {
    /// The instance with the shortest name, or the oldest when names tie.
    pub kept: McpCopy,
    pub removed: Vec<McpCopy>,
}

/// Instances that run the same command or URL but differ in something, so they are left alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDifferingSet {
    pub names: Vec<McpName>,
    /// What differs: `env`, `headers`, `secrets`, `allowed tools`, `sign-in` or `repository
    /// settings`.
    pub differs_in: Vec<String>,
}

/// What `mcp.findDuplicates` found, and what `mcp.mergeDuplicates` merged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDuplicates {
    pub sets: Vec<McpDuplicateSet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub differing: Vec<McpDifferingSet>,
}

impl McpDuplicates {
    /// How many instances a merge removes.
    #[must_use]
    pub fn removable(&self) -> usize {
        self.sets.iter().map(|set| set.removed.len()).sum()
    }
}

/// One MCP config file of a repository, as `mcp.importScan` found it (OT plan 01a23052).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportFileState {
    pub source: McpImportSource,
    /// Whether the primary checkout has the file.
    pub found: bool,
    /// The file differs from what was last imported from it. `false` for a file never imported.
    pub changed_since_import: bool,
    /// When servers were last imported from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_imported_at: Option<UnixMillis>,
    /// Why the whole file could not be read; it then has no candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Servers in it that cannot be imported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<McpImportProblem>,
}

/// A server that can be imported, and the instance it may already be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportCandidateState {
    /// Secrets in it are masked hints only.
    pub candidate: McpImportCandidate,
    /// An instance with the candidate's name, or one running the same command or URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing: Option<McpName>,
    /// The proposed name is taken: importing it as is would add a `-2` suffix.
    #[serde(default)]
    pub name_taken: bool,
    /// Every file the same server was found in, in `.mcp.json`, Cursor, VS Code order. The
    /// candidate is the first one's. Empty from an older daemon: read it as `[candidate.source]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<McpImportSource>,
}

/// What `mcp.importScan` returns: a repository's MCP config files and the servers in them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportScan {
    pub repository_id: RepositoryId,
    /// One entry per known file, found or not, in [`McpImportSource::ALL`] order.
    pub files: Vec<McpImportFileState>,
    pub candidates: Vec<McpImportCandidateState>,
}

impl McpImportScan {
    /// Whether any file changed since it was last imported.
    #[must_use]
    pub fn any_changed(&self) -> bool {
        self.files.iter().any(|file| file.changed_since_import)
    }
}

/// One server to import: by its file and key, under its proposed name unless `name` is given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportPick {
    pub source: McpImportSource,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<McpName>,
}

/// An instance `mcp.import` created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImported {
    pub source: McpImportSource,
    pub key: String,
    pub instance: McpInstance,
    /// `${VAR}` references the server needs from the agent's environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_refs: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_ref_tries_the_id_first() -> Result<(), serde_json::Error> {
        let id = McpInstanceId::new_v7();
        let parsed: McpInstanceRef = serde_json::from_str(&format!("\"{id}\""))?;
        assert_eq!(parsed, McpInstanceRef::Id(id));
        let parsed: McpInstanceRef = serde_json::from_str("\"linear\"")?;
        assert!(matches!(parsed, McpInstanceRef::Name(name) if name.as_str() == "linear"));
        assert!(serde_json::from_str::<McpInstanceRef>("\"Not A Name\"").is_err());
        Ok(())
    }

    #[test]
    fn listing_types_carry_no_secret_values() -> Result<(), Box<dyn std::error::Error>> {
        // A preset's secrets are markers, so a whole catalog entry serialises without any
        // `value` beside a secret kind.
        let entry = McpCatalogEntry {
            preset: ot_domain::mcp_preset("github")?,
            missing_runtimes: Vec::new(),
        };
        let json = serde_json::to_value(&entry)?;
        let header = &json["preset"]["transport"]["headers"]["Authorization"];
        assert_eq!(header["kind"], "secret");
        assert!(header.get("value").is_none());
        Ok(())
    }

    #[test]
    fn a_scan_carries_only_masked_secrets() -> Result<(), Box<dyn std::error::Error>> {
        let token = "ghp_abcdefghijklmnopqrstuvwxyz0123";
        let text = format!(
            r#"{{"mcpServers": {{"gh": {{"command": "gh-mcp", "env": {{"GITHUB_TOKEN": "{token}"}}}}}}}}"#
        );
        let parsed = ot_domain::parse_mcp_file(McpImportSource::ClaudeCode, &text)?;
        let scan = McpImportScan {
            repository_id: RepositoryId::new_v7(),
            files: Vec::new(),
            candidates: parsed
                .servers
                .into_iter()
                .map(|server| McpImportCandidateState {
                    candidate: server.candidate,
                    existing: None,
                    name_taken: false,
                    sources: Vec::new(),
                })
                .collect(),
        };
        let json = serde_json::to_string(&scan)?;
        assert!(!json.contains(token), "{json}");
        assert!(json.contains(&ot_domain::mask_secret(token)));
        let pick: McpImportPick = serde_json::from_str(r#"{"source":"claudeCode","key":"gh"}"#)?;
        assert_eq!(pick.name, None);
        Ok(())
    }
}
