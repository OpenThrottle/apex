//! A project's folders (OT plan a2a61f62, extends ADR-24): the folders the project's repositories
//! are found in, added from a native folder panel, a `.code-workspace` file or a typed path,
//! scanned again on demand and removed with a confirmation.
//!
//! The model sits inside the project's detail ([`crate::projects::ProjectDetailScreen`]) and its
//! view is that screen's `folders`. A `root` folder is scanned for the repositories up to three
//! levels below it; an `external` folder is one repository kept wherever it lives. Every change is the
//! daemon's (`project.addFolder`, `.importWorkspace`, `.removeFolder`, `.rescanFolders`); this
//! model holds what the user is doing, shows what came back (a toast and, for an import, the list
//! of entries that were refused) and reloads the catalog, since the project's repositories moved.
//!
//! Which folder a repository came from is not on the wire, so the repository count of a folder is
//! derived from the repositories' primary checkouts: a `root` folder holds the project's
//! repositories whose checkout sits directly in it, an `external` folder is one.
//!
//! **Missing.** A checkout whose folder is gone is `Checkout::missing_since`. A repository whose
//! primary checkout is missing is marked "Missing" in the project's repository list and left out
//! of every picker ([`missing_repositories`]).

use std::collections::HashSet;

use ot_client::ProjectSummary;
use ot_client::domain::{
    Checkout, CheckoutKind, DiscoveryReport, PROJECT_FOLDER_CAP, ProjectFolder, ProjectFolderId,
    ProjectFolderKind, ProjectId, RefusedFolder, RefusedFolderReason, RepositoryId,
    WorkspaceImport,
};

use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, count_of, folder_cap_sentence, repository_cap_sentence};
use crate::effect::Effect;
use crate::toasts::Toast;

/// The repositories that cannot be used now: a primary checkout whose folder is gone, or (with no
/// primary checkout) every checkout gone. Pickers leave these out.
#[must_use]
pub fn missing_repositories(checkouts: &[Checkout]) -> HashSet<RepositoryId> {
    let mut repositories: HashSet<RepositoryId> = HashSet::new();
    for id in checkouts.iter().map(|c| c.repository_id) {
        repositories.insert(id);
    }
    repositories
        .into_iter()
        .filter(|id| {
            let mine: Vec<&Checkout> = checkouts
                .iter()
                .filter(|c| c.repository_id == *id)
                .collect();
            let primaries: Vec<&&Checkout> = mine
                .iter()
                .filter(|c| c.kind == CheckoutKind::Primary)
                .collect();
            if primaries.is_empty() {
                mine.iter().all(|c| c.missing_since.is_some())
            } else {
                primaries.iter().any(|c| c.missing_since.is_some())
            }
        })
        .collect()
}

/// What the user can do with the project's folders. A UI sends these through
/// `Intent::ProjectFolders`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderInput {
    /// "Add folder": with `uses_panel`, the view's `add_panel_request` changes and the shell opens
    /// its native folder panel; otherwise the UI asks for a path and sends
    /// [`FolderInput::FolderChosen`].
    AddFolder,
    /// A folder (an absolute path): what the panel returned, or what was typed.
    FolderChosen {
        path: String,
    },
    /// "Import workspace": like [`FolderInput::AddFolder`], for a `.code-workspace` file.
    ImportWorkspace,
    /// A `.code-workspace` file (an absolute path).
    WorkspaceChosen {
        path: String,
    },
    /// The native panel was dismissed without a choice.
    PanelCancelled,
    /// A folder's remove button: asks for confirmation first (`remove_confirm`).
    RemoveFolder {
        folder_id: String,
    },
    ConfirmRemoveFolder,
    CancelRemoveFolder,
    /// Scan the root folders again.
    Rescan,
    /// Close the result list (`result`).
    DismissResult,
}

/// What can happen to the project's folders.
// Moved into the update once, never stored: boxing the big variant would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The project came into view (or refreshed): read its folders and the checkouts.
    Load,
    Input(FolderInput),
    Loaded {
        project_id: ProjectId,
        folders: Vec<ProjectFolder>,
        checkouts: Vec<Checkout>,
    },
    LoadFailed {
        project_id: ProjectId,
        failure: ClientFailure,
    },
    Added {
        project_id: ProjectId,
        path: String,
        outcome: Result<Added, ClientFailure>,
    },
    Imported {
        project_id: ProjectId,
        path: String,
        outcome: Result<Imported, ClientFailure>,
    },
    Removed {
        project_id: ProjectId,
        folder_id: ProjectFolderId,
        path: String,
        outcome: Result<ProjectSummary, ClientFailure>,
    },
    Rescanned {
        project_id: ProjectId,
        outcome: Result<Vec<DiscoveryReport>, ClientFailure>,
    },
}

/// `project.addFolder` answered, with how many repositories the project had before and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Added {
    pub folder: ProjectFolder,
    pub repositories_before: u32,
    pub repositories_after: u32,
}

/// `project.importWorkspace` answered, with the project's repository counts around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub import: WorkspaceImport,
    pub repositories_before: u32,
    pub repositories_after: u32,
}

/// One folder, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRowView {
    pub id: String,
    pub path: String,
    /// "Root" (scanned for repositories) or "External" (one repository).
    pub kind_label: String,
    pub is_root: bool,
    /// How many of the project's repositories sit in it, when the checkouts are known.
    pub repository_count: Option<u32>,
    /// "3 repositories".
    pub repositories_label: Option<String>,
    /// The folder is gone from disk.
    pub missing: bool,
    /// "Not found on disk" when it is.
    pub missing_label: Option<String>,
    pub can_remove: bool,
    pub remove_disabled_reason: Option<String>,
}

/// One entry of a workspace file that was not added, with why in plain words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRefusalView {
    pub path: String,
    pub reason: String,
}

/// What an add, import or rescan left to read: kept until `DismissResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderResultView {
    /// "Workspace imported", "Folders scanned".
    pub title: String,
    /// "Added 3 repositories".
    pub summary: String,
    /// The entries that were refused (an import's), each with its reason.
    pub refused: Vec<FolderRefusalView>,
    /// Failures the scan went past.
    pub warnings: Vec<String>,
}

/// The confirmation before a folder is removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRemoveConfirmView {
    pub folder_id: String,
    pub path: String,
    pub repository_count: Option<u32>,
    /// "Remove /Users/me/code from this project? Up to 3 repositories will be unlinked."
    pub message: String,
    pub confirm_label: String,
}

/// The project's folders, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFoldersView {
    /// Oldest first.
    pub folders: Vec<FolderRowView>,
    /// "3 folders".
    pub folders_label: String,
    pub empty_message: Option<String>,
    pub loading: bool,
    /// The client is on the daemon's machine: open the native panel when a request counter
    /// changes. Otherwise ask for a path.
    pub uses_panel: bool,
    /// Open the native folder panel whenever this changes (0 is never); answer with
    /// `FolderChosen` or `PanelCancelled`.
    pub add_panel_request: u64,
    /// Open the native file panel for a `.code-workspace` whenever this changes; answer with
    /// `WorkspaceChosen` or `PanelCancelled`.
    pub import_panel_request: u64,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub can_import: bool,
    pub can_rescan: bool,
    pub rescan_disabled_reason: Option<String>,
    /// What is running: "Adding the folder…".
    pub working: Option<String>,
    pub remove_confirm: Option<FolderRemoveConfirmView>,
    pub result: Option<FolderResultView>,
    /// A failure to show beside the list (it is also a toast).
    pub error: Option<String>,
    pub stale: bool,
}

/// What is in flight.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Working {
    Adding,
    Importing,
    Removing,
    Scanning,
}

impl Working {
    const fn label(&self) -> &'static str {
        match self {
            Self::Adding => "Adding the folder…",
            Self::Importing => "Importing the workspace…",
            Self::Removing => "Removing the folder…",
            Self::Scanning => "Scanning the folders…",
        }
    }
}

/// The project's folders model.
#[derive(Debug)]
pub struct ProjectFolders {
    project_id: ProjectId,
    online: bool,
    same_host: bool,
    folders: Option<Vec<ProjectFolder>>,
    checkouts: Vec<Checkout>,
    loading: bool,
    working: Option<Working>,
    pending_remove: Option<ProjectFolderId>,
    result: Option<FolderResultView>,
    error: Option<String>,
    add_panel_request: u64,
    import_panel_request: u64,
}

impl ProjectFolders {
    #[must_use]
    pub const fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            online: false,
            same_host: true,
            folders: None,
            checkouts: Vec::new(),
            loading: false,
            working: None,
            pending_remove: None,
            result: None,
            error: None,
            add_panel_request: 0,
            import_panel_request: 0,
        }
    }

    pub(crate) const fn set_same_host(&mut self, same_host: bool) {
        self.same_host = same_host;
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.working = None;
            self.pending_remove = None;
        }
    }

    /// The folders as last read; `None` before they have loaded.
    pub(crate) fn folder_list(&self) -> Option<&[ProjectFolder]> {
        self.folders.as_deref()
    }

    /// The checkouts as last read, for the project screen's "Missing" marks and pickers.
    pub(crate) fn checkouts(&self) -> &[Checkout] {
        &self.checkouts
    }

    fn block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.working.is_some() {
            Some(
                self.working
                    .as_ref()
                    .map_or("Working…", Working::label)
                    .to_owned(),
            )
        } else {
            None
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadProjectFolders {
            project_id: self.project_id,
        }]
    }

    /// Read the folders again and the catalog, which an add, import, remove or rescan changed.
    fn reload(&mut self) -> Vec<Effect> {
        let mut effects = vec![Effect::LoadCatalog];
        effects.extend(self.load());
        effects
    }

    fn folder(&self, id: ProjectFolderId) -> Option<&ProjectFolder> {
        self.folders.iter().flatten().find(|f| f.id == id)
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Load => self.load(),
            Event::Input(input) => self.input(input),
            Event::Loaded {
                project_id,
                folders,
                checkouts,
            } if project_id == self.project_id => {
                self.loading = false;
                self.error = None;
                self.folders = Some(folders);
                self.checkouts = checkouts;
                Vec::new()
            }
            Event::LoadFailed {
                project_id,
                failure,
            } if project_id == self.project_id => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::Added {
                project_id,
                path,
                outcome,
            } if project_id == self.project_id => {
                self.working = None;
                match outcome {
                    Ok(added) => {
                        self.error = None;
                        let gained = added
                            .repositories_after
                            .saturating_sub(added.repositories_before);
                        let toast = added_toast(&added.folder, gained);
                        let mut effects = vec![Effect::Toast(toast)];
                        effects.extend(self.reload());
                        effects
                    }
                    Err(failure) => self.failed("Could not add the folder", &path, &failure),
                }
            }
            Event::Imported {
                project_id,
                path,
                outcome,
            } if project_id == self.project_id => {
                self.working = None;
                match outcome {
                    Ok(imported) => {
                        self.error = None;
                        let (toast, result) = imported_outcome(&imported);
                        self.result = Some(result);
                        let mut effects = vec![Effect::Toast(toast)];
                        effects.extend(self.reload());
                        effects
                    }
                    Err(failure) => self.failed("Could not import the workspace", &path, &failure),
                }
            }
            Event::Removed {
                project_id,
                folder_id,
                path,
                outcome,
            } if project_id == self.project_id => {
                self.working = None;
                match outcome {
                    Ok(_) => {
                        self.error = None;
                        if let Some(folders) = &mut self.folders {
                            folders.retain(|f| f.id != folder_id);
                        }
                        let toast = Toast::success("Folder removed")
                            .with_body(format!("{path} is no longer part of this project."))
                            .with_key("project-folders");
                        let mut effects = vec![Effect::Toast(toast)];
                        effects.extend(self.reload());
                        effects
                    }
                    Err(failure) => self.failed("Could not remove the folder", &path, &failure),
                }
            }
            Event::Rescanned {
                project_id,
                outcome,
            } if project_id == self.project_id => {
                self.working = None;
                match outcome {
                    Ok(reports) => {
                        self.error = None;
                        let (toast, result) = rescanned_outcome(&reports);
                        if let Some(result) = result {
                            self.result = Some(result);
                        }
                        let mut effects = vec![Effect::Toast(toast)];
                        effects.extend(self.reload());
                        effects
                    }
                    Err(failure) => self.failed("Could not scan the folders", "", &failure),
                }
            }
            Event::Loaded { .. }
            | Event::LoadFailed { .. }
            | Event::Added { .. }
            | Event::Imported { .. }
            | Event::Removed { .. }
            | Event::Rescanned { .. } => Vec::new(),
        }
    }

    /// A failed write: the reason beside the list, and a toast with Copy. The folder list is read
    /// again, since a cap or a conflict may mean someone else changed it.
    fn failed(&mut self, title: &str, subject: &str, failure: &ClientFailure) -> Vec<Effect> {
        if failure.is_unreachable() {
            return Vec::new();
        }
        self.error = Some(failure.message.clone());
        let mut toast = Toast::error_from(title, failure);
        if !subject.is_empty() {
            toast = Toast::error(title, format!("{subject}\n{}", failure.message));
        }
        let mut effects = vec![Effect::Toast(toast)];
        effects.extend(self.load());
        effects
    }

    fn input(&mut self, input: FolderInput) -> Vec<Effect> {
        match input {
            FolderInput::AddFolder => {
                if self.block().is_none() && self.same_host {
                    self.add_panel_request += 1;
                }
                Vec::new()
            }
            FolderInput::ImportWorkspace => {
                if self.block().is_none() && self.same_host {
                    self.import_panel_request += 1;
                }
                Vec::new()
            }
            FolderInput::PanelCancelled => Vec::new(),
            FolderInput::FolderChosen { path } => {
                let path = path.trim().to_owned();
                if self.block().is_some() || path.is_empty() {
                    return Vec::new();
                }
                self.working = Some(Working::Adding);
                self.error = None;
                vec![Effect::AddProjectFolder {
                    project_id: self.project_id,
                    path,
                }]
            }
            FolderInput::WorkspaceChosen { path } => {
                let path = path.trim().to_owned();
                if self.block().is_some() || path.is_empty() {
                    return Vec::new();
                }
                self.working = Some(Working::Importing);
                self.error = None;
                self.result = None;
                vec![Effect::ImportProjectWorkspace {
                    project_id: self.project_id,
                    path,
                }]
            }
            FolderInput::RemoveFolder { folder_id } => {
                let Ok(id) = folder_id.parse::<ProjectFolderId>() else {
                    return Vec::new();
                };
                if self.block().is_none() && self.folder(id).is_some() {
                    self.pending_remove = Some(id);
                }
                Vec::new()
            }
            FolderInput::CancelRemoveFolder => {
                self.pending_remove = None;
                Vec::new()
            }
            FolderInput::ConfirmRemoveFolder => {
                let Some(id) = self.pending_remove.take() else {
                    return Vec::new();
                };
                let Some(folder) = self.folder(id).cloned() else {
                    return Vec::new();
                };
                if self.block().is_some() {
                    return Vec::new();
                }
                self.working = Some(Working::Removing);
                vec![Effect::RemoveProjectFolder {
                    project_id: self.project_id,
                    folder_id: id,
                    path: folder.path,
                }]
            }
            FolderInput::Rescan => {
                if self.block().is_some() || !self.has_root() {
                    return Vec::new();
                }
                self.working = Some(Working::Scanning);
                self.error = None;
                vec![Effect::RescanProjectFolders {
                    project_id: self.project_id,
                }]
            }
            FolderInput::DismissResult => {
                self.result = None;
                Vec::new()
            }
        }
    }

    fn has_root(&self) -> bool {
        self.folders
            .iter()
            .flatten()
            .any(|f| f.kind == ProjectFolderKind::Root)
    }

    /// How many of the project's repositories sit in `folder`, when the checkouts are known.
    fn repositories_in(&self, folder: &ProjectFolder, linked: &[RepositoryId]) -> Option<u32> {
        if self.checkouts.is_empty() {
            return None;
        }
        let count = linked
            .iter()
            .filter(|id| {
                self.checkouts
                    .iter()
                    .filter(|c| c.repository_id == **id && c.kind == CheckoutKind::Primary)
                    .any(|c| match folder.kind {
                        ProjectFolderKind::External => c.path == folder.path,
                        ProjectFolderKind::Root => parent_of(&c.path) == Some(folder.path.as_str()),
                    })
            })
            .count();
        Some(u32::try_from(count).unwrap_or(u32::MAX))
    }

    pub(crate) fn view(&self, catalog: &Catalog) -> ProjectFoldersView {
        let linked: Vec<RepositoryId> = catalog
            .project(self.project_id)
            .map(|s| s.repository_ids.clone())
            .unwrap_or_default();
        let block = self.block();
        let folders: Vec<FolderRowView> = self
            .folders
            .iter()
            .flatten()
            .map(|folder| {
                let count = self.repositories_in(folder, &linked);
                FolderRowView {
                    id: folder.id.to_string(),
                    path: folder.path.clone(),
                    kind_label: match folder.kind {
                        ProjectFolderKind::Root => "Root",
                        ProjectFolderKind::External => "External",
                    }
                    .to_owned(),
                    is_root: folder.kind == ProjectFolderKind::Root,
                    repository_count: count,
                    repositories_label: count.map(|n| count_of(n, "repository", "repositories")),
                    missing: folder.missing,
                    missing_label: folder.missing.then(|| "Not found on disk".to_owned()),
                    can_remove: block.is_none(),
                    remove_disabled_reason: block.clone(),
                }
            })
            .collect();
        let at_cap = folders.len() >= PROJECT_FOLDER_CAP;
        let add_block = block
            .clone()
            .or_else(|| at_cap.then(|| folder_cap_sentence(PROJECT_FOLDER_CAP)));
        let rescan_block = block.clone().or_else(|| {
            (!self.has_root())
                .then(|| "No folder to scan: only root folders are scanned".to_owned())
        });
        let remove_confirm = self.pending_remove.and_then(|id| {
            let folder = self.folder(id)?;
            let count = self.repositories_in(folder, &linked);
            let mut message = format!("Remove {} from this project?", folder.path);
            match count {
                Some(0) | None => {}
                Some(n) => {
                    message.push_str(&format!(
                        " Up to {} will be unlinked.",
                        count_of(n, "repository", "repositories")
                    ));
                }
            }
            message.push_str(" Nothing on disk is deleted.");
            Some(FolderRemoveConfirmView {
                folder_id: id.to_string(),
                path: folder.path.clone(),
                repository_count: count,
                message,
                confirm_label: "Remove folder".to_owned(),
            })
        });
        let empty_message = (folders.is_empty() && !self.loading).then(|| {
            if self.folders.is_some() {
                "No folders yet. Add one to find its repositories.".to_owned()
            } else {
                "Loading folders…".to_owned()
            }
        });
        ProjectFoldersView {
            folders_label: count_of(
                u32::try_from(folders.len()).unwrap_or(u32::MAX),
                "folder",
                "folders",
            ),
            folders,
            empty_message,
            loading: self.loading,
            uses_panel: self.same_host,
            add_panel_request: self.add_panel_request,
            import_panel_request: self.import_panel_request,
            can_add: add_block.is_none(),
            add_disabled_reason: add_block.clone(),
            can_import: add_block.is_none(),
            can_rescan: rescan_block.is_none(),
            rescan_disabled_reason: rescan_block,
            working: self.working.as_ref().map(|w| w.label().to_owned()),
            remove_confirm,
            result: self.result.clone(),
            error: self.error.clone(),
            stale: !self.online || catalog.is_stale(),
        }
    }
}

/// The folder a path sits directly in.
fn parent_of(path: &str) -> Option<&str> {
    path.trim_end_matches('/')
        .rsplit_once('/')
        .map(|(parent, _)| parent)
}

/// A refusal's reason, in plain words.
fn refusal_reason(refused: &RefusedFolder) -> String {
    let fallback = |text: &str| {
        refused
            .detail
            .clone()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| text.to_owned())
    };
    match refused.reason {
        RefusedFolderReason::Missing => "The folder does not exist".to_owned(),
        RefusedFolderReason::NotAFolder => "It is not a folder".to_owned(),
        RefusedFolderReason::CoveredByRoot => {
            "A root folder of the project already covers it".to_owned()
        }
        RefusedFolderReason::FolderCap => folder_cap_sentence(PROJECT_FOLDER_CAP),
        RefusedFolderReason::RepositoryCap => {
            repository_cap_sentence(ot_client::domain::PROJECT_REPOSITORY_CAP)
        }
        RefusedFolderReason::Unsupported => fallback("Only folders on this Mac can be added"),
        RefusedFolderReason::Failed => fallback("It could not be added"),
    }
}

/// "Added 3 repositories" and so on, for a folder just added.
fn added_toast(folder: &ProjectFolder, gained: u32) -> Toast {
    let toast = if gained > 0 {
        Toast::success(format!(
            "Added {}",
            count_of(gained, "repository", "repositories")
        ))
        .with_body(folder.path.clone())
    } else {
        match folder.kind {
            ProjectFolderKind::Root => Toast::info("Folder added")
                .with_body("No repositories found in it yet. Rescan after you add some."),
            ProjectFolderKind::External => {
                Toast::info("Folder already in the project").with_body(folder.path.clone())
            }
        }
    };
    toast.with_key("project-folders")
}

/// The toast and the result list of an import.
fn imported_outcome(imported: &Imported) -> (Toast, FolderResultView) {
    let folders = u32::try_from(imported.import.added.len()).unwrap_or(u32::MAX);
    let refused = &imported.import.refused;
    let gained = imported
        .repositories_after
        .saturating_sub(imported.repositories_before);
    let capped = u32::try_from(
        refused
            .iter()
            .filter(|r| {
                matches!(
                    r.reason,
                    RefusedFolderReason::FolderCap | RefusedFolderReason::RepositoryCap
                )
            })
            .count(),
    )
    .unwrap_or(u32::MAX);
    let mut summary = if folders == 0 {
        "No folders were added".to_owned()
    } else if gained > 0 {
        format!("Added {}", count_of(gained, "repository", "repositories"))
    } else {
        format!("Added {}", count_of(folders, "folder", "folders"))
    };
    let refused_count = u32::try_from(refused.len()).unwrap_or(u32::MAX);
    if refused_count > 0 {
        summary.push_str(&format!(
            ". {} refused",
            count_of(refused_count, "folder", "folders")
        ));
    }
    let result = FolderResultView {
        title: "Workspace imported".to_owned(),
        summary: summary.clone(),
        refused: refused
            .iter()
            .map(|r| FolderRefusalView {
                path: r.path.clone(),
                reason: refusal_reason(r),
            })
            .collect(),
        warnings: Vec::new(),
    };
    let toast = if refused.is_empty() {
        Toast::success(summary)
    } else if capped > 0 {
        let limit = if refused
            .iter()
            .any(|r| r.reason == RefusedFolderReason::RepositoryCap)
        {
            format!("{}-repository", ot_client::domain::PROJECT_REPOSITORY_CAP)
        } else {
            format!("{PROJECT_FOLDER_CAP}-folder")
        };
        Toast::warning(format!("Stopped at the {limit} limit; {capped} skipped")).with_body(summary)
    } else {
        let first: Vec<String> = refused
            .iter()
            .take(2)
            .map(|r| format!("{}: {}", r.path, refusal_reason(r)))
            .collect();
        let more = refused.len().saturating_sub(2);
        let mut body = first.join("\n");
        if more > 0 {
            body.push_str(&format!("\nand {more} more"));
        }
        Toast::warning(format!(
            "{} refused",
            count_of(refused_count, "folder", "folders")
        ))
        .with_body(body)
    };
    (toast.with_key("project-folders"), result)
}

/// The toast, and the result list when a scan has warnings, for a rescan.
fn rescanned_outcome(reports: &[DiscoveryReport]) -> (Toast, Option<FolderResultView>) {
    let sum = |f: fn(&DiscoveryReport) -> u32| reports.iter().map(f).sum::<u32>();
    let linked = sum(|r| r.linked);
    let skipped = sum(|r| r.skipped_over_cap);
    let missing = sum(|r| r.missing);
    let recovered = sum(|r| r.recovered);
    let warnings: Vec<String> = reports
        .iter()
        .flat_map(|r| r.warnings.iter().map(|w| format!("{}: {w}", r.path)))
        .collect();
    let mut notes: Vec<String> = Vec::new();
    if missing > 0 {
        notes.push(format!("{missing} missing"));
    }
    if recovered > 0 {
        notes.push(format!("{recovered} back"));
    }
    let summary = if linked > 0 {
        format!("Added {}", count_of(linked, "repository", "repositories"))
    } else {
        "No new repositories found".to_owned()
    };
    let toast = if skipped > 0 {
        Toast::warning(format!(
            "Stopped at the {}-repository limit; {skipped} skipped",
            ot_client::domain::PROJECT_REPOSITORY_CAP
        ))
        .with_body(summary.clone())
    } else if linked > 0 {
        Toast::success(summary.clone())
    } else {
        Toast::info(summary.clone())
    };
    let toast = if notes.is_empty() {
        toast
    } else {
        toast.with_body(notes.join(", "))
    };
    let result = (!warnings.is_empty()).then(|| FolderResultView {
        title: "Folders scanned".to_owned(),
        summary: summary.clone(),
        refused: Vec::new(),
        warnings,
    });
    (toast.with_key("project-folders"), result)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{CheckoutId, UnixMillis};

    use super::*;
    use crate::client::FailureKind;

    fn folder(project: ProjectId, path: &str, kind: ProjectFolderKind) -> ProjectFolder {
        ProjectFolder {
            id: ProjectFolderId::new_v7(),
            project_id: project,
            path: path.to_owned(),
            kind,
            created_at: UnixMillis(1),
            missing: false,
        }
    }

    fn primary(repository_id: RepositoryId, path: &str, missing: bool) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id,
            kind: CheckoutKind::Primary,
            path: path.to_owned(),
            branch: Some("main".to_owned()),
            display_name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: missing.then_some(UnixMillis(5)),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        }
    }

    fn online(project: ProjectId) -> ProjectFolders {
        let mut model = ProjectFolders::new(project);
        model.set_online(true);
        model
    }

    fn toast_title(effects: &[Effect]) -> Option<String> {
        effects.iter().find_map(|e| match e {
            Effect::Toast(toast) => Some(toast.0.title.clone()),
            _ => None,
        })
    }

    #[test]
    fn a_folder_is_chosen_with_the_panel_or_a_typed_path_and_added() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        // The panel opens when the counter moves.
        assert_eq!(model.view(&Catalog::default()).add_panel_request, 0);
        model.update(Event::Input(FolderInput::AddFolder));
        assert_eq!(model.view(&Catalog::default()).add_panel_request, 1);
        let effects = model.update(Event::Input(FolderInput::FolderChosen {
            path: " /code/apex ".to_owned(),
        }));
        assert_eq!(
            effects,
            [Effect::AddProjectFolder {
                project_id: project,
                path: "/code/apex".to_owned()
            }]
        );
        let view = model.view(&Catalog::default());
        assert_eq!(view.working.as_deref(), Some("Adding the folder…"));
        assert!(!view.can_add, "one write at a time");
        // A second choice while one is running does nothing.
        assert!(
            model
                .update(Event::Input(FolderInput::FolderChosen {
                    path: "/x".to_owned()
                }))
                .is_empty()
        );
        let added = folder(project, "/code/apex", ProjectFolderKind::External);
        let effects = model.update(Event::Added {
            project_id: project,
            path: "/code/apex".to_owned(),
            outcome: Ok(Added {
                folder: added,
                repositories_before: 1,
                repositories_after: 4,
            }),
        });
        assert_eq!(
            toast_title(&effects).as_deref(),
            Some("Added 3 repositories")
        );
        assert!(effects.contains(&Effect::LoadCatalog));
        assert!(effects.contains(&Effect::LoadProjectFolders {
            project_id: project
        }));
        assert!(model.view(&Catalog::default()).working.is_none());
    }

    #[test]
    fn a_remote_client_has_no_panel_and_types_the_path() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        model.set_same_host(false);
        model.update(Event::Input(FolderInput::AddFolder));
        let view = model.view(&Catalog::default());
        assert!(!view.uses_panel);
        assert_eq!(view.add_panel_request, 0);
    }

    #[test]
    fn the_folder_cap_reads_as_a_clear_message_and_keeps_the_list() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        model.update(Event::Input(FolderInput::FolderChosen {
            path: "/code/one".to_owned(),
        }));
        let failure =
            ClientFailure::conflict(ot_client::Conflict::ProjectFolderCapReached { max: 128 });
        let effects = model.update(Event::Added {
            project_id: project,
            path: "/code/one".to_owned(),
            outcome: Err(failure),
        });
        assert_eq!(
            toast_title(&effects).as_deref(),
            Some("Could not add the folder")
        );
        let view = model.view(&Catalog::default());
        assert_eq!(
            view.error.as_deref(),
            Some("This project already has the most folders it can hold (128). Remove one first.")
        );
        assert!(view.working.is_none());
    }

    #[test]
    fn an_import_lists_what_was_refused_and_stops_at_the_limit() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        model.update(Event::Input(FolderInput::WorkspaceChosen {
            path: "/code/app.code-workspace".to_owned(),
        }));
        let refuse = |path: &str, reason| RefusedFolder {
            path: path.to_owned(),
            reason,
            detail: None,
        };
        let import = WorkspaceImport {
            added: vec![folder(project, "/code/web", ProjectFolderKind::External)],
            refused: vec![
                refuse("/code/gone", RefusedFolderReason::Missing),
                refuse("/code/notes", RefusedFolderReason::CoveredByRoot),
            ],
        };
        let effects = model.update(Event::Imported {
            project_id: project,
            path: "/code/app.code-workspace".to_owned(),
            outcome: Ok(Imported {
                import,
                repositories_before: 2,
                repositories_after: 3,
            }),
        });
        assert_eq!(toast_title(&effects).as_deref(), Some("2 folders refused"));
        let result = model.view(&Catalog::default()).result.expect("result");
        assert_eq!(result.summary, "Added 1 repository. 2 folders refused");
        assert_eq!(
            result.refused,
            [
                FolderRefusalView {
                    path: "/code/gone".to_owned(),
                    reason: "The folder does not exist".to_owned()
                },
                FolderRefusalView {
                    path: "/code/notes".to_owned(),
                    reason: "A root folder of the project already covers it".to_owned()
                },
            ]
        );
        model.update(Event::Input(FolderInput::DismissResult));
        assert!(model.view(&Catalog::default()).result.is_none());

        // Entries past the repository cap read as the limit, with how many were skipped.
        let capped = WorkspaceImport {
            added: Vec::new(),
            refused: vec![
                refuse("/a", RefusedFolderReason::RepositoryCap),
                refuse("/b", RefusedFolderReason::RepositoryCap),
            ],
        };
        model.update(Event::Input(FolderInput::WorkspaceChosen {
            path: "/code/b.code-workspace".to_owned(),
        }));
        let effects = model.update(Event::Imported {
            project_id: project,
            path: "/code/b.code-workspace".to_owned(),
            outcome: Ok(Imported {
                import: capped,
                repositories_before: 128,
                repositories_after: 128,
            }),
        });
        assert_eq!(
            toast_title(&effects).as_deref(),
            Some("Stopped at the 128-repository limit; 2 skipped")
        );
    }

    #[test]
    fn removing_a_folder_asks_first_and_names_how_many_repositories_it_unlinks() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        let root = folder(project, "/code", ProjectFolderKind::Root);
        let (a, b, c) = (
            RepositoryId::new_v7(),
            RepositoryId::new_v7(),
            RepositoryId::new_v7(),
        );
        model.update(Event::Loaded {
            project_id: project,
            folders: vec![root.clone()],
            checkouts: vec![
                primary(a, "/code/a", false),
                primary(b, "/code/b", false),
                primary(c, "/elsewhere/c", false),
            ],
        });
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: vec![ProjectSummary {
                project: ot_client::domain::Project {
                    id: project,
                    name: "P".to_owned(),
                    description: None,
                    abbreviation: None,
                    color: ot_client::domain::project_color_for("P"),
                    avatar_version: None,
                    title_style: None,
                    commit_instructions: None,
                    created_at: UnixMillis(1),
                    updated_at: UnixMillis(1),
                    pinned_at: None,
                    archived_at: None,
                },
                repository_ids: vec![a, b, c],
                plan_count: 0,
                activity: ot_client::PlanActivity::default(),
            }],
            repositories: Vec::new(),
        });
        let id = project;
        let view = model.view(&catalog);
        assert_eq!(view.folders[0].repository_count, Some(2));
        assert_eq!(
            view.folders[0].repositories_label.as_deref(),
            Some("2 repositories")
        );
        model.update(Event::Input(FolderInput::RemoveFolder {
            folder_id: root.id.to_string(),
        }));
        let confirm = model.view(&catalog).remove_confirm.expect("confirm");
        assert_eq!(
            confirm.message,
            "Remove /code from this project? Up to 2 repositories will be unlinked. Nothing on disk is deleted."
        );
        // Cancel leaves everything.
        model.update(Event::Input(FolderInput::CancelRemoveFolder));
        assert!(model.view(&catalog).remove_confirm.is_none());
        model.update(Event::Input(FolderInput::RemoveFolder {
            folder_id: root.id.to_string(),
        }));
        let effects = model.update(Event::Input(FolderInput::ConfirmRemoveFolder));
        assert_eq!(
            effects,
            [Effect::RemoveProjectFolder {
                project_id: id,
                folder_id: root.id,
                path: "/code".to_owned()
            }]
        );
        // Nothing to confirm twice.
        assert!(
            model
                .update(Event::Input(FolderInput::ConfirmRemoveFolder))
                .is_empty()
        );
    }

    #[test]
    fn a_folder_without_known_checkouts_gets_a_plain_confirmation() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        let external = folder(project, "/code/design", ProjectFolderKind::External);
        model.update(Event::Loaded {
            project_id: project,
            folders: vec![external.clone()],
            checkouts: Vec::new(),
        });
        model.update(Event::Input(FolderInput::RemoveFolder {
            folder_id: external.id.to_string(),
        }));
        let confirm = model
            .view(&Catalog::default())
            .remove_confirm
            .expect("confirm");
        assert_eq!(confirm.repository_count, None);
        assert_eq!(
            confirm.message,
            "Remove /code/design from this project? Nothing on disk is deleted."
        );
    }

    #[test]
    fn a_rescan_says_what_it_found_and_what_it_skipped() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        // No root folder, nothing to scan.
        model.update(Event::Loaded {
            project_id: project,
            folders: vec![folder(project, "/code/x", ProjectFolderKind::External)],
            checkouts: Vec::new(),
        });
        assert!(!model.view(&Catalog::default()).can_rescan);
        assert!(model.update(Event::Input(FolderInput::Rescan)).is_empty());
        model.update(Event::Loaded {
            project_id: project,
            folders: vec![folder(project, "/code", ProjectFolderKind::Root)],
            checkouts: Vec::new(),
        });
        assert_eq!(
            model.update(Event::Input(FolderInput::Rescan)),
            [Effect::RescanProjectFolders {
                project_id: project
            }]
        );
        let report = DiscoveryReport {
            path: "/code".to_owned(),
            linked: 3,
            skipped_over_cap: 5,
            ..DiscoveryReport::default()
        };
        let effects = model.update(Event::Rescanned {
            project_id: project,
            outcome: Ok(vec![report]),
        });
        assert_eq!(
            toast_title(&effects).as_deref(),
            Some("Stopped at the 128-repository limit; 5 skipped")
        );
        let calm = model.update(Event::Input(FolderInput::Rescan));
        assert!(!calm.is_empty());
        let effects = model.update(Event::Rescanned {
            project_id: project,
            outcome: Ok(vec![DiscoveryReport::default()]),
        });
        assert_eq!(
            toast_title(&effects).as_deref(),
            Some("No new repositories found")
        );
    }

    #[test]
    fn a_failed_rescan_is_an_error_toast_and_an_unreachable_daemon_is_not() {
        let project = ProjectId::new_v7();
        let mut model = online(project);
        model.update(Event::Loaded {
            project_id: project,
            folders: vec![folder(project, "/code", ProjectFolderKind::Root)],
            checkouts: Vec::new(),
        });
        model.update(Event::Input(FolderInput::Rescan));
        let effects = model.update(Event::Rescanned {
            project_id: project,
            outcome: Err(ClientFailure::new(FailureKind::Other, "disk error")),
        });
        assert_eq!(
            toast_title(&effects).as_deref(),
            Some("Could not scan the folders")
        );
        model.update(Event::Input(FolderInput::Rescan));
        let effects = model.update(Event::Rescanned {
            project_id: project,
            outcome: Err(ClientFailure::unreachable("gone")),
        });
        assert!(toast_title(&effects).is_none());
    }

    #[test]
    fn offline_every_write_is_disabled() {
        let project = ProjectId::new_v7();
        let mut model = ProjectFolders::new(project);
        let view = model.view(&Catalog::default());
        assert!(!view.can_add && !view.can_import && !view.can_rescan);
        assert_eq!(view.add_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(model.update(Event::Load).is_empty());
        assert!(
            model
                .update(Event::Input(FolderInput::FolderChosen {
                    path: "/x".to_owned()
                }))
                .is_empty()
        );
    }

    #[test]
    fn a_repository_whose_primary_checkout_is_gone_is_missing() {
        let (a, b, c) = (
            RepositoryId::new_v7(),
            RepositoryId::new_v7(),
            RepositoryId::new_v7(),
        );
        let mut worktree = primary(c, "/wt/c", false);
        worktree.kind = CheckoutKind::Worktree;
        worktree.missing_since = Some(UnixMillis(3));
        let missing = missing_repositories(&[
            primary(a, "/code/a", true),
            primary(b, "/code/b", false),
            worktree,
        ]);
        assert!(missing.contains(&a));
        assert!(!missing.contains(&b));
        assert!(
            missing.contains(&c),
            "a repository with only gone checkouts is missing too"
        );
    }
}
