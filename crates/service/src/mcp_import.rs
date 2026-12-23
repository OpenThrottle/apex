//! Importing a repository's own MCP servers (OT plan 01a23052): `mcp.importScan` reads the MCP
//! config files in its primary checkout, and `mcp.import` turns the servers the user picks into
//! custom instances enabled for that repository only.
//!
//! A literal secret in a file goes into the secret store under the new instance's ref; the
//! database, the replies and the logs hold only its masked hint. `${VAR}` references stay as they
//! are, and a run passes the named variables through from the daemon's environment
//! (`ot_agents::mcp::prepare_with_env`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ot_agents::SecretValue;
use ot_api::domain::{
    CheckoutKind, McpAuth, McpImportGroup, McpImportSource, McpInstanceId, McpName, McpParsedFile,
    RepositoryId, default_allowed_tools, group_mcp_servers, parse_mcp_file, same_server,
    secret_ref, transport_env_refs, unique_name,
};
use ot_api::{
    ApiError, McpImportCandidateState, McpImportFileState, McpImportPick, McpImportScan,
    McpImported, RpcResult,
};
use ot_store::{McpImportRow, NewMcpRow};

use crate::Service;
use crate::mcp::{invalid, secret_error};
use crate::pairing::sha256_hex;
use crate::rpc::store_error;

/// The largest config file read: anything bigger is not an MCP config.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// One file as read from the checkout.
struct ReadFile {
    source: McpImportSource,
    /// `None` when the checkout has no such file.
    text: Option<String>,
    /// Why it could not be read or parsed.
    error: Option<String>,
}

impl ReadFile {
    fn sha256(&self) -> Option<String> {
        self.text.as_deref().map(sha256_hex)
    }

    fn parsed(&self) -> Result<McpParsedFile, String> {
        match (&self.error, &self.text) {
            (Some(error), _) => Err(error.clone()),
            (None, Some(text)) => parse_mcp_file(self.source, text).map_err(|err| err.to_string()),
            (None, None) => Ok(McpParsedFile::default()),
        }
    }
}

async fn read_source(root: &Path, source: McpImportSource) -> ReadFile {
    let path = root.join(source.path());
    let unread = |error: String| ReadFile {
        source,
        text: None,
        error: Some(error),
    };
    match tokio::fs::metadata(&path).await {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => ReadFile {
            source,
            text: None,
            error: None,
        },
        Err(err) => unread(format!("{source} could not be read: {err}")),
        Ok(meta) if !meta.is_file() => unread(format!("{source} is not a file")),
        Ok(meta) if meta.len() > MAX_FILE_BYTES => unread(format!("{source} is larger than 1 MiB")),
        Ok(_) => match tokio::fs::read_to_string(&path).await {
            Ok(text) => ReadFile {
                source,
                text: Some(text),
                error: None,
            },
            Err(err) => unread(format!("{source} could not be read: {err}")),
        },
    }
}

impl Service {
    /// Every known MCP config file in the repository's primary checkout.
    async fn read_mcp_sources(&self, repository_id: RepositoryId) -> RpcResult<Vec<ReadFile>> {
        self.store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("repository".to_owned()))?;
        let primary = self
            .store
            .list_checkouts(Some(repository_id))
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
            .ok_or_else(|| invalid("the repository has no primary checkout to read from"))?;
        let root = Path::new(&primary.path);
        let mut files = Vec::with_capacity(McpImportSource::ALL.len());
        for source in McpImportSource::ALL {
            files.push(read_source(root, source).await);
        }
        Ok(files)
    }

    pub(crate) async fn mcp_import_scan(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<McpImportScan> {
        self.local_only("scan a repository for MCP servers")?;
        let files = self.read_mcp_sources(repository_id).await?;
        let latest = self
            .store
            .latest_mcp_imports(repository_id)
            .await
            .map_err(store_error)?;
        let instances: Vec<_> = self
            .store
            .list_mcp_instances()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|(instance, _)| instance)
            .collect();
        let mut states = Vec::new();
        let mut all_servers = Vec::new();
        for file in &files {
            let last = latest
                .iter()
                .find(|record| record.source_path == file.source.path());
            let digest = file.sha256();
            let changed = last.is_some_and(|last| digest.as_deref() != Some(last.sha256.as_str()));
            let mut state = McpImportFileState {
                source: file.source,
                found: file.text.is_some(),
                changed_since_import: changed,
                last_imported_at: last.map(|last| last.imported_at),
                error: None,
                problems: Vec::new(),
            };
            match file.parsed() {
                Ok(parsed) => {
                    state.problems = parsed.problems;
                    all_servers.extend(parsed.servers);
                }
                Err(error) => state.error = Some(error),
            }
            states.push(state);
        }
        let mut candidates = Vec::new();
        for group in group_mcp_servers(all_servers) {
            let sources = group.sources();
            let candidate = group.server.candidate;
            let name_taken = instances.iter().any(|i| i.name == candidate.name);
            let existing = instances
                .iter()
                .find(|i| i.name == candidate.name)
                .or_else(|| {
                    instances
                        .iter()
                        .find(|i| same_server(&i.transport, &candidate.transport))
                })
                .map(|i| i.name.clone());
            candidates.push(McpImportCandidateState {
                candidate,
                existing,
                name_taken,
                sources,
            });
        }
        Ok(McpImportScan {
            repository_id,
            files: states,
            candidates,
        })
    }

    pub(crate) async fn mcp_import(
        &self,
        repository_id: RepositoryId,
        picks: Vec<McpImportPick>,
    ) -> RpcResult<Vec<McpImported>> {
        self.local_only("import MCP servers")?;
        if picks.is_empty() {
            return Err(invalid("pick at least one server to import"));
        }
        let mut seen = BTreeSet::new();
        for pick in &picks {
            if !seen.insert((pick.source, pick.key.as_str())) {
                return Err(invalid(format!(
                    "{} in {} is picked twice",
                    pick.key, pick.source
                )));
            }
        }
        let files = self.read_mcp_sources(repository_id).await?;
        let mut digests_by_source: BTreeMap<McpImportSource, String> = BTreeMap::new();
        let mut all_servers = Vec::new();
        for file in &files {
            let Some(digest) = file.sha256() else {
                if let Some(pick) = picks.iter().find(|pick| pick.source == file.source) {
                    return Err(invalid(format!("the repository has no {}", pick.source)));
                }
                continue;
            };
            let picked = picks.iter().any(|pick| pick.source == file.source);
            match file.parsed() {
                Ok(parsed) => {
                    all_servers.extend(parsed.servers);
                    digests_by_source.insert(file.source, digest);
                }
                Err(error) if picked => return Err(invalid(error)),
                // A file nobody picked from may be broken: it is not part of this import.
                Err(_) => {}
            }
        }
        let groups = group_mcp_servers(all_servers);

        let mut taken: BTreeSet<McpName> = self
            .store
            .list_mcp_instances()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|(instance, _)| instance.name)
            .collect();
        let mut chosen: Vec<(McpImportPick, &McpImportGroup, McpName)> = Vec::new();
        let mut used_groups: Vec<usize> = Vec::new();
        for pick in picks {
            let index = groups
                .iter()
                .position(|group| group.has(pick.source, &pick.key))
                .ok_or_else(|| {
                    invalid(format!(
                        "{} has no server {:?} that can be imported",
                        pick.source, pick.key
                    ))
                })?;
            // One group is one instance, however many of its members are picked.
            if used_groups.contains(&index) {
                continue;
            }
            used_groups.push(index);
            let group = &groups[index];
            let name = match &pick.name {
                Some(name) if taken.contains(name) => {
                    return Err(invalid(format!(
                        "an MCP server named {name:?} already exists: pick another name"
                    )));
                }
                Some(name) => name.clone(),
                None => unique_name(&group.server.candidate.name, |name| taken.contains(name)),
            };
            taken.insert(name.clone());
            chosen.push((pick, group, name));
        }

        // Save the secrets first, under ids chosen now, so no row ever claims a secret that is
        // not there. A failure takes back what was saved.
        let mut saved: Vec<String> = Vec::new();
        let mut rows = Vec::with_capacity(chosen.len());
        for (_, group, name) in &chosen {
            let server = &group.server;
            let id = McpInstanceId::new_v7();
            for (field, value) in &server.secrets {
                let secret = secret_ref(id, field);
                if let Err(err) = self
                    .mcp
                    .secrets
                    .put(&secret, &SecretValue::new(value.trim()))
                {
                    self.forget_secrets(&saved);
                    return Err(secret_error(err));
                }
                saved.push(secret);
            }
            rows.push(McpImportRow {
                id,
                source_path: group.server.candidate.source.path().to_owned(),
                row: NewMcpRow {
                    name: name.clone(),
                    preset_key: None,
                    transport: server.candidate.transport.clone(),
                    auth: McpAuth::Static,
                    allowed_tools: default_allowed_tools(),
                },
            });
        }
        // A digest for every file a picked group was found in, so none reads as changed.
        let mut digest_sources: BTreeSet<McpImportSource> = BTreeSet::new();
        for (pick, group, _) in &chosen {
            digest_sources.insert(pick.source);
            digest_sources.extend(group.sources());
        }
        let digests: Vec<(String, String)> = digest_sources
            .into_iter()
            .filter_map(|source| {
                digests_by_source
                    .get(&source)
                    .map(|digest| (source.path().to_owned(), digest.clone()))
            })
            .collect();
        let created = match self
            .store
            .import_mcp_instances(repository_id, rows, &digests)
            .await
        {
            Ok(created) => created,
            Err(err) => {
                self.forget_secrets(&saved);
                return Err(store_error(err));
            }
        };
        let secrets: usize = chosen.iter().map(|(_, g, _)| g.server.secrets.len()).sum();
        tracing::info!(
            repository = %repository_id,
            servers = created.len(),
            secrets,
            "imported MCP servers from the repository's config files"
        );
        Ok(chosen
            .into_iter()
            .zip(created)
            .map(|((_, group, _), instance)| McpImported {
                source: group.server.candidate.source,
                key: group.server.candidate.key.clone(),
                env_refs: transport_env_refs(&instance.transport),
                instance,
            })
            .collect())
    }

    fn forget_secrets(&self, refs: &[String]) {
        for secret in refs {
            if let Err(err) = self.mcp.secrets.delete(secret) {
                tracing::warn!(%err, "could not delete an imported MCP secret");
            }
        }
    }
}
