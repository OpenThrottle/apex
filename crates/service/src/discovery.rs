//! Repository auto-discovery (OT plan a2a61f62): a project's `root` folders are walked down to
//! [`MAX_DEPTH`] levels for git working trees, which are registered through
//! [`register_found_folder`] and linked to the project through the folder; the submodules of each
//! are repositories of their own and are registered and linked the same way. A folder that vanishes
//! is marked missing (`missing_since`), never deregistered, and the folder returning clears it.
//!
//! The walk stops at a folder holding a `.git` (a repository is never walked into: its nested
//! repositories are its submodules), and skips hidden folders, symlinks and the [`SKIPPED`] build
//! and dependency folders. Only folders with a `.git` are asked of git.
//!
//! A pass is bounded and never fatal: each found folder has a timeout, at most [`MAX_FOLDERS`]
//! folders are examined in all, and every failure is a warning in the [`DiscoveryReport`]. Past the
//! project's repository cap nothing more is linked and the rest are counted, never dropped
//! silently.
//!
//! [`Discovery`] keeps one [`DirWatcher`] per root folder (`file-index`'s `notify` wrapper, one
//! level deep per folder) that rescans the root when an entry appears or goes away. A nested
//! repository is seen by watching the intermediate folders, not by rescanning on a parent change:
//! after each pass the root's watcher is also given every plain folder the walk read (at most
//! [`MAX_WATCHED`] of them), so a repository cloned into `root/group/` wakes it like one cloned into
//! `root/`. A folder created and filled between a pass's walk and its watch is found by the next
//! pass, whatever wakes it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use ot_api::domain::{
    Checkout, DiscoveryReport, ProjectFolder, ProjectFolderId, ProjectFolderKind, RepositoryId,
    UnixMillis,
};
use ot_file_index::DirWatcher;
use ot_git::Git;
use ot_store::{Refusal, Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::folders::register_found_folder;

/// How deep below a root the walk looks for repositories: `root/a/b/c` is the deepest found.
pub(crate) const MAX_DEPTH: usize = 3;

/// The most folders below a root one pass examines, at every depth; the rest are counted in the
/// report.
pub(crate) const MAX_FOLDERS: usize = 4096;

/// The most intermediate folders one root's watcher watches beside the root itself.
pub(crate) const MAX_WATCHED: usize = 256;

/// Folder names the walk never enters: dependencies and build output, never a project's
/// repositories, and often huge.
pub(crate) const SKIPPED: &[&str] = &["node_modules", "target"];

/// The longest one found folder (its git calls and its submodules' one by one) may take.
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest a whole pass may take.
const SCAN_TIMEOUT: Duration = Duration::from_secs(300);

/// How long a watched root must be quiet before it is rescanned.
pub(crate) const WATCH_DEBOUNCE: Duration = Duration::from_millis(1500);

/// A repository with no commit yet whose `.git` changed this recently may be a clone still
/// running: it is looked at again rather than registered half-made.
const CLONE_GRACE: Duration = Duration::from_secs(120);

/// How soon, and how many times, a pass with such a child is repeated.
const PENDING_RETRY: Duration = Duration::from_secs(10);
const PENDING_RETRIES: usize = 12;

/// What the folder watchers share: the watchers by folder, and a lock so passes never overlap.
#[derive(Debug)]
pub(crate) struct Discovery {
    git: Git,
    debounce: Duration,
    watchers: Arc<Watchers>,
    lock: Arc<tokio::sync::Mutex<()>>,
}

/// The root watchers by folder, with the path each watches.
type Watchers = Mutex<HashMap<ProjectFolderId, (String, DirWatcher)>>;

impl Discovery {
    pub(crate) fn new(git: Git, debounce: Duration) -> Self {
        Self {
            git,
            debounce,
            watchers: Arc::default(),
            lock: Arc::default(),
        }
    }

    /// One pass over `folder`, after any pass already running.
    pub(crate) async fn scan(&self, store: &Store, folder: &ProjectFolder) -> DiscoveryReport {
        locked_scan(&self.lock, &self.watchers, store, &self.git, folder).await
    }

    /// Make the watchers match the stored folders: one per `root` folder, started for a folder
    /// that has none (otd start, a root added) and stopped for one that is gone (removed, or its
    /// project deleted). A watcher that cannot start is a warning; the folder is still scanned on
    /// demand and at otd start.
    pub(crate) async fn sync_watchers(&self, store: &Store) {
        let folders = match store.list_all_project_folders().await {
            Ok(folders) => folders,
            Err(err) => {
                tracing::warn!(%err, "discovery: could not list the project folders to watch");
                return;
            }
        };
        let wanted: HashMap<ProjectFolderId, &ProjectFolder> = folders
            .iter()
            .filter(|folder| folder.kind == ProjectFolderKind::Root)
            .map(|folder| (folder.id, folder))
            .collect();
        let mut started_now = Vec::new();
        {
            let mut watchers = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
            watchers.retain(|id, (path, _)| wanted.get(id).is_some_and(|f| &f.path == path));
            let handle = tokio::runtime::Handle::current();
            for (id, folder) in wanted {
                if watchers.contains_key(&id) {
                    continue;
                }
                let (store, git, lock, all, folder) = (
                    store.clone(),
                    self.git.clone(),
                    Arc::clone(&self.lock),
                    Arc::clone(&self.watchers),
                    folder.clone(),
                );
                let path = folder.path.clone();
                let handle = handle.clone();
                let started = DirWatcher::start(&path, self.debounce, move || {
                    let (store, git, lock, all, folder) = (
                        store.clone(),
                        git.clone(),
                        Arc::clone(&lock),
                        Arc::clone(&all),
                        folder.clone(),
                    );
                    handle.spawn(async move {
                        rescan_changed(&lock, &all, &store, &git, &folder).await;
                    });
                });
                match started {
                    Ok(watcher) => {
                        watchers.insert(id, (path.clone(), watcher));
                        started_now.push((id, path));
                    }
                    Err(err) => {
                        tracing::warn!(%err, path, "discovery: could not watch the folder");
                    }
                }
            }
        }
        // A new watcher watches its nested folders from the start, not only after its first pass.
        for (id, path) in started_now {
            if let Ok(walked) = walk_blocking(PathBuf::from(path)).await {
                watch_nested(&self.watchers, id, walked.intermediates);
            }
        }
    }

    /// How many intermediate folders the watcher of `folder` watches beside the root.
    #[cfg(test)]
    pub(crate) fn watching_nested(&self, folder: ProjectFolderId) -> Option<usize> {
        self.watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&folder)
            .map(|(_, watcher)| watcher.extra_count())
    }

    /// How many folders are being watched.
    #[cfg(test)]
    pub(crate) fn watching(&self) -> usize {
        self.watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The otd-start pass: watchers first, so nothing that happens during the scan is missed, then
    /// every folder scanned (roots for repositories, all for missing checkouts), logged.
    pub(crate) async fn rescan_all(&self, store: &Store) {
        self.sync_watchers(store).await;
        let folders = match store.list_all_project_folders().await {
            Ok(folders) => folders,
            Err(err) => {
                tracing::warn!(%err, "discovery: could not list the project folders to scan");
                return;
            }
        };
        for folder in folders {
            let report = self.scan(store, &folder).await;
            log_report(&report);
        }
    }
}

fn log_report(report: &DiscoveryReport) {
    for warning in &report.warnings {
        tracing::warn!(path = report.path, "discovery: {warning}");
    }
    if report.changed() || report.skipped_over_cap > 0 || report.unexamined > 0 {
        tracing::info!(
            path = report.path,
            registered = report.registered,
            linked = report.linked,
            skipped_over_cap = report.skipped_over_cap,
            missing = report.missing,
            recovered = report.recovered,
            unexamined = report.unexamined,
            "discovery: scanned a project folder"
        );
    }
}

/// A watcher fired for `folder`: rescan it, and again shortly while a child looks like a clone
/// still in progress.
async fn rescan_changed(
    lock: &tokio::sync::Mutex<()>,
    watchers: &Watchers,
    store: &Store,
    git: &Git,
    folder: &ProjectFolder,
) {
    for attempt in 0..=PENDING_RETRIES {
        let report = locked_scan(lock, watchers, store, git, folder).await;
        log_report(&report);
        if report.pending == 0 || attempt == PENDING_RETRIES {
            return;
        }
        tokio::time::sleep(PENDING_RETRY).await;
    }
}

async fn locked_scan(
    lock: &tokio::sync::Mutex<()>,
    watchers: &Watchers,
    store: &Store,
    git: &Git,
    folder: &ProjectFolder,
) -> DiscoveryReport {
    let _guard = lock.lock().await;
    let (report, intermediates) = scan_folder_walked(store, git, folder).await;
    if let Some(intermediates) = intermediates {
        watch_nested(watchers, folder.id, intermediates);
    }
    report
}

/// Give the watcher of `folder` (when it has one) the intermediate folders to watch.
fn watch_nested(watchers: &Watchers, folder: ProjectFolderId, mut intermediates: Vec<PathBuf>) {
    intermediates.truncate(MAX_WATCHED);
    let watchers = watchers.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, watcher)) = watchers.get(&folder) {
        watcher.set_extra(intermediates);
    }
}

/// One bounded pass over `folder`: a root is walked for repositories, then every folder's
/// checkouts are checked against the disk. Never fails; trouble is in the report's warnings.
#[cfg(test)]
pub(crate) async fn scan_folder(
    store: &Store,
    git: &Git,
    folder: &ProjectFolder,
) -> DiscoveryReport {
    scan_folder_walked(store, git, folder).await.0
}

/// [`scan_folder`], with the plain folders the walk read (when it ran): the ones to watch.
async fn scan_folder_walked(
    store: &Store,
    git: &Git,
    folder: &ProjectFolder,
) -> (DiscoveryReport, Option<Vec<PathBuf>>) {
    let mut report = DiscoveryReport {
        folder_id: Some(folder.id),
        path: folder.path.clone(),
        ..DiscoveryReport::default()
    };
    let mut intermediates = None;
    let pass = async {
        if folder.kind == ProjectFolderKind::Root {
            intermediates = scan_children(store, git, folder, &mut report).await;
        }
        check_missing(store, folder, &mut report).await;
    };
    // The report is borrowed by the pass, so a timeout can only note itself afterwards.
    let timed_out = tokio::time::timeout(SCAN_TIMEOUT, pass).await.is_err();
    if timed_out {
        report.warnings.push(format!(
            "the scan stopped after {} seconds",
            SCAN_TIMEOUT.as_secs()
        ));
    }
    (report, intermediates)
}

/// What the scan carries from child to child.
struct Pass {
    /// Checkouts already registered, by path.
    registered: HashMap<String, Checkout>,
    /// Repositories already linked through this folder.
    linked: HashSet<RepositoryId>,
    /// The project's repository cap was hit: nothing new is registered or linked.
    capped: bool,
}

/// Walk the root and register and link what it finds; returns the plain folders the walk read.
async fn scan_children(
    store: &Store,
    git: &Git,
    folder: &ProjectFolder,
    report: &mut DiscoveryReport,
) -> Option<Vec<PathBuf>> {
    let root = PathBuf::from(&folder.path);
    let walked = match walk_blocking(root).await {
        Ok(walked) => walked,
        Err(err) => {
            report
                .warnings
                .push(format!("cannot read {}: {err}", folder.path));
            return None;
        }
    };
    report.warnings.extend(walked.warnings);
    report.unexamined = walked.unexamined;
    if walked.unexamined > 0 {
        report.warnings.push(format!(
            "{} has more than {MAX_FOLDERS} folders within {MAX_DEPTH} levels: {} were not examined",
            folder.path, walked.unexamined
        ));
    }
    let children = walked.found;
    let intermediates = walked.intermediates;
    let known = async {
        let linked = store
            .list_folder_checkouts(folder.id)
            .await?
            .into_iter()
            .map(|checkout| checkout.repository_id)
            .collect();
        let registered = store
            .list_checkouts(None)
            .await?
            .into_iter()
            .map(|checkout| (checkout.path.clone(), checkout))
            .collect();
        Ok::<_, StoreError>((registered, linked))
    }
    .await;
    let (registered, linked) = match known {
        Ok(known) => known,
        Err(err) => {
            report
                .warnings
                .push(format!("cannot read the registry: {err}"));
            return Some(intermediates);
        }
    };
    let mut pass = Pass {
        registered,
        linked,
        capped: false,
    };
    for child in children {
        let work = discover_child(store, git, folder, &child, &mut pass, report);
        match tokio::time::timeout(CHILD_TIMEOUT, work).await {
            Ok(Ok(())) => {}
            Ok(Err(why)) => report.warnings.push(format!("{}: {why}", child.display())),
            Err(_) => report.warnings.push(format!(
                "{}: timed out after {} seconds",
                child.display(),
                CHILD_TIMEOUT.as_secs()
            )),
        }
    }
    Some(intermediates)
}

/// What a walk of a root found.
#[derive(Debug, Default)]
struct Walk {
    /// Folders holding a `.git`, shallowest first and by name within a level: the ones to inspect.
    found: Vec<PathBuf>,
    /// The plain folders below the root whose entries the walk read: the ones to watch.
    intermediates: Vec<PathBuf>,
    /// Folders seen past [`MAX_FOLDERS`] and not examined (their own subfolders not counted).
    unexamined: u32,
    /// Folders below the root that could not be read.
    warnings: Vec<String>,
}

async fn walk_blocking(root: PathBuf) -> std::io::Result<Walk> {
    tokio::task::spawn_blocking(move || walk(&root))
        .await
        .map_err(std::io::Error::other)?
}

/// Walk `root` breadth first down to [`MAX_DEPTH`] levels. A folder holding a `.git` is found and
/// not entered; hidden folders, symlinks (never followed out of the root) and [`SKIPPED`] names
/// are passed over; at most [`MAX_FOLDERS`] folders are examined. Only the root being unreadable
/// is an error.
fn walk(root: &Path) -> std::io::Result<Walk> {
    let mut walk = Walk::default();
    let mut examined = 0usize;
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0usize)]);
    while let Some((dir, depth)) = queue.pop_front() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if depth == 0 => return Err(err),
            Err(err) => {
                walk.warnings
                    .push(format!("cannot read {}: {err}", dir.display()));
                continue;
            }
        };
        let mut names: Vec<_> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name())
            .filter(|name| {
                let name = name.to_string_lossy();
                !name.starts_with('.') && !SKIPPED.contains(&name.as_ref())
            })
            .collect();
        names.sort();
        for name in names {
            if examined >= MAX_FOLDERS {
                walk.unexamined = walk.unexamined.saturating_add(1);
                continue;
            }
            examined += 1;
            let child = dir.join(name);
            if std::fs::symlink_metadata(child.join(".git")).is_ok() {
                walk.found.push(child);
            } else if depth + 1 < MAX_DEPTH {
                walk.intermediates.push(child.clone());
                queue.push_back((child, depth + 1));
            }
        }
    }
    Ok(walk)
}

/// What a child folder is, to a scan.
enum Child {
    /// Not a git working tree of its own (plain, inside another repository, or a linked worktree).
    Other,
    /// A repository with no commit and a `.git` touched a moment ago: perhaps a clone running.
    Pending,
    Repository,
}

async fn inspect(git: &Git, dir: &Path, cancel: &CancellationToken) -> Result<Child, String> {
    let top = ot_git::toplevel(git, dir, cancel)
        .await
        .map_err(|err| err.to_string())?;
    if top.as_deref() != Some(dir) {
        return Ok(Child::Other);
    }
    // A linked worktree belongs to the repository it was made from.
    let main = ot_git::main_checkout(git, dir, cancel)
        .await
        .map_err(|err| err.to_string())?;
    if main.is_some_and(|main| main != dir) {
        return Ok(Child::Other);
    }
    if !ot_git::resolves(git, dir, "HEAD", cancel).await && recently_touched(&dir.join(".git")) {
        return Ok(Child::Pending);
    }
    Ok(Child::Repository)
}

fn recently_touched(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age < CLONE_GRACE)
}

async fn discover_child(
    store: &Store,
    git: &Git,
    folder: &ProjectFolder,
    child: &Path,
    pass: &mut Pass,
    report: &mut DiscoveryReport,
) -> Result<(), String> {
    // Dropping this future (a timeout) drops the git calls in flight, which kill their processes.
    let cancel = CancellationToken::new();
    match inspect(git, child, &cancel).await? {
        Child::Other => return Ok(()),
        Child::Pending => {
            report.pending += 1;
            return Ok(());
        }
        Child::Repository => {}
    }
    link_found(store, git, folder, child, pass, report).await?;
    match ot_git::submodule_paths(git, child, &cancel).await {
        Ok(submodules) => {
            for relative in submodules {
                let path = child.join(&relative);
                // A submodule is a working tree of its own, its folder its toplevel.
                let is_own = ot_git::toplevel(git, &path, &cancel)
                    .await
                    .map_err(|err| err.to_string())
                    .map(|top| top.as_deref() == Some(path.as_path()));
                match is_own {
                    Ok(true) => {
                        if let Err(why) = link_found(store, git, folder, &path, pass, report).await
                        {
                            report.warnings.push(format!("{}: {why}", path.display()));
                        }
                    }
                    Ok(false) => {}
                    Err(why) => report.warnings.push(format!("{}: {why}", path.display())),
                }
            }
        }
        Err(err) => report
            .warnings
            .push(format!("{}: submodules: {err}", child.display())),
    }
    Ok(())
}

/// Register the working tree at `dir` (when it is not registered) and link it to the folder's
/// project through the folder. Past the repository cap nothing new is registered.
async fn link_found(
    store: &Store,
    git: &Git,
    folder: &ProjectFolder,
    dir: &Path,
    pass: &mut Pass,
    report: &mut DiscoveryReport,
) -> Result<(), String> {
    let path = dir.to_string_lossy().into_owned();
    let existing = pass.registered.get(&path).cloned();
    if pass.capped && existing.is_none() {
        report.skipped_over_cap += 1;
        return Ok(());
    }
    let (repository_id, checkout) = match existing {
        Some(checkout) => (checkout.repository_id, checkout),
        None => {
            let added = register_found_folder(store, git, dir, true)
                .await
                .map_err(|err| err.message().to_owned())?;
            report.registered += 1;
            pass.registered.insert(path, added.checkout.clone());
            (added.repository.id, added.checkout)
        }
    };
    // The folder is back, or the repository registered at this path again: it is not missing.
    if checkout.missing_since.is_some() {
        store
            .set_checkout_missing_since(checkout.id, None)
            .await
            .map_err(|err| err.to_string())?;
        report.recovered += 1;
    }
    if pass.linked.contains(&repository_id) {
        return Ok(());
    }
    match store
        .link_repository_via_folder(folder.id, repository_id)
        .await
    {
        Ok(_) => {
            pass.linked.insert(repository_id);
            report.linked += 1;
            Ok(())
        }
        Err(StoreError::Refused(Refusal::ProjectRepositoryCap { .. })) => {
            pass.capped = true;
            report.skipped_over_cap += 1;
            Ok(())
        }
        Err(err) => Err(err.to_string()),
    }
}

/// Mark the folder's checkouts that are gone from disk missing, and clear those that are back.
async fn check_missing(store: &Store, folder: &ProjectFolder, report: &mut DiscoveryReport) {
    let checkouts = match store.list_folder_checkouts(folder.id).await {
        Ok(checkouts) => checkouts,
        Err(err) => {
            report
                .warnings
                .push(format!("cannot read the checkouts: {err}"));
            return;
        }
    };
    for checkout in checkouts {
        let present = match tokio::fs::symlink_metadata(&checkout.path).await {
            Ok(_) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => {
                report.warnings.push(format!("{}: {err}", checkout.path));
                continue;
            }
        };
        let update = match (present, checkout.missing_since.is_some()) {
            (false, false) => Some(Some(UnixMillis::now())),
            (true, true) => Some(None),
            _ => None,
        };
        let Some(since) = update else {
            continue;
        };
        match store.set_checkout_missing_since(checkout.id, since).await {
            Ok(_) if since.is_some() => report.missing += 1,
            Ok(_) => report.recovered += 1,
            Err(err) => report.warnings.push(format!("{}: {err}", checkout.path)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use ot_api::domain::{NewProject, NewRepository, PROJECT_REPOSITORY_CAP, ProjectId};

    use super::*;

    /// Run git with a fixed identity, so the test machine's configuration never matters.
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A repository with one commit on `main` and a remote named after it.
    fn repo(parent: &Path, name: &str) -> PathBuf {
        let dir = parent.join(name);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let dir = std::fs::canonicalize(&dir).expect("canonical");
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a"), "a").expect("write");
        git(&dir, &["add", "a"]);
        git(&dir, &["commit", "-q", "-m", "a"]);
        git(
            &dir,
            &[
                "remote",
                "add",
                "origin",
                &format!("https://example.com/o/{name}.git"),
            ],
        );
        dir
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        store: Store,
        project: ProjectId,
        folder: ProjectFolder,
        git: Git,
    }

    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = std::fs::canonicalize(dir.path()).expect("canonical");
        let root = base.join("root");
        std::fs::create_dir_all(&root).expect("mkdir");
        let store = Store::open(&base.join("ot.db")).await.expect("store");
        let project = store
            .create_project(NewProject {
                name: "Apex".to_owned(),
                ..NewProject::default()
            })
            .await
            .expect("project")
            .project
            .id;
        let folder = store
            .add_project_folder(project, &root.to_string_lossy(), ProjectFolderKind::Root)
            .await
            .expect("folder");
        Fixture {
            _dir: dir,
            root,
            store,
            project,
            folder,
            git: Git::new("git"),
        }
    }

    impl Fixture {
        async fn scan(&self) -> DiscoveryReport {
            scan_folder(&self.store, &self.git, &self.folder).await
        }

        async fn linked(&self) -> usize {
            self.store
                .list_folder_checkouts(self.folder.id)
                .await
                .expect("checkouts")
                .len()
        }
    }

    #[tokio::test]
    async fn a_root_registers_and_links_its_repositories_only() {
        let fx = fixture().await;
        repo(&fx.root, "alpha");
        repo(&fx.root, "beta");
        std::fs::create_dir_all(fx.root.join("plain")).expect("mkdir");
        std::fs::write(fx.root.join("plain").join("f"), "f").expect("write");
        // Four levels down, hidden, in a skipped folder, inside another repository, and a file are
        // not found.
        repo(&fx.root.join("plain").join("a").join("b"), "deep");
        repo(&fx.root, ".hidden");
        repo(&fx.root.join("plain").join(".cache"), "hidden-below");
        repo(&fx.root.join("node_modules"), "dep");
        repo(&fx.root.join("plain").join("target"), "built");
        repo(&fx.root.join("alpha").join("vendor"), "inner");
        std::fs::write(fx.root.join("note.txt"), "x").expect("write");

        let report = fx.scan().await;
        assert_eq!(
            (report.registered, report.linked, report.skipped_over_cap),
            (2, 2, 0),
            "{report:?}"
        );
        assert!(report.warnings.is_empty(), "{report:?}");
        let summary = fx.store.get_project(fx.project).await.expect("get");
        assert_eq!(summary.expect("project").repository_ids.len(), 2);
        assert_eq!(fx.linked().await, 2);

        // A second pass changes nothing.
        let again = fx.scan().await;
        assert!(!again.changed(), "{again:?}");
    }

    #[tokio::test]
    async fn repositories_two_and_three_levels_down_are_found() {
        let fx = fixture().await;
        let two = repo(&fx.root.join("group"), "two");
        let three = repo(&fx.root.join("org").join("team"), "three");
        let report = fx.scan().await;
        assert_eq!((report.registered, report.linked), (2, 2), "{report:?}");
        assert!(report.warnings.is_empty(), "{report:?}");
        let paths: Vec<_> = fx
            .store
            .list_folder_checkouts(fx.folder.id)
            .await
            .expect("checkouts")
            .into_iter()
            .map(|checkout| checkout.path)
            .collect();
        assert!(
            paths.contains(&two.to_string_lossy().into_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&three.to_string_lossy().into_owned()),
            "{paths:?}"
        );
    }

    #[test]
    fn the_walk_reads_plain_folders_only_and_stops_at_its_depth() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = std::fs::canonicalize(dir.path()).expect("canonical");
        for path in [
            "a/b/c/d",
            "a/repo/.git",
            "a/repo/sub",
            "node_modules/x",
            ".hidden/y",
        ] {
            std::fs::create_dir_all(root.join(path)).expect("mkdir");
        }
        let walked = walk(&root).expect("walk");
        assert_eq!(walked.found, vec![root.join("a").join("repo")]);
        // `a/b/c` is examined (it is three levels down) but never read, so it is not watched.
        assert_eq!(
            walked.intermediates,
            vec![root.join("a"), root.join("a").join("b")]
        );
        assert_eq!(walked.unexamined, 0);
    }

    #[tokio::test]
    async fn a_repository_cloned_in_later_is_found_by_a_rescan() {
        let fx = fixture().await;
        repo(&fx.root, "alpha");
        assert_eq!(fx.scan().await.linked, 1);
        repo(&fx.root, "gamma");
        let report = fx.scan().await;
        assert_eq!((report.registered, report.linked), (1, 1), "{report:?}");
        assert_eq!(fx.linked().await, 2);
    }

    #[tokio::test]
    async fn a_deleted_repository_is_marked_missing_and_cleared_when_it_returns() {
        let fx = fixture().await;
        let alpha = repo(&fx.root, "alpha");
        repo(&fx.root, "beta");
        fx.scan().await;

        std::fs::remove_dir_all(&alpha).expect("rm");
        let report = fx.scan().await;
        assert_eq!(report.missing, 1, "{report:?}");
        let checkouts = fx.store.list_folder_checkouts(fx.folder.id).await.unwrap();
        let gone = checkouts
            .iter()
            .find(|c| c.path == alpha.to_string_lossy())
            .expect("alpha stays registered");
        assert!(gone.missing_since.is_some());
        assert_eq!(checkouts.len(), 2, "nothing is deregistered");
        // Already missing: a second pass does not count it again.
        assert_eq!(fx.scan().await.missing, 0);

        repo(&fx.root, "alpha");
        let report = fx.scan().await;
        assert_eq!(report.recovered, 1, "{report:?}");
        assert_eq!(report.registered, 0, "{report:?}");
        let checkouts = fx.store.list_folder_checkouts(fx.folder.id).await.unwrap();
        assert!(checkouts.iter().all(|c| c.missing_since.is_none()));
    }

    #[tokio::test]
    async fn a_submodule_is_a_repository_of_its_own_linked_to_the_same_project() {
        let fx = fixture().await;
        let outside = fx.root.parent().expect("parent").join("elsewhere");
        let lib = repo(&outside, "lib");
        let app = repo(&fx.root, "app");
        git(
            &app,
            &[
                "submodule",
                "add",
                "-q",
                &lib.to_string_lossy(),
                "vendor/lib",
            ],
        );
        git(&app, &["commit", "-q", "-m", "add the submodule"]);
        let sub = app.join("vendor").join("lib");
        git(
            &sub,
            &[
                "remote",
                "set-url",
                "origin",
                "https://example.com/o/lib.git",
            ],
        );

        let report = fx.scan().await;
        assert_eq!((report.registered, report.linked), (2, 2), "{report:?}");
        assert!(report.warnings.is_empty(), "{report:?}");
        let checkouts = fx.store.list_folder_checkouts(fx.folder.id).await.unwrap();
        let paths: Vec<_> = checkouts.iter().map(|c| c.path.clone()).collect();
        assert!(
            paths.contains(&app.to_string_lossy().into_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&sub.to_string_lossy().into_owned()),
            "{paths:?}"
        );
        assert_ne!(checkouts[0].repository_id, checkouts[1].repository_id);
    }

    #[tokio::test]
    async fn at_the_repository_cap_nothing_is_linked_and_the_rest_are_counted() {
        let fx = fixture().await;
        for n in 0..PROJECT_REPOSITORY_CAP {
            let repository = fx
                .store
                .register_repository(NewRepository {
                    id: None,
                    name: format!("held-{n}"),
                    remote_url: Some(format!("https://example.com/held/{n}.git")),
                    default_branch: None,
                })
                .await
                .expect("repository");
            fx.store
                .link_repository(fx.project, repository.id)
                .await
                .expect("link");
        }
        repo(&fx.root, "alpha");
        repo(&fx.root, "beta");

        let report = fx.scan().await;
        assert_eq!(report.linked, 0, "{report:?}");
        assert_eq!(report.skipped_over_cap, 2, "{report:?}");
        assert_eq!(fx.linked().await, 0);
        let summary = fx.store.get_project(fx.project).await.unwrap().unwrap();
        assert_eq!(summary.repository_ids.len(), PROJECT_REPOSITORY_CAP);
    }

    #[tokio::test]
    async fn a_second_clone_of_a_remote_joins_as_a_clone() {
        // This used to be the store's refusal and a warning (plan 450b05c3 lets it in).
        let fx = fixture().await;
        repo(&fx.root, "alpha");
        let twin = repo(&fx.root, "twin");
        git(
            &twin,
            &[
                "remote",
                "set-url",
                "origin",
                "https://example.com/o/alpha.git",
            ],
        );
        let report = fx.scan().await;
        assert!(report.warnings.is_empty(), "{report:?}");
        // Two checkouts of one repository, which the project links once.
        assert_eq!((report.registered, report.linked), (2, 1), "{report:?}");
        let kind = fx
            .store
            .list_checkouts(None)
            .await
            .expect("checkouts")
            .into_iter()
            .find(|checkout| checkout.path == twin.to_string_lossy())
            .map(|checkout| checkout.kind);
        assert_eq!(kind, Some(ot_api::domain::CheckoutKind::Clone));
    }

    #[tokio::test]
    async fn a_repository_whose_origin_is_a_local_path_registers_without_a_remote() {
        let fx = fixture().await;
        let alpha = repo(&fx.root, "alpha");
        // `git clone ../alpha worker` leaves a local path as the origin.
        let worker = repo(&fx.root, "worker");
        git(
            &worker,
            &["remote", "set-url", "origin", &alpha.to_string_lossy()],
        );
        let report = fx.scan().await;
        assert!(report.warnings.is_empty(), "{report:?}");
        assert_eq!((report.registered, report.linked), (2, 2), "{report:?}");
        let checkout = fx
            .store
            .list_checkouts(None)
            .await
            .expect("checkouts")
            .into_iter()
            .filter(|checkout| checkout.path == worker.to_string_lossy())
            .collect::<Vec<_>>();
        assert_eq!(checkout.len(), 1);
        let repository = fx
            .store
            .get_repository(checkout[0].repository_id)
            .await
            .expect("repository")
            .expect("registered");
        assert_eq!(repository.remote_url, None);
        assert_eq!(repository.name, "worker");
    }

    #[tokio::test]
    async fn a_watcher_registers_a_new_repository_and_marks_a_deleted_one_missing() {
        let fx = fixture().await;
        let discovery = Discovery::new(Git::new("git"), Duration::from_millis(100));
        discovery.sync_watchers(&fx.store).await;
        assert_eq!(discovery.watching(), 1);

        let alpha = repo(&fx.root, "alpha");
        wait_until(|| async { fx.linked().await == 1 }).await;

        std::fs::remove_dir_all(&alpha).expect("rm");
        wait_until(|| async {
            fx.store
                .list_folder_checkouts(fx.folder.id)
                .await
                .unwrap()
                .iter()
                .all(|c| c.missing_since.is_some())
        })
        .await;

        // A repository cloned into a folder below the root wakes the watcher too: the new
        // folder is watched after the pass its appearing caused.
        let group = fx.root.join("group");
        std::fs::create_dir_all(&group).expect("mkdir");
        wait_until(|| async { discovery.watching_nested(fx.folder.id) == Some(1) }).await;
        repo(&group, "beta");
        wait_until(|| async { fx.linked().await == 2 }).await;

        // Removing the folder stops its watcher.
        fx.store
            .remove_project_folder(fx.project, fx.folder.id)
            .await
            .expect("remove");
        discovery.sync_watchers(&fx.store).await;
        assert_eq!(discovery.watching(), 0);
    }

    async fn wait_until<F, Fut>(check: F)
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        for _ in 0..400 {
            if check().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the condition never held");
    }
}
