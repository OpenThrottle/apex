//! Slimming a worktree that cleanup keeps (plan 01a2bf4f, decision 14): when a policy picked it and
//! only its local changes refused the removal, the folders that can be made again are deleted:
//! `node_modules`, and any folder tagged as a cache (`CACHEDIR.TAG`, as cargo's `target/` is).
//!
//! A folder goes only when git ignores the folder itself, and nothing in it is tracked, is a git
//! repository or lies on another disk. Whatever cannot be proven keeps the folder. A folder that
//! stays, stays whole: nothing inside it is looked at.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use ot_git::{Git, GitError};
use ot_store::domain::{
    ChatAgentEvent, ChatId, ChatTurnId, Checkout, CheckoutKind, Repository, UnixMillis,
};
use ot_store::{CheckoutUsage, CleanupAction, FreedFolder, StoreError, WorktreeCleanupEntry};
use tokio_util::sync::CancellationToken;

use super::{CHAT_UNDO_MILLIS, ReapError, Reaper, describe_size, is_real_dir};

/// A `node_modules` that would free less is left: with pnpm most of its files are hard links into
/// a store, so deleting it costs a reinstall and gives nothing back.
const MIN_PACKAGES_BYTES: u64 = 50 * 1024 * 1024;
/// What a cache folder's `CACHEDIR.TAG` starts with (<https://bford.info/cachedir/>).
const CACHE_TAG: &[u8; 43] = b"Signature: 8a477f597d28d172789f06886806bc55";
const PACKAGES: &str = "node_modules";

/// What slimming the worktrees of one refused decision did, or would do.
#[derive(Default)]
pub(super) struct Slimmed {
    pub(super) folders: Vec<FreedFolder>,
    /// `lib: node_modules (62.0 MB)`, one per folder.
    pub(super) described: Vec<String>,
    /// Why a folder could not be deleted.
    pub(super) failures: Vec<String>,
    /// What stopped it early; what it had done by then still has to be recorded.
    pub(super) stopped: Option<ReapError>,
}

impl Slimmed {
    /// The entry that goes beside the refusal, when there is anything to say.
    pub(super) fn entry(
        &self,
        refusal: &WorktreeCleanupEntry,
        reason: &str,
        dry: bool,
    ) -> Option<WorktreeCleanupEntry> {
        if self.folders.is_empty() {
            return None;
        }
        let total = describe_size(self.folders.iter().map(|f| f.bytes).sum(), true);
        let list = self.described.join(", ");
        let (action, what) = if dry {
            (
                CleanupAction::WouldFree,
                format!("would delete {list}: {total}"),
            )
        } else {
            (
                CleanupAction::Freed,
                format!("deleted {list}: {total} freed"),
            )
        };
        Some(WorktreeCleanupEntry {
            action,
            reason: format!("{reason}; kept for its local changes; {what}"),
            freed: self.folders.clone(),
            ..refusal.clone()
        })
    }
}

/// A folder that can go.
struct Found {
    /// Below the worktree, with `/` between its parts on every system.
    relative: String,
    path: PathBuf,
    bytes: u64,
}

impl Reaper {
    /// Slim every one of `members`, the worktrees a policy picked and local changes kept. With
    /// `dry` it only measures. Nothing happens unless every other guard passes for all of them.
    pub(super) async fn slim(
        &self,
        members: &[(Checkout, Repository)],
        dry: bool,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Slimmed, ReapError> {
        let mut out = Slimmed::default();
        let Some(before) = self.slim_guard(members, now).await? else {
            return Ok(out);
        };
        // Per thread: its latest turn, and what it lost.
        let mut told: BTreeMap<ChatId, (Option<ChatTurnId>, Vec<String>)> = BTreeMap::new();
        for (member, repository) in members {
            let done = self
                .slim_member(
                    member, repository, members, &before, dry, now, &mut out, cancel,
                )
                .await;
            let touched = match done {
                Ok(touched) => touched,
                Err((touched, err)) => {
                    out.stopped = Some(err);
                    touched
                }
            };
            if !touched.is_empty() {
                for (chat, turn) in self.store.chats_on_checkout(member.id).await? {
                    told.entry(chat)
                        .or_insert_with(|| (turn, Vec::new()))
                        .1
                        .extend(touched.iter().cloned());
                }
            }
            if out.stopped.is_some() {
                break;
            }
        }
        for (chat, (turn, folders)) in told {
            self.tell_thread(chat, turn, &folders).await;
        }
        Ok(out)
    }

    /// The guards other than local changes: every worktree is one the daemon made, that no
    /// unsettled run or active turn uses, that is no loop slot's, and whose repository has a
    /// primary checkout. An idle thread does not hold its worktree, as it does not for a removal.
    /// `None` when one objects, else how each is used, to notice a use in between.
    async fn slim_guard(
        &self,
        members: &[(Checkout, Repository)],
        now: UnixMillis,
    ) -> Result<Option<Vec<CheckoutUsage>>, ReapError> {
        let mut found = Vec::with_capacity(members.len());
        for (member, repository) in members {
            if member.kind != CheckoutKind::Worktree || !member.managed {
                return Ok(None);
            }
            let Some(usage) = self.idle_usage(member, now).await? else {
                return Ok(None);
            };
            if self.primary(repository.id).await?.is_none() {
                return Ok(None);
            }
            let checkouts = self.store.list_checkouts(Some(repository.id)).await?;
            if self.kept_slots(&checkouts, now).await?.contains(&member.id) {
                return Ok(None);
            }
            found.push(usage);
        }
        Ok(Some(found))
    }

    /// How `checkout` is used, or `None` when a run or turn is using it or it is gone.
    async fn idle_usage(
        &self,
        checkout: &Checkout,
        now: UnixMillis,
    ) -> Result<Option<CheckoutUsage>, ReapError> {
        match self
            .store
            .checkout_usage(checkout.id, now.plus_millis(-CHAT_UNDO_MILLIS))
            .await
        {
            Ok(usage)
                if usage.open_plan_runs == 0
                    && usage.active_turns == 0
                    && usage.open_command_runs == 0
                    && !self.store.settle_script_open(checkout.id).await? =>
            {
                Ok(Some(usage))
            }
            Ok(_) | Err(StoreError::NotFound(_)) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Whether one of `members` still has local changes, the only refusal slimming follows.
    async fn still_dirty(
        &self,
        members: &[(Checkout, Repository)],
        cancel: &CancellationToken,
    ) -> Result<bool, ReapError> {
        for (member, _) in members {
            if self
                .dirty(Path::new(&member.path), cancel)
                .await?
                .is_some_and(|refusal| refusal.local_changes)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Slim one worktree into `out`, and return the folders it deleted or began to delete, also
    /// when it was stopped.
    #[allow(clippy::too_many_arguments)]
    async fn slim_member(
        &self,
        member: &Checkout,
        repository: &Repository,
        members: &[(Checkout, Repository)],
        before: &[CheckoutUsage],
        dry: bool,
        now: UnixMillis,
        out: &mut Slimmed,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, (Vec<String>, ReapError)> {
        let nothing = |err| (Vec::new(), err);
        let root = PathBuf::from(&member.path);
        let folders = find(&self.git, &root, cancel)
            .await
            .map_err(|err| nothing(err.into()))?;
        let named = |folder: &str| {
            if members.len() > 1 {
                format!("{}: {folder}", repository.name)
            } else {
                folder.to_owned()
            }
        };
        let add = |out: &mut Slimmed, folder: &Found| {
            out.described.push(format!(
                "{} ({})",
                named(&folder.relative),
                describe_size(folder.bytes, true)
            ));
            out.folders.push(FreedFolder {
                checkout_id: member.id,
                path: folder.relative.clone(),
                bytes: folder.bytes,
            });
        };
        if dry {
            for folder in &folders {
                add(out, folder);
            }
            return Ok(Vec::new());
        }
        if folders.is_empty() {
            return Ok(Vec::new());
        }

        // A loop taking the worktree over holds this lock.
        let primary = self
            .primary(repository.id)
            .await
            .map_err(|err| nothing(err.into()))?;
        let Some(primary) = primary else {
            return Ok(Vec::new());
        };
        let _locked = ot_git::lock_repository(&primary, cancel)
            .await
            .map_err(|err| nothing(err.into()))?;
        // Again, now that no loop can: a turn may also have come and gone while it waited.
        let after = self.slim_guard(members, now).await.map_err(nothing)?;
        if after.as_deref() != Some(before)
            || !self.still_dirty(members, cancel).await.map_err(nothing)?
        {
            return Ok(Vec::new());
        }
        let mut touched = Vec::new();
        for folder in folders {
            // A turn does not take the lock, so look once more right before each folder.
            match self.may_delete(member, &root, &folder, now, cancel).await {
                Ok(Some(bytes)) => {
                    let doomed = folder.path.clone();
                    let gone = tokio::task::spawn_blocking(move || {
                        ot_platform::files::remove_tree(&doomed)
                    })
                    .await;
                    touched.push(named(&folder.relative));
                    match gone {
                        Ok(Ok(())) => add(out, &Found { bytes, ..folder }),
                        Ok(Err(err)) => out.failures.push(format!(
                            "could not delete {}: {err}",
                            named(&folder.relative)
                        )),
                        Err(err) => {
                            return Err((touched, StoreError::Invalid(err.to_string()).into()));
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => return Err((touched, err)),
            }
        }
        Ok(touched)
    }

    /// What deleting `folder` frees, if it still may go and nothing uses the worktree.
    async fn may_delete(
        &self,
        member: &Checkout,
        root: &Path,
        folder: &Found,
        now: UnixMillis,
        cancel: &CancellationToken,
    ) -> Result<Option<u64>, ReapError> {
        let bytes = judge(&self.git, root, &folder.relative, cancel).await?;
        if self.idle_usage(member, now).await?.is_none() {
            return Ok(None);
        }
        Ok(bytes)
    }

    /// Say in a thread that packages must be installed again. Best effort.
    async fn tell_thread(&self, chat: ChatId, turn: Option<ChatTurnId>, folders: &[String]) {
        let event = ChatAgentEvent::Warning {
            message: thread_notice(folders),
            unapproved_create: None,
        };
        let stored = match serde_json::to_value(&event) {
            Ok(payload) => self
                .store
                .append_chat_event(chat, turn, event.kind(), &payload)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        if let Err(err) = stored {
            tracing::warn!(%err, %chat, "could not tell a thread that its worktree was slimmed");
        }
    }
}

fn thread_notice(folders: &[String]) -> String {
    const SHOWN: usize = 3;
    let mut list = folders
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if folders.len() > SHOWN {
        list.push_str(&format!(" and {} more", folders.len() - SHOWN));
    }
    format!(
        "Worktree cleanup deleted {list} here to free disk space. Your changes were kept. \
         Packages must be installed again before this worktree builds or runs; the setup list \
         was not run."
    )
}

/// The folders of the worktree at `root` that can go, by path.
async fn find(git: &Git, root: &Path, cancel: &CancellationToken) -> Result<Vec<Found>, GitError> {
    let mut found = Vec::new();
    let (from, stop) = (root.to_owned(), cancel.clone());
    let candidates = blocking(move || walk(&from, &stop)).await;
    for relative in candidates {
        if let Some(bytes) = judge(git, root, &relative, cancel).await? {
            found.push(Found {
                path: root.join(&relative),
                relative,
                bytes,
            });
        }
    }
    if cancel.is_cancelled() {
        return Err(GitError::Cancelled);
    }
    Ok(found)
}

async fn blocking<T: Default + Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

/// Every `node_modules` and tagged cache below `root`, never through a symlink or into a git
/// repository, a submodule or another of the kind.
fn walk(root: &Path, cancel: &CancellationToken) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_owned(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in read.flatten() {
            // Of the entry itself: a symlink to a folder is not one.
            if !item.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let name = item.file_name();
            // Git is asked by name, so a name it could misread stays.
            let Some(name) = name.to_str() else { continue };
            if name == ".git" {
                continue;
            }
            let path = item.path();
            let relative = format!("{prefix}{name}");
            if name == PACKAGES || is_tagged(&path) {
                found.push(relative);
            } else if path.join(".git").symlink_metadata().is_err() {
                stack.push((path, format!("{relative}/")));
            }
        }
    }
    found.sort();
    found
}

/// Whether `dir` holds a real `CACHEDIR.TAG` with the standard's signature.
fn is_tagged(dir: &Path) -> bool {
    let tag = dir.join("CACHEDIR.TAG");
    if !tag.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let mut start = [0_u8; CACHE_TAG.len()];
    std::fs::File::open(tag).is_ok_and(|mut file| file.read_exact(&mut start).is_ok())
        && start == *CACHE_TAG
}

/// What deleting `relative` would free, or `None` when it must stay.
async fn judge(
    git: &Git,
    root: &Path,
    relative: &str,
    cancel: &CancellationToken,
) -> Result<Option<u64>, GitError> {
    let path = root.join(relative);
    let packages = path.file_name().is_some_and(|name| name == PACKAGES);
    if !is_real_dir(&path) || !(packages || is_tagged(&path)) {
        return Ok(None);
    }
    // The folder itself: a rule for its contents only (`node_modules/*`) does not match it.
    // It takes paths, not patterns; `./` keeps a leading `:` from reading as pathspec magic.
    let ignored = git
        .output(
            root,
            &["check-ignore", "--quiet", "--", &format!("./{relative}")],
            cancel,
        )
        .await?;
    if !ignored.success {
        return Ok(None);
    }
    // Whatever its case: on macOS and Windows `Target/` in the index is `target/` on disk.
    let tracked = git
        .output(
            root,
            &["ls-files", "--", &format!(":(top,literal,icase){relative}")],
            cancel,
        )
        .await?;
    if !tracked.success || !tracked.stdout.trim().is_empty() {
        return Ok(None);
    }
    let (from, stop) = (root.to_owned(), cancel.clone());
    let bytes = blocking(move || survey(&from, &path, &stop)).await;
    if cancel.is_cancelled() {
        return Err(GitError::Cancelled);
    }
    Ok(bytes.filter(|bytes| !packages || *bytes >= MIN_PACKAGES_BYTES))
}

/// The bytes deleting `dir` gives back, counting a file with several hard links only when all of
/// them are in it. `None` when it must stay: it holds a git repository, something on another disk
/// than the worktree at `root`, or something that cannot be read.
fn survey(root: &Path, dir: &Path, cancel: &CancellationToken) -> Option<u64> {
    let disk = disk_of(&root.symlink_metadata().ok()?);
    let mut bytes = 0_u64;
    let mut linked: HashMap<(u64, u64), u64> = HashMap::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(next) = stack.pop() {
        if cancel.is_cancelled() || disk_of(&next.symlink_metadata().ok()?) != disk {
            return None;
        }
        let (mut head, mut objects, mut refs) = (false, false, false);
        for item in std::fs::read_dir(&next).ok()? {
            let item = item.ok()?;
            let meta = item.metadata().ok()?;
            let name = item.file_name();
            if name == ".git" {
                return None;
            }
            head |= name == "HEAD";
            objects |= name == "objects" && meta.is_dir();
            refs |= name == "refs" && meta.is_dir();
            if meta.is_dir() {
                stack.push(item.path());
            } else if last_link(&item.path(), &meta, &mut linked) {
                bytes += meta.len();
            }
        }
        // A bare repository.
        if head && objects && refs {
            return None;
        }
    }
    Some(bytes)
}

#[cfg(unix)]
fn disk_of(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::dev(meta)
}

#[cfg(not(unix))]
fn disk_of(_: &std::fs::Metadata) -> u64 {
    0
}

/// Whether this is the last of the file's links to be seen.
fn last_link(path: &Path, meta: &std::fs::Metadata, seen: &mut HashMap<(u64, u64), u64>) -> bool {
    let Some((file, names)) = names_of(path, meta).filter(|(_, names)| *names > 1) else {
        return true;
    };
    let links = seen.entry(file).or_default();
    *links += 1;
    *links == names
}

/// What tells a file from any other, and how many hard links it has.
#[cfg(unix)]
fn names_of(_: &Path, meta: &std::fs::Metadata) -> Option<((u64, u64), u64)> {
    use std::os::unix::fs::MetadataExt as _;
    Some(((meta.dev(), meta.ino()), meta.nlink()))
}

#[cfg(windows)]
fn names_of(path: &Path, _: &std::fs::Metadata) -> Option<((u64, u64), u64)> {
    ot_platform::windows::links::of(path)
}
