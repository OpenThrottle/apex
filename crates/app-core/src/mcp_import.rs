//! Importing a repository's own MCP servers from its `.mcp.json` (OT plan 01a23052), on the
//! repository's screen.
//!
//! **Where it lives.** A part of [`crate::mcp_settings::McpSettings`]: its inputs are
//! [`McpInput`](crate::mcp_settings::McpInput) variants, its events travel as
//! `mcp_settings::Event`, and its [`McpImportView`] is the `import` field of the repository's
//! [`McpRepositoryView`](crate::mcp_settings::McpRepositoryView).
//!
//! **The flow.** Opening a repository's screen scans its MCP config files (`mcp.importScan`). When
//! they hold servers, the block offers "Import from .mcp.json" (with a "Changed since last import"
//! badge when a file changed). Opening it lists every server with a checkbox: new ones start
//! picked, ones that already exist start unpicked and say so. A picked server whose name is taken
//! gets a rename box; left empty, the daemon adds a `-2` suffix. "Import" sends the picks
//! (`mcp.import`); the servers come back on for this repository only.
//!
//! **Secrets.** A literal secret in the file is moved into the daemon's secret store by the
//! import; this model only ever sees its masked hint.

use std::collections::{BTreeMap, BTreeSet};

use ot_client::domain::{
    McpImportSource, McpImportValueKind, McpName, McpTransport, McpValue, RepositoryId,
};
use ot_client::{McpImportPick, McpImportScan, McpImported};

use crate::client::ClientFailure;
use crate::effect::Effect;

/// One server of the import list, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpImportRowView {
    /// `<file>:<key>`: what [`McpImportInput`]s name the row by.
    pub row_id: String,
    /// The file it is in, `.mcp.json`.
    pub source: String,
    pub key: String,
    /// "github (.mcp.json)".
    pub title: String,
    /// Every file a merged server was found in: ".mcp.json, .cursor/mcp.json". Only when it is
    /// in more than one.
    pub sources: Option<String>,
    /// "stdio: npx -y …" or "http: mcp.example.com".
    pub transport: String,
    /// "GITHUB_TOKEN ghp_…a3F9 → moves to the Keychain", one per secret field.
    pub secrets: Vec<String>,
    /// "Reads EXAMPLE_TOKEN from the environment".
    pub env_note: Option<String>,
    /// "Already added as linear".
    pub existing: Option<String>,
    pub picked: bool,
    /// The name box: shown when the proposed name is taken.
    pub rename: Option<McpImportRenameView>,
    pub warnings: Vec<String>,
    /// The rename box's accessible name: "Import github as".
    pub rename_label: String,
}

/// The rename box of a row whose name is taken.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpImportRenameView {
    pub text: String,
    /// "github-2": what an empty box imports it as.
    pub placeholder: String,
    pub error: Option<String>,
}

/// The import part of a repository's MCP block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpImportView {
    /// The repository it is for, as [`McpImportInput::Open`] takes it.
    pub repository_id: String,
    /// The repository's files hold servers: offer the action.
    pub available: bool,
    /// "Import from .mcp.json".
    pub action_label: String,
    /// "3 servers in .mcp.json".
    pub summary: Option<String>,
    /// "Changed since last import".
    pub changed_badge: Option<String>,
    /// The list is open.
    pub open: bool,
    pub loading: bool,
    pub rows: Vec<McpImportRowView>,
    /// Files that could not be read, and servers that cannot be imported.
    pub problems: Vec<String>,
    /// "Import 2 servers".
    pub import_label: String,
    pub can_import: bool,
    pub importing: bool,
    pub error: Option<String>,
    /// "Imported tools and remote-api. They are on for this repository."
    pub notice: Option<String>,
    /// The block's title: "Servers this repository configures".
    pub title: String,
    /// The button that closes the open list: "Cancel".
    pub cancel_label: String,
    /// Under the open list: what importing does.
    pub hint: String,
}

/// What the user can do with the import list. Sent as `McpInput::Import`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpImportInput {
    /// "Import from .mcp.json": open the list (and scan again).
    Open {
        repository_id: String,
    },
    Close,
    /// A row's checkbox.
    Pick {
        row_id: String,
        picked: bool,
    },
    /// A row's rename box.
    Rename {
        row_id: String,
        name: String,
    },
    /// "Import N servers".
    Import,
}

/// What can happen to the import list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpImportEvent {
    Scanned {
        repository_id: RepositoryId,
        scan: McpImportScan,
    },
    ScanFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    Imported {
        repository_id: RepositoryId,
        imported: Vec<McpImported>,
    },
    ImportFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
}

fn row_id(source: McpImportSource, key: &str) -> String {
    format!("{}:{key}", source.path())
}

/// The import list's model.
#[derive(Debug, Default)]
pub struct McpImport {
    /// The repository whose files were last scanned.
    repository: Option<RepositoryId>,
    scan: Option<McpImportScan>,
    scanning: bool,
    open: bool,
    importing: bool,
    /// Row ids picked; filled with the new servers on each scan.
    picked: BTreeSet<String>,
    renames: BTreeMap<String, String>,
    error: Option<String>,
    notice: Option<String>,
}

impl McpImport {
    /// The repository's screen opened: scan its files, unless that one was just scanned.
    pub(crate) fn opened(&mut self, repository_id: RepositoryId) -> Vec<Effect> {
        if self.repository != Some(repository_id) {
            *self = Self {
                repository: Some(repository_id),
                ..Self::default()
            };
        }
        self.scan()
    }

    /// An MCP server changed somewhere: what exists may have, so scan again.
    pub(crate) fn changed(&mut self) -> Vec<Effect> {
        if self.repository.is_some() && !self.importing {
            self.scan()
        } else {
            Vec::new()
        }
    }

    fn scan(&mut self) -> Vec<Effect> {
        match self.repository {
            Some(repository) if !self.scanning => {
                self.scanning = true;
                vec![Effect::ScanMcpImport { repository }]
            }
            _ => Vec::new(),
        }
    }

    /// `blocked` says why nothing can be changed (offline, a phone): then nothing is sent.
    pub(crate) fn input(&mut self, input: McpImportInput, blocked: bool) -> Vec<Effect> {
        match input {
            McpImportInput::Open { repository_id } => {
                let Ok(id) = repository_id.parse::<RepositoryId>() else {
                    return Vec::new();
                };
                // Offline, it opens once connected: the repository screen scans again then.
                let effects = if blocked {
                    if self.repository != Some(id) {
                        *self = Self {
                            repository: Some(id),
                            ..Self::default()
                        };
                    }
                    Vec::new()
                } else {
                    self.opened(id)
                };
                self.open = true;
                self.notice = None;
                self.error = None;
                effects
            }
            McpImportInput::Close => {
                self.open = false;
                self.error = None;
                Vec::new()
            }
            McpImportInput::Pick { row_id, picked } => {
                if picked {
                    self.picked.insert(row_id);
                } else {
                    self.picked.remove(&row_id);
                }
                Vec::new()
            }
            McpImportInput::Rename { row_id, name } => {
                self.renames.insert(row_id, name);
                Vec::new()
            }
            McpImportInput::Import => {
                if blocked || self.importing {
                    return Vec::new();
                }
                let (Some(repository), Some(picks)) = (self.repository, self.picks()) else {
                    return Vec::new();
                };
                if picks.is_empty() {
                    return Vec::new();
                }
                self.importing = true;
                self.error = None;
                self.notice = None;
                vec![Effect::ImportMcpServers { repository, picks }]
            }
        }
    }

    pub(crate) fn update(&mut self, event: McpImportEvent) -> Vec<Effect> {
        match event {
            McpImportEvent::Scanned {
                repository_id,
                scan,
            } => {
                if self.repository != Some(repository_id) {
                    return Vec::new();
                }
                self.scanning = false;
                self.error = None;
                let ids: BTreeSet<String> = scan
                    .candidates
                    .iter()
                    .map(|c| row_id(c.candidate.source, &c.candidate.key))
                    .collect();
                let known: BTreeSet<String> = self
                    .scan
                    .iter()
                    .flat_map(|old| old.candidates.iter())
                    .map(|c| row_id(c.candidate.source, &c.candidate.key))
                    .collect();
                // New servers start picked unless they already exist; gone ones drop out.
                self.picked.retain(|id| ids.contains(id));
                self.renames.retain(|id, _| ids.contains(id));
                for state in &scan.candidates {
                    let id = row_id(state.candidate.source, &state.candidate.key);
                    if !known.contains(&id) && state.existing.is_none() {
                        self.picked.insert(id);
                    }
                }
                self.scan = Some(scan);
                Vec::new()
            }
            McpImportEvent::ScanFailed {
                repository_id,
                failure,
            } => {
                if self.repository == Some(repository_id) {
                    self.scanning = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            McpImportEvent::Imported {
                repository_id,
                imported,
            } => {
                self.importing = false;
                if self.repository != Some(repository_id) {
                    return Vec::new();
                }
                let names: Vec<String> = imported
                    .iter()
                    .map(|i| i.instance.name.to_string())
                    .collect();
                self.notice = Some(format!(
                    "Imported {}. {} on for this repository.",
                    join_names(&names),
                    if names.len() == 1 {
                        "It is"
                    } else {
                        "They are"
                    }
                ));
                self.open = false;
                self.picked.clear();
                self.renames.clear();
                self.scan()
            }
            McpImportEvent::ImportFailed {
                repository_id,
                failure,
            } => {
                self.importing = false;
                if self.repository == Some(repository_id) {
                    self.error = failure.display();
                }
                Vec::new()
            }
        }
    }

    /// The picks to send, or `None` while a rename is not a valid name.
    fn picks(&self) -> Option<Vec<McpImportPick>> {
        let scan = self.scan.as_ref()?;
        let mut picks = Vec::new();
        for state in &scan.candidates {
            let id = row_id(state.candidate.source, &state.candidate.key);
            if !self.picked.contains(&id) {
                continue;
            }
            let name = match self.renames.get(&id).map(|n| n.trim()) {
                Some(text) if !text.is_empty() => {
                    if self.rename_problem(&id, text).is_some() {
                        return None;
                    }
                    Some(text.parse::<McpName>().ok()?)
                }
                _ => None,
            };
            picks.push(McpImportPick {
                source: state.candidate.source,
                key: state.candidate.key.clone(),
                name,
            });
        }
        Some(picks)
    }

    /// What is wrong with a row's rename: not a slug, or a name in use (by a server or another
    /// picked rename).
    fn rename_problem(&self, id: &str, text: &str) -> Option<String> {
        if text.parse::<McpName>().is_err() {
            return Some(
                "Use lower-case letters, digits and single hyphens, starting with a letter."
                    .to_owned(),
            );
        }
        let scan = self.scan.as_ref()?;
        let taken_by_server = scan.candidates.iter().any(|c| {
            c.name_taken && c.candidate.name.as_str() == text
                || c.existing.as_ref().is_some_and(|e| e.as_str() == text)
        });
        let taken_by_rename = self
            .renames
            .iter()
            .any(|(other, name)| other != id && self.picked.contains(other) && name.trim() == text);
        (taken_by_server || taken_by_rename).then(|| format!("{text} is already taken."))
    }

    /// The import part of the repository block. `blocked` disables it, as for every MCP control.
    #[must_use]
    pub fn view(&self, repository: RepositoryId, blocked: bool) -> McpImportView {
        let mut view = McpImportView {
            repository_id: repository.to_string(),
            action_label: "Import from .mcp.json".to_owned(),
            title: "Servers this repository configures".to_owned(),
            cancel_label: "Cancel".to_owned(),
            hint:
                "Each server is turned on for this repository only. Secrets move into the Keychain."
                    .to_owned(),
            ..McpImportView::default()
        };
        if self.repository != Some(repository) {
            return view;
        }
        view.error.clone_from(&self.error);
        view.notice.clone_from(&self.notice);
        view.loading = self.scanning && self.scan.is_none();
        let Some(scan) = &self.scan else {
            return view;
        };
        view.available = !scan.candidates.is_empty() && !blocked;
        if scan.any_changed() {
            view.changed_badge = Some("Changed since last import".to_owned());
        }
        if !scan.candidates.is_empty() {
            let files: BTreeSet<&str> = scan
                .candidates
                .iter()
                .flat_map(|c| {
                    let own = [c.candidate.source];
                    if c.sources.is_empty() {
                        own.to_vec()
                    } else {
                        c.sources.clone()
                    }
                })
                .map(|source| source.path())
                .collect();
            let count = scan.candidates.len();
            view.summary = Some(format!(
                "{count} server{} in {}",
                if count == 1 { "" } else { "s" },
                files.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        view.open = self.open;
        if !self.open {
            return view;
        }
        view.rows = scan
            .candidates
            .iter()
            .map(|state| {
                let candidate = &state.candidate;
                let id = row_id(candidate.source, &candidate.key);
                let picked = self.picked.contains(&id);
                let rename = (state.name_taken && picked).then(|| {
                    let text = self.renames.get(&id).cloned().unwrap_or_default();
                    McpImportRenameView {
                        error: (!text.trim().is_empty())
                            .then(|| self.rename_problem(&id, text.trim()))
                            .flatten(),
                        placeholder: format!("{}-2", candidate.name),
                        text,
                    }
                });
                let env = ot_client::domain::transport_env_refs(&candidate.transport);
                McpImportRowView {
                    row_id: id,
                    source: candidate.source.path().to_owned(),
                    key: candidate.key.clone(),
                    title: if state.sources.len() > 1 {
                        candidate.key.clone()
                    } else {
                        format!("{} ({})", candidate.key, candidate.source)
                    },
                    sources: (state.sources.len() > 1).then(|| {
                        state
                            .sources
                            .iter()
                            .map(|s| s.path())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }),
                    transport: transport_summary(&candidate.transport),
                    secrets: secret_lines(state),
                    env_note: (!env.is_empty())
                        .then(|| format!("Reads {} from the environment", env.join(", "))),
                    existing: state
                        .existing
                        .as_ref()
                        .map(|name| format!("Already added as {name}")),
                    picked,
                    rename,
                    warnings: candidate.warnings.clone(),
                    rename_label: format!("Import {} as", candidate.key),
                }
            })
            .collect();
        view.problems = scan
            .files
            .iter()
            .flat_map(|file| {
                file.error.iter().cloned().chain(
                    file.problems
                        .iter()
                        .map(move |p| format!("{} in {}: {}", p.key, file.source, p.reason)),
                )
            })
            .collect();
        let count = view.rows.iter().filter(|r| r.picked).count();
        view.import_label = if self.importing {
            "Importing\u{2026}".to_owned()
        } else {
            match count {
                0 => "Import".to_owned(),
                1 => "Import 1 server".to_owned(),
                n => format!("Import {n} servers"),
            }
        };
        view.importing = self.importing;
        view.can_import =
            !blocked && !self.importing && count > 0 && self.picks().is_some_and(|p| !p.is_empty());
        view
    }
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => "nothing".to_owned(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn transport_summary(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Stdio { command, args, .. } => {
            let mut parts = vec![command.as_str()];
            parts.extend(args.iter().map(String::as_str));
            format!("stdio: {}", parts.join(" "))
        }
        McpTransport::Http { url, .. } => format!("http: {url}"),
    }
}

/// One line per secret field: a literal moved to the Keychain (by its hint), or one to set after.
fn secret_lines(state: &ot_client::McpImportCandidateState) -> Vec<String> {
    state
        .candidate
        .fields
        .iter()
        .filter_map(|field| {
            let value = state
                .candidate
                .transport
                .fields()
                .into_iter()
                .find_map(|(f, v)| (f == field.field).then(|| v.clone()));
            let name = match &field.field {
                ot_client::domain::McpField::Env(name)
                | ot_client::domain::McpField::Header(name) => name,
            };
            match (field.kind, value) {
                (McpImportValueKind::Secret, Some(McpValue::Secret { hint, .. })) => Some(format!(
                    "{name} {} → moves to the Keychain",
                    hint.unwrap_or_else(|| "…".to_owned())
                )),
                (McpImportValueKind::Input, _) => Some(format!("{name}: set it after importing")),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{McpImportCandidate, McpInstanceId, mask_secret, parse_mcp_file};
    use ot_client::{McpImportCandidateState, McpImportFileState};

    use super::*;

    const TOKEN: &str = "ghp_PLACEHOLDERplaceholderPLACEHOLDER00";

    fn candidates() -> Vec<McpImportCandidate> {
        let text = format!(
            r#"{{"mcpServers": {{
                "tools": {{"command": "sh", "env": {{"GITHUB_TOKEN": "{TOKEN}"}}}},
                "linear": {{"type": "http", "url": "https://mcp.example.com/linear"}},
                "remote": {{"url": "https://mcp.example.com/r", "headers": {{"X": "${{VAR}}"}}}}
            }}}}"#
        );
        parse_mcp_file(McpImportSource::ClaudeCode, &text)
            .map(|p| p.servers.into_iter().map(|s| s.candidate).collect())
            .unwrap_or_default()
    }

    fn scan(repository_id: RepositoryId, changed: bool) -> McpImportScan {
        McpImportScan {
            repository_id,
            files: vec![McpImportFileState {
                source: McpImportSource::ClaudeCode,
                found: true,
                changed_since_import: changed,
                last_imported_at: None,
                error: None,
                problems: Vec::new(),
            }],
            candidates: candidates()
                .into_iter()
                .map(|candidate| {
                    let taken = candidate.key == "linear";
                    McpImportCandidateState {
                        existing: taken.then(|| candidate.name.clone()),
                        name_taken: taken,
                        sources: Vec::new(),
                        candidate,
                    }
                })
                .collect(),
        }
    }

    fn opened() -> (McpImport, RepositoryId) {
        let repo = RepositoryId::new_v7();
        let mut model = McpImport::default();
        assert_eq!(
            model.opened(repo),
            [Effect::ScanMcpImport { repository: repo }]
        );
        model.update(McpImportEvent::Scanned {
            repository_id: repo,
            scan: scan(repo, false),
        });
        (model, repo)
    }

    fn open(model: &mut McpImport, repo: RepositoryId) {
        model.input(
            McpImportInput::Open {
                repository_id: repo.to_string(),
            },
            false,
        );
        model.update(McpImportEvent::Scanned {
            repository_id: repo,
            scan: scan(repo, false),
        });
    }

    #[test]
    fn a_scan_offers_the_action_and_starts_new_servers_picked() {
        let (mut model, repo) = opened();
        let view = model.view(repo, false);
        assert!(view.available && !view.open);
        assert_eq!(view.summary.as_deref(), Some("3 servers in .mcp.json"));
        assert_eq!(view.changed_badge, None);
        open(&mut model, repo);
        let view = model.view(repo, false);
        let picked: Vec<(&str, bool)> = view
            .rows
            .iter()
            .map(|r| (r.key.as_str(), r.picked))
            .collect();
        assert_eq!(
            picked,
            [("linear", false), ("remote", true), ("tools", true)]
        );
        assert_eq!(
            view.rows[0].existing.as_deref(),
            Some("Already added as linear")
        );
        assert_eq!(view.import_label, "Import 2 servers");
        assert!(view.can_import);
        let tools = &view.rows[2];
        assert_eq!(
            tools.secrets,
            [format!(
                "GITHUB_TOKEN {} → moves to the Keychain",
                mask_secret(TOKEN)
            )]
        );
        assert!(!format!("{view:?}").contains(TOKEN));
        assert_eq!(
            view.rows[1].env_note.as_deref(),
            Some("Reads VAR from the environment")
        );
        // Another repository's screen sees nothing of it.
        assert!(!model.view(RepositoryId::new_v7(), false).available);
    }

    #[test]
    fn the_block_carries_its_own_words_and_names_each_rename_box() {
        let (mut model, repo) = opened();
        let closed = model.view(repo, false);
        assert_eq!(closed.title, "Servers this repository configures");
        assert_eq!(closed.cancel_label, "Cancel");
        assert!(closed.hint.starts_with("Each server is turned on"));
        open(&mut model, repo);
        let view = model.view(repo, false);
        assert_eq!(view.rows[0].rename_label, "Import linear as");
    }

    #[test]
    fn the_import_button_says_importing_while_it_works() {
        let (mut model, repo) = opened();
        open(&mut model, repo);
        model.importing = true;
        let view = model.view(repo, false);
        assert_eq!(view.import_label, "Importing\u{2026}");
    }

    #[test]
    fn a_changed_file_shows_a_badge() {
        let (mut model, repo) = opened();
        model.update(McpImportEvent::Scanned {
            repository_id: repo,
            scan: scan(repo, true),
        });
        assert_eq!(
            model.view(repo, false).changed_badge.as_deref(),
            Some("Changed since last import")
        );
    }

    #[test]
    fn picking_a_taken_name_offers_a_rename() {
        let (mut model, repo) = opened();
        open(&mut model, repo);
        let linear = row_id(McpImportSource::ClaudeCode, "linear");
        model.input(
            McpImportInput::Pick {
                row_id: linear.clone(),
                picked: true,
            },
            false,
        );
        let view = model.view(repo, false);
        let rename = view.rows[0].rename.clone().unwrap_or_default();
        assert_eq!(rename.placeholder, "linear-2");
        assert_eq!(view.import_label, "Import 3 servers");

        model.input(
            McpImportInput::Rename {
                row_id: linear.clone(),
                name: "Bad Name".to_owned(),
            },
            false,
        );
        let view = model.view(repo, false);
        assert!(
            view.rows[0]
                .rename
                .as_ref()
                .is_some_and(|r| r.error.is_some())
        );
        assert!(!view.can_import, "a bad rename blocks the import");
        assert!(model.input(McpImportInput::Import, false).is_empty());

        model.input(
            McpImportInput::Rename {
                row_id: linear,
                name: "linear-repo".to_owned(),
            },
            false,
        );
        let effects = model.input(McpImportInput::Import, false);
        let [Effect::ImportMcpServers { repository, picks }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert_eq!(*repository, repo);
        let names: Vec<(String, Option<String>)> = picks
            .iter()
            .map(|p| (p.key.clone(), p.name.as_ref().map(ToString::to_string)))
            .collect();
        assert_eq!(
            names,
            [
                ("linear".to_owned(), Some("linear-repo".to_owned())),
                ("remote".to_owned(), None),
                ("tools".to_owned(), None),
            ]
        );
        assert!(model.view(repo, false).importing);
    }

    #[test]
    fn importing_closes_the_list_and_scans_again() {
        let (mut model, repo) = opened();
        open(&mut model, repo);
        model.input(
            McpImportInput::Pick {
                row_id: row_id(McpImportSource::ClaudeCode, "remote"),
                picked: false,
            },
            false,
        );
        let effects = model.input(McpImportInput::Import, false);
        let [Effect::ImportMcpServers { picks, .. }] = effects.as_slice() else {
            panic!("an import");
        };
        assert_eq!(picks.len(), 1);
        let Some(tools) = candidates().into_iter().find(|c| c.key == "tools") else {
            panic!("tools");
        };
        let instance = ot_client::domain::McpInstance {
            id: McpInstanceId::new_v7(),
            name: tools.name.clone(),
            preset_key: None,
            transport: tools.transport.clone(),
            auth: ot_client::domain::McpAuth::Static,
            allowed_tools: vec!["*".to_owned()],
            builtin: false,
            created_at: ot_client::domain::UnixMillis(0),
            updated_at: ot_client::domain::UnixMillis(0),
        };
        let effects = model.update(McpImportEvent::Imported {
            repository_id: repo,
            imported: vec![McpImported {
                source: McpImportSource::ClaudeCode,
                key: "tools".to_owned(),
                instance,
                env_refs: Vec::new(),
            }],
        });
        assert_eq!(effects, [Effect::ScanMcpImport { repository: repo }]);
        let view = model.view(repo, false);
        assert!(!view.open);
        assert_eq!(
            view.notice.as_deref(),
            Some("Imported tools. It is on for this repository.")
        );
    }

    #[test]
    fn offline_or_on_a_phone_nothing_is_sent() {
        let (mut model, repo) = opened();
        assert!(
            model
                .input(
                    McpImportInput::Open {
                        repository_id: repo.to_string()
                    },
                    true
                )
                .is_empty()
        );
        assert!(!model.view(repo, true).available);
        open(&mut model, repo);
        assert!(model.input(McpImportInput::Import, true).is_empty());
        assert!(!model.view(repo, true).can_import);
    }

    #[test]
    fn a_failed_import_says_why_and_keeps_the_picks() {
        let (mut model, repo) = opened();
        open(&mut model, repo);
        model.input(McpImportInput::Import, false);
        model.update(McpImportEvent::ImportFailed {
            repository_id: repo,
            failure: ClientFailure::new(crate::client::FailureKind::Invalid, "name taken"),
        });
        let view = model.view(repo, false);
        assert!(view.error.is_some());
        assert!(view.can_import && view.open);
    }
}
