//! Importing past agent sessions as chats (plan 01a29eb2): `sessionImport.*`.
//!
//! Nothing here runs on its own. A client's `scan` reads the agents' session folders and groups
//! them into the picker's rows; a client's `start` runs the import as a task of the daemon, so
//! `otd` and the app stay responsive, and `progress` reports it. `cancel` stops it before the next
//! session and keeps every chat already written. Whether the one-time card was dismissed is saved
//! beside the database.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ot_api::domain::{AccessDefaults, ChatAccess, DriverCapabilities, RepositoryId, UnixMillis};
use ot_api::{
    ApiError, SessionImportProgress, SessionImportRequest, SessionImportRow, SessionImportRowKind,
    SessionImportScan, SessionImportSkip, SessionImportSourceCount, SessionImportState,
};
use ot_git::Git;
use ot_session_import::claude::ClaudeSource;
use ot_session_import::codex::CodexSource;
use ot_session_import::pi::PiSource;
use ot_session_import::{
    Control, GitProbe, PickerRow, Placer, Report, RowKind, Scan, SessionMeta, SessionSource,
    import_sessions, imported_pairs, known_checkouts, scan,
};
use ot_store::StoreError;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "session-import.json";
/// The most warnings kept in the progress.
const MAX_WARNINGS: usize = 200;

/// What is saved. A missing field takes its default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    card_dismissed: bool,
}

#[derive(Debug, Default)]
struct Inner {
    saved: Saved,
    progress: SessionImportProgress,
    cancel: Option<CancellationToken>,
}

/// The import job's state and the saved dismissal.
#[derive(Debug)]
pub(crate) struct SessionImports {
    file: PathBuf,
    inner: Mutex<Inner>,
}

impl SessionImports {
    pub(crate) fn load(file: PathBuf) -> Self {
        let saved = load_json(&file, "session import file");
        Self {
            file,
            inner: Mutex::new(Inner {
                saved,
                ..Inner::default()
            }),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// An error from the import crate, with its causes (`{:#}` of an `anyhow::Error`).
fn internal(err: &impl std::fmt::Display) -> ApiError {
    ApiError::Internal(format!("{err:#}"))
}

fn api_row(row: &PickerRow) -> SessionImportRow {
    SessionImportRow {
        kind: match row.kind {
            RowKind::Repository => SessionImportRowKind::Repository,
            RowKind::NotGit => SessionImportRowKind::NotGit,
            RowKind::Missing => SessionImportRowKind::Missing,
        },
        path: row.path.to_string_lossy().into_owned(),
        repository_name: row.repository_name.clone(),
        registered: row.registered,
        sources: row
            .sources
            .iter()
            .map(|(source, sessions)| SessionImportSourceCount {
                source: source.clone(),
                sessions: count(*sessions),
            })
            .collect(),
        sessions: count(row.sessions),
        new_sessions: count(row.new),
        resumable: count(row.resumable),
        history_only: count(row.history_only),
        subfolder: count(row.subfolder),
        recent: count(row.recent),
        last_active: row.last_active.map(UnixMillis),
        preselected: row.preselected,
    }
}

/// `progress` with `base` (finished sources) and `report` (the running one) added up.
fn fill(progress: &mut SessionImportProgress, base: &Report, report: &Report) {
    progress.read = count(base.files + report.files);
    progress.imported = count(base.imported + report.imported);
    progress.appended = count(base.appended + report.appended);
    progress.upgraded = count(base.upgraded + report.upgraded);
    progress.history_only = count(base.history_only + report.history_only);
    let mut skipped: Vec<SessionImportSkip> = Vec::new();
    for (reason, n) in base.skipped.iter().chain(&report.skipped) {
        match skipped.iter_mut().find(|s| s.reason == *reason) {
            Some(found) => found.sessions += count(*n),
            None => skipped.push(SessionImportSkip {
                reason: reason.clone(),
                sessions: count(*n),
            }),
        }
    }
    progress.skipped = skipped;
    progress.warnings = base
        .warnings
        .iter()
        .chain(&report.warnings)
        .take(MAX_WARNINGS)
        .cloned()
        .collect();
}

/// Add `report` to `base`.
fn absorb(base: &mut Report, report: Report) {
    base.files += report.files;
    base.imported += report.imported;
    base.appended += report.appended;
    base.upgraded += report.upgraded;
    base.history_only += report.history_only;
    base.turns += report.turns;
    base.events += report.events;
    for (reason, n) in report.skipped {
        match base.skipped.iter_mut().find(|(r, _)| *r == reason) {
            Some((_, total)) => *total += n,
            None => base.skipped.push((reason, n)),
        }
    }
    base.warnings.extend(report.warnings);
}

impl Service {
    fn session_import_sources(&self) -> Vec<Arc<dyn SessionSource>> {
        let home = self
            .config
            .session_import_home
            .clone()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_default();
        vec![
            Arc::new(ClaudeSource::new(home.join(".claude").join("projects"))),
            Arc::new(CodexSource::new(home.join(".codex"))),
            Arc::new(PiSource::from_env(&home)),
        ]
    }

    /// Every source's sessions, cheaply (no transcript is parsed). A source with nothing on this
    /// machine finds none.
    async fn session_import_find(
        &self,
        sources: &[Arc<dyn SessionSource>],
    ) -> Result<Vec<(String, SessionMeta)>, ApiError> {
        let sources = sources.to_vec();
        tokio::task::spawn_blocking(move || {
            let mut found = Vec::new();
            for source in &sources {
                match source.find() {
                    Ok(metas) => {
                        found.extend(metas.into_iter().map(|m| (source.id().to_owned(), m)));
                    }
                    Err(err) => tracing::debug!(source = source.id(), %err, "no sessions found"),
                }
            }
            found
        })
        .await
        .map_err(|err| ApiError::Internal(format!("session search failed: {err}")))
    }

    async fn session_import_scan_of(
        &self,
        sessions: &[(String, SessionMeta)],
    ) -> Result<Scan, ApiError> {
        let known = known_checkouts(&self.store)
            .await
            .map_err(|err| internal(&err))?;
        let imported = imported_pairs(&self.store)
            .await
            .map_err(|err| internal(&err))?;
        let probe = GitProbe {
            git: Git::new("git"),
        };
        scan(&probe, &known, &imported, sessions, self.now().0)
            .await
            .map_err(|err| internal(&err))
    }

    /// `sessionImport.scan`: read-only.
    pub(crate) async fn session_import_scan(&self) -> Result<SessionImportScan, ApiError> {
        let sources = self.session_import_sources();
        let sessions = self.session_import_find(&sources).await?;
        let scanned = self.session_import_scan_of(&sessions).await?;
        let unimported: usize = scanned
            .rows
            .iter()
            .chain(&scanned.missing)
            .map(|row| row.new)
            .sum();
        Ok(SessionImportScan {
            rows: scanned.rows.iter().map(api_row).collect(),
            missing: scanned.missing.iter().map(api_row).collect(),
            no_folder: count(scanned.no_folder),
            has_unimported: unimported > 0,
            unimported: count(unimported),
            card_dismissed: self.session_imports.inner().saved.card_dismissed,
        })
    }

    /// `sessionImport.progress`: the job's state, with the search backlog read now.
    pub(crate) async fn session_import_progress(&self) -> Result<SessionImportProgress, ApiError> {
        let mut progress = self.session_imports.inner().progress.clone();
        progress.indexing = u64::try_from(
            self.store
                .search_dirty_count()
                .await
                .map_err(|err| ApiError::Internal(err.to_string()))?,
        )
        .unwrap_or(0);
        Ok(progress)
    }

    /// `sessionImport.start`: begin the job and return at once.
    pub(crate) async fn session_import_start(
        &self,
        request: SessionImportRequest,
    ) -> Result<SessionImportProgress, ApiError> {
        let cancel = CancellationToken::new();
        {
            let mut inner = self.session_imports.inner();
            if matches!(
                inner.progress.state,
                SessionImportState::Running | SessionImportState::Cancelling
            ) {
                return Err(ApiError::Invalid(
                    "a session import is already running".to_owned(),
                ));
            }
            inner.progress = SessionImportProgress {
                state: SessionImportState::Running,
                started_at: Some(self.now()),
                ..SessionImportProgress::default()
            };
            inner.cancel = Some(cancel.clone());
        }
        let service = self.clone();
        tokio::spawn(async move {
            let outcome = service.run_session_import(&request, &cancel).await;
            let mut inner = service.session_imports.inner();
            inner.cancel = None;
            inner.progress.finished_at = Some(service.now());
            match outcome {
                Ok(()) if cancel.is_cancelled() => {
                    inner.progress.state = SessionImportState::Cancelled;
                }
                Ok(()) => inner.progress.state = SessionImportState::Done,
                Err(err) => {
                    tracing::warn!(%err, "session import failed");
                    inner.progress.state = SessionImportState::Failed;
                    inner.progress.error = Some(err.to_string());
                }
            }
        });
        self.session_import_progress().await
    }

    async fn run_session_import(
        &self,
        request: &SessionImportRequest,
        cancel: &CancellationToken,
    ) -> Result<(), ApiError> {
        let sources = self.session_import_sources();
        let sessions = self.session_import_find(&sources).await?;
        let scanned = self.session_import_scan_of(&sessions).await?;
        let chosen: HashSet<PathBuf> = if request.all {
            scanned
                .rows
                .iter()
                .chain(&scanned.missing)
                .map(|row| row.path.clone())
                .collect()
        } else if request.folders.is_empty() {
            scanned
                .rows
                .iter()
                .filter(|row| row.preselected)
                .map(|row| row.path.clone())
                .collect()
        } else {
            request.folders.iter().map(PathBuf::from).collect()
        };
        let wanted: HashSet<(&str, &str)> = scanned
            .members
            .iter()
            .filter(|(path, source, _)| {
                chosen.contains(path)
                    && (request.sources.is_empty() || request.sources.contains(source))
            })
            .map(|(_, source, id)| (source.as_str(), id.as_str()))
            .collect();
        let mut by_source: HashMap<&str, Vec<SessionMeta>> = HashMap::new();
        let mut total = 0;
        for (source, meta) in &sessions {
            if wanted.contains(&(source.as_str(), meta.native_id.as_str())) {
                by_source.entry(source).or_default().push(meta.clone());
                total += 1;
            }
        }
        self.session_imports.inner().progress.total = count(total);

        let placer = Placer::new(Git::new("git"));
        let defaults = self
            .store
            .access_defaults()
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        let mut base = Report::default();
        for source in &sources {
            let Some(metas) = by_source.remove(source.id()) else {
                continue;
            };
            let imports = Arc::clone(&self.session_imports);
            let snapshot = base.clone();
            let on_session = move |report: &Report| {
                fill(&mut imports.inner().progress, &snapshot, report);
            };
            let caps = self.drivers.capabilities_of(source.id());
            let listed_model = |recorded: &str| self.drivers.listed_model(caps.as_ref()?, recorded);
            let default_access =
                |repository| Some(imported_access(&defaults, caps.as_ref()?, repository));
            let control = Control {
                cancel: Some(cancel),
                on_session: Some(&on_session),
                pause: self.config.session_import_pause,
                listed_model: Some(&listed_model),
                default_access: Some(&default_access),
            };
            let report = import_sessions(&self.store, &**source, metas, &placer, &control)
                .await
                .map_err(|err| internal(&err))?;
            absorb(&mut base, report);
            fill(
                &mut self.session_imports.inner().progress,
                &base,
                &Report::default(),
            );
            if cancel.is_cancelled() {
                break;
            }
        }
        Ok(())
    }

    /// Once: give the threads imported before imports took the default permission mode that mode,
    /// where they are still Supervised and apex has run no turn in them. `None` when it has
    /// already run.
    pub async fn raise_imported_access(&self) -> Result<Option<u64>, StoreError> {
        let defaults = self.store.access_defaults().await?;
        self.store
            .raise_imported_access(|driver, repository| {
                let caps = self.drivers.capabilities_of(driver)?;
                Some(imported_access(&defaults, &caps, repository))
            })
            .await
    }

    /// `sessionImport.cancel`: stop before the next session.
    pub(crate) async fn session_import_cancel(&self) -> Result<SessionImportProgress, ApiError> {
        {
            let mut inner = self.session_imports.inner();
            if inner.progress.state == SessionImportState::Running {
                if let Some(cancel) = &inner.cancel {
                    cancel.cancel();
                }
                inner.progress.state = SessionImportState::Cancelling;
            }
        }
        self.session_import_progress().await
    }

    /// `sessionImport.dismissCard`: remember it, across restarts.
    pub(crate) fn session_import_dismiss_card(&self) -> Result<(), ApiError> {
        let saved = Saved {
            card_dismissed: true,
        };
        let file: &Path = &self.session_imports.file;
        save_json(file, &saved)
            .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
        self.session_imports.inner().saved = saved;
        Ok(())
    }
}

/// The mode an imported thread of `repository` gets on the driver `caps` describes: the default for
/// the repository, lowered to what the driver offers, and Supervised when no default is set or the
/// driver offers nothing at or below it.
fn imported_access(
    defaults: &AccessDefaults,
    caps: &DriverCapabilities,
    repository: RepositoryId,
) -> ChatAccess {
    defaults
        .resolve(&[repository])
        .and_then(|(wanted, _)| caps.access_for(wanted))
        .unwrap_or(ChatAccess::Supervised)
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use ot_agents::Drivers;

    use super::*;

    #[test]
    fn a_driver_gets_the_highest_mode_it_offers_below_the_default() -> anyhow::Result<()> {
        let repository = RepositoryId::new_v7();
        let defaults = AccessDefaults {
            global: Some(ChatAccess::Auto),
            ..AccessDefaults::default()
        };
        let mut caps = Drivers::standard()
            .capabilities_of("claude")
            .context("claude")?;
        caps.access_modes = ChatAccess::WITHOUT_AUTO.to_vec();
        let got = imported_access(&defaults, &caps, repository);
        assert!(got != ChatAccess::Auto && !got.exceeds(ChatAccess::Auto));
        assert_eq!(Some(got), caps.access_for(ChatAccess::Auto));
        assert_ne!(got, ChatAccess::Supervised);

        // Nothing at or below the default: never a higher mode.
        caps.access_modes = vec![ChatAccess::FullAccess];
        assert_eq!(
            imported_access(&defaults, &caps, repository),
            ChatAccess::Supervised
        );
        Ok(())
    }
}
