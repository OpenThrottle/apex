//! Repositories added to a running thread, applied when its next turn starts (OT plan a2a61f62,
//! decision 11): `chat.addRepositories` queues them in the store; [`apply_pending_repositories`]
//! takes the queue at turn start, before the agent runs, and records the grown targets.
//!
//! What an addition becomes depends on how the thread runs:
//!
//! - **A thread folder** (decision 8): a worktree in `<thread folder>/<repo name>/` on the
//!   thread's branch, read from an existing target worktree. The folder name is the repository's,
//!   told apart from the subfolders already there with `-2`, `-3`...
//! - **A single-repository worktree chat** (managed worktrees, no thread folder): decision 8 says
//!   it keeps its layout, so the existing worktree does not move. The new repository's worktree is
//!   a sibling in the same single-repository layout, `<root>/<repo>-<branch slug>`, on the same
//!   branch name, appended to the targets. The working directory stays the first target and the
//!   new worktree goes in the extra directories.
//! - **Primary checkouts** (decision 9): the repository's primary checkout is appended to the
//!   targets. No worktree, no thread folder.
//!
//! One branch name per thread (decision 7): the added repository's worktree uses the thread's
//! branch, and if that name is taken there that one addition fails, naming the repository; the
//! thread is not renamed. A failure never fails the turn: the repository stays out of the targets,
//! leaves the queue, and the runner shows [`PendingApplied::failures`] as warnings. Compaction
//! turns apply additions like any other but carry no note (their prompt is the compaction).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ot_api::domain::WorktreeSettings;
use ot_git::{Git, slug};
use ot_store::domain::{Chat, ChatTurn, Checkout, CheckoutId, CheckoutKind, RepositoryId};
use ot_store::{PendingRepository, Store};
use tokio_util::sync::CancellationToken;

use crate::worktrees::{
    RepoWorktree, WorktreeError, branch_taken, create_repo_worktree, folder_name, primary_checkout,
};

/// A repository that joined the thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedRepository {
    pub name: String,
    /// The folder the agent finds it in: its worktree, or its primary checkout.
    pub path: PathBuf,
}

/// What a turn start did with the queue.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingApplied {
    pub added: Vec<AddedRepository>,
    /// One line per repository that could not be added, naming it.
    pub failures: Vec<String>,
    /// Lines to show as warnings: a worktree command of a repository's own that was not used
    /// because it is not approved (OT plan a2a61f62, decision 14).
    pub notices: Vec<crate::worktrees::Notice>,
}

impl PendingApplied {
    /// The note put ahead of the turn's prompt, or `None` when nothing was added.
    #[must_use]
    pub fn note(&self) -> Option<String> {
        if self.added.is_empty() {
            return None;
        }
        let list: Vec<String> = self
            .added
            .iter()
            .map(|one| format!("{} at {}", one.name, one.path.display()))
            .collect();
        Some(format!(
            "Repositories added to this thread: {}.",
            list.join("; ")
        ))
    }

    /// Whether the queue was empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.failures.is_empty() && self.notices.is_empty()
    }
}

/// How the thread's additions are placed.
enum Layout {
    Thread { folder: PathBuf, branch: String },
    Siblings { root: PathBuf, branch: String },
    Primary,
}

fn layout_of(chat: &Chat, current: &[Checkout]) -> Layout {
    let worktrees = !current.is_empty()
        && current
            .iter()
            .all(|c| c.kind == CheckoutKind::Worktree && c.managed && c.branch.is_some());
    let Some(first) = current.first().filter(|_| worktrees) else {
        return Layout::Primary;
    };
    let branch = first.branch.clone().unwrap_or_default();
    if let Some(folder) = chat.thread_folder.as_deref() {
        return Layout::Thread {
            folder: PathBuf::from(folder),
            branch,
        };
    }
    match Path::new(&first.path).parent() {
        Some(root) => Layout::Siblings {
            root: root.to_path_buf(),
            branch,
        },
        None => Layout::Primary,
    }
}

/// Take the chat's queued repositories for the turn that is starting: make their worktrees (or
/// take their primary checkouts), then write the grown targets to the turn and the chat and clear
/// the queue. `Err` is only for the lease being lost, or the store failing; a repository that
/// cannot be added is in [`PendingApplied::failures`]. `defaults` are the built-in worktree settings.
pub async fn apply_pending_repositories(
    store: &Store,
    git: &Git,
    defaults: &WorktreeSettings,
    chat: &Chat,
    turn: &ChatTurn,
    cancel: &CancellationToken,
) -> Result<PendingApplied, WorktreeError> {
    let pending = store.chat_pending_repositories(chat.id).await?;
    if pending.is_empty() {
        return Ok(PendingApplied::default());
    }
    let mut current = Vec::with_capacity(turn.targets.len());
    for id in &turn.targets {
        if let Some(checkout) = store.get_checkout(*id).await? {
            current.push(checkout);
        }
    }
    let layout = layout_of(chat, &current);
    let mut in_thread: HashSet<RepositoryId> = current.iter().map(|c| c.repository_id).collect();
    // Which repository folders a thread folder already holds, lower-cased.
    let mut used: Vec<String> = match &layout {
        Layout::Thread { folder, .. } => std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase())
            .collect(),
        _ => Vec::new(),
    };

    let mut outcome = PendingApplied::default();
    let mut new_ids: Vec<CheckoutId> = Vec::new();
    let mut handled: Vec<RepositoryId> = Vec::new();
    let mut lost = false;
    for one in &pending {
        if in_thread.contains(&one.repository_id) {
            handled.push(one.repository_id);
            continue;
        }
        match add_one(store, git, defaults, &layout, one, &mut used, cancel).await {
            Ok((checkout, name, notices)) => {
                outcome.notices.extend(notices);
                in_thread.insert(one.repository_id);
                outcome.added.push(AddedRepository {
                    name,
                    path: PathBuf::from(&checkout.path),
                });
                new_ids.push(checkout.id);
                handled.push(one.repository_id);
            }
            Err(WorktreeError::Cancelled) => {
                lost = true;
                break;
            }
            Err(err) => {
                outcome.failures.push(err.to_string());
                handled.push(one.repository_id);
            }
        }
    }

    let grown = |targets: &[CheckoutId]| -> Vec<CheckoutId> {
        let mut all = targets.to_vec();
        for id in &new_ids {
            if !all.contains(id) {
                all.push(*id);
            }
        }
        all
    };
    store
        .apply_pending_repositories(
            turn.id,
            &grown(&turn.targets),
            // A chat that never saved targets of its own takes the turn's.
            &grown(if chat.targets.is_empty() {
                &turn.targets
            } else {
                &chat.targets
            }),
            &handled,
        )
        .await?;
    if lost {
        return Err(WorktreeError::Cancelled);
    }
    Ok(outcome)
}

/// Add one repository; the error text names it.
async fn add_one(
    store: &Store,
    git: &Git,
    defaults: &WorktreeSettings,
    layout: &Layout,
    one: &PendingRepository,
    used: &mut Vec<String>,
    cancel: &CancellationToken,
) -> Result<(Checkout, String, Vec<crate::worktrees::Notice>), WorktreeError> {
    let repository = store
        .get_repository(one.repository_id)
        .await?
        .ok_or_else(|| WorktreeError::Failed("an added repository is gone".to_owned()))?;
    let name = repository.name.clone();
    let named = |message: String| WorktreeError::Failed(format!("{name}: {message}"));
    let primary = primary_checkout(store, repository.id)
        .await?
        .filter(|checkout| checkout.missing_since.is_none())
        .ok_or_else(|| named("it has no primary checkout to add".to_owned()))?;
    let (root, folder, branch) = match layout {
        Layout::Primary => return Ok((primary, name, Vec::new())),
        Layout::Thread { folder, branch } => {
            let mut candidate = folder_name(&repository.name);
            let mut n = 1;
            while used.iter().any(|u| u.eq_ignore_ascii_case(&candidate)) {
                n += 1;
                candidate = format!("{}-{n}", folder_name(&repository.name));
            }
            used.push(candidate.clone());
            (folder.clone(), candidate, branch)
        }
        Layout::Siblings { root, branch } => (
            root.clone(),
            format!("{}-{}", slug(&repository.name, 40), slug(branch, 80)),
            branch,
        ),
    };
    let primary_path = PathBuf::from(&primary.path);
    if branch_taken(git, &primary_path, branch, cancel).await? {
        return Err(named(format!(
            "the branch {branch:?} already exists there, so it was not added to this thread"
        )));
    }
    let made = create_repo_worktree(
        store,
        git,
        RepoWorktree {
            repository: &repository,
            defaults,
            primary: &primary_path,
            base: one.base.as_deref(),
            branch,
            root: &root,
            folder: &folder,
            prepared: None,
        },
        cancel,
    )
    .await
    .map_err(|err| match err {
        WorktreeError::Failed(message) => named(message),
        other => other,
    })?;
    Ok((made.checkout, name, made.notices))
}
