//! Settings › Import (plan 01a29eb2): the picker that turns past agent sessions into chats, the
//! import's progress, and the one-time card that offers it.
//!
//! otd scans the agents' own session folders and groups what it finds into rows, one per
//! repository across all sources. The user picks whole rows (never single sessions); a row with 3
//! or more sessions in the last 30 days starts ticked. Import is a job in otd: this model starts
//! it, follows its progress while it runs, and says the result in a toast once the user has left
//! the page. No agent is named here: the names come from the driver list.

use std::collections::BTreeMap;
use std::time::Duration;

use ot_client::domain::DriverCapabilities;
use ot_client::{
    SessionImportProgress, SessionImportRow, SessionImportRowKind, SessionImportScan,
    SessionImportState,
};

use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::toasts::Toast;

/// How often a running import is asked how far it got.
const POLL: Duration = Duration::from_millis(800);
/// The key a toast about the import carries, so each replaces the last in place.
const TOAST_KEY: &str = "session-import";

/// What the user can do on the page and on the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionImportInput {
    /// The page was shown: scan, and pick up an import that already runs.
    Open,
    SearchChanged {
        text: String,
    },
    /// The Pre-selected / All switch.
    ModeChanged {
        all: bool,
    },
    /// Tick or untick a whole row.
    ToggleRow {
        path: String,
    },
    /// Open or close "Folders no longer on this Mac".
    ToggleMissing,
    Start,
    Cancel,
    /// Dismiss the one-time card for good.
    DismissCard,
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(SessionImportInput),
    Scanned(Box<SessionImportScan>),
    ScanFailed(ClientFailure),
    /// The job started, or its progress was read.
    Progress(Box<SessionImportProgress>),
    StartFailed(ClientFailure),
    /// Progress could not be read.
    ProgressFailed(ClientFailure),
}

/// One agent's sessions in a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionImportSourceView {
    /// The agent's name from the driver list.
    pub name: String,
    pub sessions: u32,
}

/// One picker row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionImportRowView {
    /// What `ToggleRow` takes.
    pub path: String,
    /// The repository's name when it is registered, else the folder's name.
    pub title: String,
    /// The folder, in full.
    pub path_label: String,
    pub ticked: bool,
    pub sources: Vec<SessionImportSourceView>,
    /// "12 sessions".
    pub sessions_label: String,
    pub last_active_ms: Option<i64>,
    /// "Registered", "Will be added", "Not a Git repository" or "No longer on this Mac".
    pub note: String,
    /// "4 history only: ran in a subfolder"; `None` when every session resumes.
    pub history_note: Option<String>,
}

/// The import's progress, as the page draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionImportProgressView {
    pub running: bool,
    pub cancelling: bool,
    /// "Reading sessions: 120 of 400".
    pub label: String,
    /// 0 to 100.
    pub percent: u32,
    /// "Indexing 12 chats for search"; `None` when nothing waits for the index.
    pub indexing_label: Option<String>,
    /// What the finished import did, or why it failed.
    pub result: Option<String>,
    pub warnings: Vec<String>,
    pub can_cancel: bool,
}

/// The page, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionImportView {
    /// "Import 412 sessions from 9 repositories"; "Nothing ticked" when none is.
    pub header: String,
    pub import_label: String,
    pub can_import: bool,
    pub disabled_reason: Option<String>,
    pub search: String,
    pub search_placeholder: String,
    /// The Pre-selected / All switch is on All.
    pub all: bool,
    pub rows: Vec<SessionImportRowView>,
    /// Said instead of the rows while they load, or when there is nothing to show.
    pub note: Option<String>,
    /// "Folders no longer on this Mac (3)"; `None` when there are none (or the switch is on
    /// Pre-selected).
    pub missing_heading: Option<String>,
    pub missing_open: bool,
    pub missing: Vec<SessionImportRowView>,
    pub progress: Option<SessionImportProgressView>,
    pub error: Option<String>,
}

/// The one-time card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionImportCardView {
    /// "Found 214 sessions from Claude Code, Codex and Pi in 9 folders."
    pub message: String,
    /// "Import…": opens Settings › Import.
    pub action_label: String,
    pub dismiss_label: String,
}

/// The page's model.
#[derive(Debug, Default)]
pub struct SessionImport {
    online: bool,
    scan: Option<SessionImportScan>,
    scanning: bool,
    /// A scan has been asked for since the app started (the card's).
    scan_asked: bool,
    scan_error: Option<String>,
    search: String,
    all: bool,
    /// Rows the user ticked or unticked, by path; the rest follow `preselected`.
    ticks: BTreeMap<String, bool>,
    missing_open: bool,
    progress: Option<SessionImportProgress>,
    starting: bool,
    error: Option<String>,
    /// The card was dismissed here, ahead of otd saying so.
    card_dismissed: bool,
}

fn plural(n: u32, one: &str, many: &str) -> String {
    let digits = n.to_string();
    let mut grouped = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{grouped} {}", if n == 1 { one } else { many })
}

fn running(progress: &SessionImportProgress) -> bool {
    matches!(
        progress.state,
        SessionImportState::Running | SessionImportState::Cancelling
    )
}

/// "Claude Code, Codex and Pi".
fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn folder_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

impl SessionImport {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.scanning = false;
            self.starting = false;
        }
    }

    /// The first scan of an app run, for the one-time card: asked once the daemon is reachable.
    pub(crate) fn card_check(&mut self) -> Vec<Effect> {
        if !self.online || self.scan_asked || self.card_dismissed {
            return Vec::new();
        }
        self.scan_asked = true;
        // The card names the agents from the driver list, so that is read too.
        vec![Effect::LoadSessionImportScan, Effect::LoadAgents]
    }

    fn running(&self) -> bool {
        self.progress.as_ref().is_some_and(running)
    }

    fn name_of(capabilities: &[DriverCapabilities], source: &str) -> String {
        capabilities
            .iter()
            .find(|driver| driver.id == source)
            .map_or_else(|| source.to_owned(), |driver| driver.name.clone())
    }

    fn rows(&self) -> impl Iterator<Item = &SessionImportRow> {
        self.scan
            .iter()
            .flat_map(|scan| scan.rows.iter().chain(scan.missing.iter()))
    }

    fn ticked(&self, row: &SessionImportRow) -> bool {
        self.ticks
            .get(&row.path)
            .copied()
            .unwrap_or(row.preselected)
    }

    /// The paths of the ticked rows.
    fn ticked_paths(&self) -> Vec<String> {
        self.rows()
            .filter(|row| self.ticked(row))
            .map(|row| row.path.clone())
            .collect()
    }

    pub fn update(&mut self, event: Event, on_page: bool) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Scanned(scan) => {
                self.scanning = false;
                self.scan_error = None;
                self.scan = Some(*scan);
                Vec::new()
            }
            Event::ScanFailed(failure) => {
                self.scanning = false;
                self.scan_error = Some(failure.message);
                Vec::new()
            }
            Event::Progress(progress) => {
                let progress = *progress;
                self.starting = false;
                let was_running = self.running();
                let now_running = running(&progress);
                let mut effects = Vec::new();
                if now_running {
                    if !on_page {
                        effects.push(Effect::Toast(
                            Toast::info(format!(
                                "Importing sessions: {} of {} read",
                                progress.read, progress.total
                            ))
                            .with_key(TOAST_KEY),
                        ));
                    }
                    effects.push(Effect::PollSessionImport { delay: POLL });
                } else if was_running {
                    // What it wrote changes the rows' "new" counts and the card.
                    effects.push(Effect::LoadSessionImportScan);
                    if !on_page {
                        effects.push(Effect::Toast(Self::finished_toast(&progress)));
                    }
                }
                self.progress = Some(progress);
                effects
            }
            Event::StartFailed(failure) => {
                self.starting = false;
                self.error = Some(failure.message);
                Vec::new()
            }
            Event::ProgressFailed(failure) => {
                self.error = Some(failure.message);
                Vec::new()
            }
        }
    }

    fn finished_toast(progress: &SessionImportProgress) -> Toast {
        match progress.state {
            SessionImportState::Failed => Toast::error(
                "Importing sessions failed",
                progress.error.clone().unwrap_or_default(),
            )
            .with_key(TOAST_KEY),
            SessionImportState::Cancelled => Toast::info(format!(
                "Import stopped: {} kept",
                plural(progress.imported, "chat", "chats")
            ))
            .with_key(TOAST_KEY),
            _ => Toast::success(format!(
                "Imported {}",
                plural(progress.imported + progress.appended, "chat", "chats")
            ))
            .with_key(TOAST_KEY),
        }
    }

    fn input(&mut self, input: SessionImportInput) -> Vec<Effect> {
        match input {
            SessionImportInput::Open => {
                if !self.online {
                    return Vec::new();
                }
                self.scanning = true;
                self.scan_asked = true;
                self.scan_error = None;
                // An import started earlier (or before the app restarted) is picked up.
                vec![
                    Effect::LoadSessionImportScan,
                    Effect::PollSessionImport {
                        delay: Duration::ZERO,
                    },
                ]
            }
            SessionImportInput::SearchChanged { text } => {
                self.search = text;
                Vec::new()
            }
            SessionImportInput::ModeChanged { all } => {
                self.all = all;
                Vec::new()
            }
            SessionImportInput::ToggleRow { path } => {
                if self.running() || self.starting {
                    return Vec::new();
                }
                let now = self
                    .rows()
                    .find(|row| row.path == path)
                    .map(|row| self.ticked(row));
                if let Some(now) = now {
                    self.ticks.insert(path, !now);
                }
                Vec::new()
            }
            SessionImportInput::ToggleMissing => {
                self.missing_open = !self.missing_open;
                Vec::new()
            }
            SessionImportInput::Start => {
                let folders = self.ticked_paths();
                if !self.online || self.running() || self.starting || folders.is_empty() {
                    return Vec::new();
                }
                self.starting = true;
                self.error = None;
                // The card has done its job once an import starts: it never comes back.
                self.card_dismissed = true;
                vec![
                    Effect::StartSessionImport { folders },
                    Effect::DismissSessionImportCard,
                ]
            }
            SessionImportInput::Cancel => {
                if !self.online || !self.running() {
                    return Vec::new();
                }
                vec![Effect::CancelSessionImport]
            }
            SessionImportInput::DismissCard => {
                self.card_dismissed = true;
                if self.online {
                    vec![Effect::DismissSessionImportCard]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn row_view(
        &self,
        row: &SessionImportRow,
        capabilities: &[DriverCapabilities],
    ) -> SessionImportRowView {
        let title = row
            .repository_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| folder_name(&row.path).to_owned());
        let (note, reason) = match row.kind {
            SessionImportRowKind::Repository if row.registered => {
                ("Registered", "ran in a subfolder")
            }
            SessionImportRowKind::Repository => ("Will be added", "ran in a subfolder"),
            SessionImportRowKind::NotGit => ("Not a Git repository", "not a Git repository"),
            SessionImportRowKind::Missing => (
                "No longer on this Mac",
                "the folder is no longer on this Mac",
            ),
        };
        SessionImportRowView {
            path: row.path.clone(),
            title,
            path_label: row.path.clone(),
            ticked: self.ticked(row),
            sources: row
                .sources
                .iter()
                .map(|source| SessionImportSourceView {
                    name: Self::name_of(capabilities, &source.source),
                    sessions: source.sessions,
                })
                .collect(),
            sessions_label: plural(row.sessions, "session", "sessions"),
            last_active_ms: row.last_active.map(|at| at.0),
            note: note.to_owned(),
            history_note: (row.history_only > 0)
                .then(|| format!("{} history only: {reason}", row.history_only)),
        }
    }

    fn progress_view(&self) -> Option<SessionImportProgressView> {
        let progress = self.progress.as_ref()?;
        if progress.state == SessionImportState::Idle {
            return None;
        }
        let running = running(progress);
        let percent = if progress.total == 0 {
            0
        } else {
            (u64::from(progress.read) * 100 / u64::from(progress.total)).min(100) as u32
        };
        let indexing_label = (progress.indexing > 0).then(|| {
            format!(
                "Indexing {} for search",
                plural(
                    u32::try_from(progress.indexing).unwrap_or(u32::MAX),
                    "chat",
                    "chats"
                )
            )
        });
        let label = match progress.state {
            SessionImportState::Cancelling => format!(
                "Stopping after this session: {} of {} read",
                progress.read, progress.total
            ),
            _ => format!("Reading sessions: {} of {}", progress.read, progress.total),
        };
        let result = match progress.state {
            SessionImportState::Done => {
                let mut text = format!("Imported {}", plural(progress.imported, "chat", "chats"));
                if progress.appended > 0 {
                    text.push_str(&format!(", added turns to {}", progress.appended));
                }
                if progress.upgraded > 0 {
                    text.push_str(&format!(", made {} resumable", progress.upgraded));
                }
                if progress.history_only > 0 {
                    text.push_str(&format!(", {} as history only", progress.history_only));
                }
                text.push('.');
                Some(text)
            }
            SessionImportState::Cancelled => Some(format!(
                "Stopped: {} kept.",
                plural(progress.imported, "chat", "chats")
            )),
            SessionImportState::Failed => Some(
                progress
                    .error
                    .clone()
                    .unwrap_or_else(|| "The import failed.".to_owned()),
            ),
            _ => None,
        };
        Some(SessionImportProgressView {
            running,
            cancelling: progress.state == SessionImportState::Cancelling,
            label,
            percent,
            indexing_label,
            result,
            warnings: progress.warnings.iter().take(3).cloned().collect(),
            can_cancel: self.online && progress.state == SessionImportState::Running,
        })
    }

    #[must_use]
    pub fn view(&self, capabilities: &[DriverCapabilities]) -> SessionImportView {
        let needle = self.search.trim().to_lowercase();
        let shown = |row: &&SessionImportRow| {
            let matches = needle.is_empty()
                || row.path.to_lowercase().contains(&needle)
                || row
                    .repository_name
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase().contains(&needle));
            matches && (self.all || row.preselected || self.ticked(row))
        };
        let rows: Vec<SessionImportRowView> = self
            .scan
            .iter()
            .flat_map(|scan| scan.rows.iter())
            .filter(shown)
            .map(|row| self.row_view(row, capabilities))
            .collect();
        let missing: Vec<SessionImportRowView> = self
            .scan
            .iter()
            .flat_map(|scan| scan.missing.iter())
            .filter(|row| self.all || self.ticked(row))
            .filter(shown)
            .map(|row| self.row_view(row, capabilities))
            .collect();
        let ticked: Vec<&SessionImportRow> = self.rows().filter(|row| self.ticked(row)).collect();
        let sessions: u32 = ticked.iter().map(|row| row.sessions).sum();
        let header = if ticked.is_empty() {
            "Nothing ticked".to_owned()
        } else {
            format!(
                "Import {} from {}",
                plural(sessions, "session", "sessions"),
                plural(
                    u32::try_from(ticked.len()).unwrap_or(u32::MAX),
                    "repository",
                    "repositories"
                )
            )
        };
        let busy = self.running() || self.starting;
        let disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if busy {
            Some("An import is running".to_owned())
        } else if ticked.is_empty() {
            Some("Tick at least one repository".to_owned())
        } else {
            None
        };
        let note = match &self.scan {
            None if self.scan_error.is_some() => None,
            None => Some("Looking for agent sessions…".to_owned()),
            Some(scan) if scan.rows.is_empty() && scan.missing.is_empty() => {
                Some("No past agent sessions were found on this Mac.".to_owned())
            }
            Some(_) if rows.is_empty() && missing.is_empty() && !needle.is_empty() => {
                Some(format!("No folder matches \u{201c}{}\u{201d}.", self.search.trim()))
            }
            Some(_) if rows.is_empty() && !self.all => Some(
                "No repository has 3 or more sessions in the last 30 days. Switch to All to pick one."
                    .to_owned(),
            ),
            Some(_) => None,
        };
        let missing_total = self.scan.as_ref().map_or(0, |scan| scan.missing.len());
        let missing_heading = (self.all && missing_total > 0)
            .then(|| format!("Folders no longer on this Mac ({missing_total})"));
        SessionImportView {
            header,
            import_label: if self.starting {
                "Starting…".to_owned()
            } else if self.running() {
                "Importing…".to_owned()
            } else {
                "Import".to_owned()
            },
            can_import: disabled_reason.is_none(),
            disabled_reason,
            search: self.search.clone(),
            search_placeholder: "Search by folder or repository".to_owned(),
            all: self.all,
            rows,
            note,
            missing_heading,
            missing_open: self.missing_open,
            missing,
            progress: self.progress_view(),
            error: self.error.clone().or_else(|| self.scan_error.clone()),
        }
    }

    /// The one-time card: shown once, until it is dismissed (here, or in a past run: otd keeps
    /// that), while sessions not imported yet exist.
    #[must_use]
    pub fn card(&self, capabilities: &[DriverCapabilities]) -> Option<SessionImportCardView> {
        let scan = self.scan.as_ref()?;
        // Without the driver list the agents would show as ids: wait for it.
        if capabilities.is_empty() {
            return None;
        }
        if self.card_dismissed || scan.card_dismissed || !scan.has_unimported || self.running() {
            return None;
        }
        let mut names: Vec<String> = Vec::new();
        for row in scan.rows.iter().chain(scan.missing.iter()) {
            for source in &row.sources {
                let name = Self::name_of(capabilities, &source.source);
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        let folders = u32::try_from(scan.rows.len() + scan.missing.len()).unwrap_or(u32::MAX);
        Some(SessionImportCardView {
            message: format!(
                "Found {} from {} in {}.",
                plural(scan.unimported, "session", "sessions"),
                join_names(&names),
                plural(folders, "folder", "folders"),
            ),
            action_label: "Import…".to_owned(),
            dismiss_label: "Dismiss".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests;
