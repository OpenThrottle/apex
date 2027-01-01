//! A chat's changes and Git actions per repository (OT plan a2a61f62, decisions 6, 10, 12, 13):
//! `chat.changes`, `chat.commit`, `chat.push`, `chat.openPullRequest` and `chat.shipAll`.
//!
//! A chat's targets are checkouts; each is one group, followed by a group for every checked-out
//! submodule inside it (a submodule is a repository of its own, and the parent's diff shows only
//! the pointer move). Actions run in the group's working tree and go through the same pieces a
//! plan run uses: `ot-git` for commit and push (a push to an HTTPS remote authenticates with the
//! forge CLI's credential helper, as `repository.publish` does) and the forge adapters for the
//! pull request. Nothing is ever forced.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_api::domain::{
    Chat, ChatAccess, ChatId, ChatPullRequest, ChatTurn, Checkout, CheckoutId, ForgeKind,
    Repository, RepositoryId, SettingKey, ThreadCheckout, TurnStatus, git_pushes,
};
use ot_api::{
    ApiError, ChangesBase, ChatChanges, ChatCommit, ChatCommits, CommitsScope, CommittedChange,
    DiffHunk, DiffLine, DiffLineKind, FileChangeKind, FileDiff, GitActionError, GitActionStep,
    PushConfirmation, RepoActionResult, RepoChanges, RepoDiff, RpcResult, ShipMessages,
};
use ot_git::commit_conventions::{self, CommitConventions, CommitStyle, ConfigCommand};
use ot_git::{ChangeKind, CommitRequest, DiffBase, Git, GitError, HookCheck, LineKind};
use ot_loop::{Forge, PullRequestRequest};
use ot_textgen::{PullRequestText, TextContext, TextKind};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::clone::credential_helper;
use crate::rpc::store_error;

/// How many groups `chat.changes` asks git about at once.
const CHANGES_CONCURRENCY: usize = 4;

/// The most changed files listed in the details sent to the text model.
const SUMMARY_FILES: usize = 60;

/// One checkout the chat's changes are shown for.
#[derive(Clone, Debug)]
struct Group {
    /// None for a submodule that is not a registered checkout: shown, but with no actions.
    checkout_id: Option<CheckoutId>,
    repository: Repository,
    path: PathBuf,
    name: String,
    is_submodule: bool,
    parent: Option<CheckoutId>,
}

/// A pull request `chat.shipAll` opened, whose body can still get the links.
struct Opened {
    index: usize,
    repository_id: RepositoryId,
    number: i64,
    body: String,
    path: PathBuf,
    forge: Arc<dyn Forge>,
}

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

fn failure(step: GitActionStep, message: impl Into<String>) -> GitActionError {
    GitActionError {
        step,
        message: message.into(),
    }
}

const fn file_kind(kind: ChangeKind) -> FileChangeKind {
    match kind {
        ChangeKind::Added => FileChangeKind::Added,
        ChangeKind::Modified => FileChangeKind::Modified,
        ChangeKind::Deleted => FileChangeKind::Deleted,
        ChangeKind::Renamed => FileChangeKind::Renamed,
        ChangeKind::Copied => FileChangeKind::Copied,
        ChangeKind::TypeChanged => FileChangeKind::TypeChanged,
    }
}

pub(crate) fn repo_diff(diff: ot_git::Diff) -> RepoDiff {
    let mut diff = RepoDiff {
        base_ref: diff.base_ref,
        truncated: diff.truncated,
        note: diff.note,
        files: diff
            .files
            .into_iter()
            .map(|file| FileDiff {
                path: file.path,
                original_path: file.original_path,
                kind: file_kind(file.kind),
                binary: file.binary,
                additions: file.additions,
                deletions: file.deletions,
                submodule: file.submodule,
                hunks: file
                    .hunks
                    .into_iter()
                    .map(|hunk| DiffHunk {
                        old_start: hunk.old_start,
                        old_lines: hunk.old_lines,
                        new_start: hunk.new_start,
                        new_lines: hunk.new_lines,
                        header: hunk.header,
                        lines: hunk
                            .lines
                            .into_iter()
                            .map(|line| DiffLine {
                                kind: match line.kind {
                                    LineKind::Context => DiffLineKind::Context,
                                    LineKind::Added => DiffLineKind::Added,
                                    LineKind::Removed => DiffLineKind::Removed,
                                },
                                text: line.text,
                                no_newline_at_eof: line.no_newline_at_eof,
                            })
                            .collect(),
                    })
                    .collect(),
                fingerprint: String::new(),
                looked_at: false,
            })
            .collect(),
    };
    for file in &mut diff.files {
        file.fingerprint = file.compute_fingerprint();
    }
    diff
}

/// The branch a group's diff is measured against: the repository's default, else what `origin/HEAD`
/// says, else `main`.
async fn default_branch_of(git: &Git, group: &Group, cancel: &CancellationToken) -> String {
    if let Some(branch) = group.repository.default_branch.as_deref() {
        return branch.to_owned();
    }
    match ot_git::default_branch(git, &group.path, cancel).await {
        Ok(Some(branch)) => branch,
        _ => "main".to_owned(),
    }
}

/// A group as `chat.changes` shows it when git could not be asked.
fn unreadable(group: &Group, pull_request: Option<ChatPullRequest>, why: String) -> RepoChanges {
    RepoChanges {
        repository_id: group.repository.id,
        checkout_id: group.checkout_id,
        path: group.path.to_string_lossy().into_owned(),
        name: group.name.clone(),
        branch: None,
        upstream: None,
        ahead: 0,
        behind: 0,
        is_submodule: group.is_submodule,
        parent_checkout_id: group.parent,
        diff: RepoDiff::default(),
        pull_request,
        error: Some(why),
    }
}

/// What a [`ChangesBase::Turn`] read needs: the turn's snapshots, and whether it still runs.
struct TurnRead {
    snapshots: Vec<ot_store::TurnSnapshot>,
    running: bool,
}

/// The note for a turn whose snapshot is gone.
/// The most commits `chat.commits` answers.
const MAX_COMMITS: u32 = 100;

const SNAPSHOT_GONE: &str = "This turn's snapshot is no longer kept";

/// How a turn is diffed in `group`: the revisions to compare, or the note saying why it cannot be.
fn turn_base(group: &Group, turn: &TurnRead) -> Result<DiffBase, &'static str> {
    let path = group.path.to_string_lossy();
    let snapshot = turn
        .snapshots
        .iter()
        .find(|one| match (one.checkout_id, group.checkout_id) {
            (Some(a), Some(b)) => a == b,
            _ => one.path == path,
        })
        .ok_or(SNAPSHOT_GONE)?;
    match &snapshot.end_commit_sha {
        Some(end) => Ok(DiffBase::Trees {
            from: snapshot.commit_sha.clone(),
            to: Some(end.clone()),
        }),
        None if turn.running => Ok(DiffBase::Trees {
            from: snapshot.commit_sha.clone(),
            to: None,
        }),
        None => Err("This turn has no end snapshot"),
    }
}

/// One group's status and diff. Never fails: a refusal from git is the group's `error`.
async fn read_group(
    git: &Git,
    group: &Group,
    base: ChangesBase,
    turn: Option<&TurnRead>,
    pull_request: Option<ChatPullRequest>,
    ignore_whitespace: bool,
) -> RepoChanges {
    let cancel = CancellationToken::new();
    let status = match ot_git::status(git, &group.path, &cancel).await {
        Ok(status) => status,
        Err(err) => return unreadable(group, pull_request, err.to_string()),
    };
    let base = match base {
        ChangesBase::Head => DiffBase::Head,
        ChangesBase::MergeBase => DiffBase::MergeBase {
            default_branch: default_branch_of(git, group, &cancel).await,
        },
        ChangesBase::Turn { .. } => {
            match turn.map_or(Err(SNAPSHOT_GONE), |turn| turn_base(group, turn)) {
                Ok(base) => base,
                Err(note) => {
                    let mut changes = unreadable(group, pull_request, String::new());
                    changes.error = None;
                    changes.branch = status.branch;
                    changes.upstream = status.upstream;
                    changes.ahead = status.ahead;
                    changes.behind = status.behind;
                    changes.diff.note = Some(note.to_owned());
                    return changes;
                }
            }
        }
    };
    let diff =
        match ot_git::diff_ignoring(git, &group.path, &base, ignore_whitespace, &cancel).await {
            Ok(diff) => diff,
            Err(err) => return unreadable(group, pull_request, err.to_string()),
        };
    RepoChanges {
        repository_id: group.repository.id,
        checkout_id: group.checkout_id,
        path: group.path.to_string_lossy().into_owned(),
        name: group.name.clone(),
        branch: status.branch,
        upstream: status.upstream,
        ahead: status.ahead,
        behind: status.behind,
        is_submodule: group.is_submodule,
        parent_checkout_id: group.parent,
        diff: repo_diff(diff),
        pull_request,
        error: None,
    }
}

/// `- path (+added -removed)` lines for the text model.
fn summary_of(diff: &ot_git::Diff) -> String {
    let mut lines: Vec<String> = diff
        .files
        .iter()
        .take(SUMMARY_FILES)
        .map(|file| format!("- {} (+{} -{})", file.path, file.additions, file.deletions))
        .collect();
    if diff.files.len() > SUMMARY_FILES {
        lines.push(format!("- and {} more", diff.files.len() - SUMMARY_FILES));
    }
    format!("Changed files:\n{}", lines.join("\n"))
}

/// The header of a commit made for a chat when nothing better is known.
fn fallback_message(chat: &Chat, conventions: &CommitConventions) -> String {
    let title: String = chat
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect();
    if conventions.style == CommitStyle::FreeForm {
        return if conventions.capitalises() {
            let mut chars = title.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        } else {
            title
        };
    }
    format!("chore: changes from chat \"{title}\"")
}

/// What Ship all has to do in the working tree at `dir`: nothing (`None`), or push, committing
/// first when the answer is `true`.
async fn to_ship(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<bool>, GitError> {
    let status = ot_git::status(git, dir, cancel).await?;
    let dirty = !status.is_clean();
    let unpushed = status.ahead > 0
        || ot_git::has_unpushed(git, dir, cancel)
            .await
            .unwrap_or(false);
    Ok((dirty || unpushed).then_some(dirty))
}

fn is_https(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

impl Service {
    async fn chat_for_git(&self, chat_id: ChatId) -> RpcResult<Chat> {
        self.store
            .get_chat(chat_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("chat {chat_id}")).into())
    }

    /// The local hooks the `git push`es of a permission request of `turn` would run, per
    /// repository (OT plan 01a29438, P4).
    pub(crate) async fn push_hooks_of(
        &self,
        turn: &ChatTurn,
        request_id: &str,
    ) -> RpcResult<Vec<PushConfirmation>> {
        let request = self
            .store
            .get_permission_request(turn.id, request_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("permission request".to_owned()))?;
        let command = request.input.get("command").and_then(|c| c.as_str());
        let pushes = command.map(git_pushes).unwrap_or_default();
        if request.tool != "Bash" || pushes.is_empty() {
            return Ok(Vec::new());
        }
        let checkouts = self
            .store
            .thread_checkouts(&turn.targets)
            .await
            .map_err(store_error)?;
        // The folder the agent says the command runs in, when it says one.
        let named = ["cwd", "workdir", "working_directory", "path"]
            .iter()
            .find_map(|key| request.input.get(*key).and_then(|v| v.as_str()))
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let mut found: Vec<PushConfirmation> = Vec::new();
        for push in pushes {
            // A folder the line names is where it pushes. Without one the agent's shell may be in
            // any of the thread's checkouts, so each is asked.
            let start = named
                .clone()
                .or_else(|| checkouts.first().map(|c| PathBuf::from(&c.path)));
            let folder = (named.is_some() || !push.folders.is_empty())
                .then(|| {
                    push.folders
                        .iter()
                        .fold(start, |at, next| at.map(|at| at.join(next)))
                })
                .flatten()
                .filter(|folder| folder.is_dir());
            let folders = folder.map_or_else(
                || checkouts.iter().map(|c| PathBuf::from(&c.path)).collect(),
                |folder| vec![folder],
            );
            for folder in folders {
                // A folder that is no working tree has no push to speak of.
                let Ok(mut hooks) = ot_git::push_hooks(&git, &folder, &cancel).await else {
                    continue;
                };
                if push.no_verify {
                    hooks.retain(|hook| !hook.starts_with("pre-push"));
                }
                if hooks.is_empty() {
                    continue;
                }
                let name = self
                    .folder_repository_name(&git, &folder, &checkouts)
                    .await?;
                let entry = PushConfirmation {
                    repository_name: name,
                    hooks,
                };
                if !found.contains(&entry) {
                    found.push(entry);
                }
            }
        }
        Ok(found)
    }

    /// The name of the repository `folder` is in: the thread's checkout it is the top of, else the
    /// folder's own name.
    async fn folder_repository_name(
        &self,
        git: &Git,
        folder: &Path,
        checkouts: &[ThreadCheckout],
    ) -> RpcResult<String> {
        let top = ot_git::toplevel(git, folder, &CancellationToken::new())
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| folder.to_path_buf());
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let top = real(&top);
        for checkout in checkouts {
            if real(Path::new(&checkout.path)) == top
                && let Some(repository) = self
                    .store
                    .get_repository(checkout.repository_id)
                    .await
                    .map_err(store_error)?
            {
                return Ok(repository.name);
            }
        }
        Ok(top.file_name().map_or_else(
            || top.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        ))
    }

    /// The chat's groups: each target checkout, then its checked-out submodules. A target that
    /// is no longer registered is left out. A checkout shown once is not shown again (a
    /// submodule that is also a target keeps its place under the parent).
    async fn chat_groups(&self, chat: &Chat, git: &Git) -> RpcResult<Vec<Group>> {
        let cancel = CancellationToken::new();
        let registered = self.store.list_checkouts(None).await.map_err(store_error)?;
        let by_id: HashMap<CheckoutId, &Checkout> = registered.iter().map(|c| (c.id, c)).collect();
        let by_path: HashMap<&str, &Checkout> =
            registered.iter().map(|c| (c.path.as_str(), c)).collect();
        let mut repositories: HashMap<RepositoryId, Repository> = HashMap::new();
        let mut seen: HashSet<CheckoutId> = HashSet::new();
        let mut groups = Vec::new();
        for id in &chat.targets {
            let Some(checkout) = by_id.get(id) else {
                continue;
            };
            if !seen.insert(checkout.id) {
                continue;
            }
            let Some(repository) = self
                .group_repository(&mut repositories, checkout.repository_id)
                .await?
            else {
                continue;
            };
            let dir = PathBuf::from(&checkout.path);
            groups.push(Group {
                checkout_id: Some(checkout.id),
                repository: repository.clone(),
                path: dir.clone(),
                name: repository.name.clone(),
                is_submodule: false,
                parent: None,
            });
            let submodules = ot_git::submodule_paths(git, &dir, &cancel)
                .await
                .unwrap_or_default();
            for relative in submodules {
                let path = dir.join(&relative);
                let found = by_path.get(path.to_string_lossy().as_ref()).copied();
                if let Some(found) = found {
                    if !seen.insert(found.id) {
                        continue;
                    }
                    let Some(sub) = self
                        .group_repository(&mut repositories, found.repository_id)
                        .await?
                    else {
                        continue;
                    };
                    groups.push(Group {
                        checkout_id: Some(found.id),
                        repository: sub.clone(),
                        path,
                        name: sub.name.clone(),
                        is_submodule: true,
                        parent: Some(checkout.id),
                    });
                } else {
                    let name = relative.file_name().map_or_else(
                        || relative.to_string_lossy().into_owned(),
                        |name| name.to_string_lossy().into_owned(),
                    );
                    groups.push(Group {
                        checkout_id: None,
                        repository: repository.clone(),
                        path,
                        name,
                        is_submodule: true,
                        parent: Some(checkout.id),
                    });
                }
            }
        }
        Ok(groups)
    }

    async fn group_repository(
        &self,
        cache: &mut HashMap<RepositoryId, Repository>,
        id: RepositoryId,
    ) -> RpcResult<Option<Repository>> {
        if let Some(found) = cache.get(&id) {
            return Ok(Some(found.clone()));
        }
        let found = self.store.get_repository(id).await.map_err(store_error)?;
        if let Some(repository) = &found {
            cache.insert(id, repository.clone());
        }
        Ok(found)
    }

    /// The group an action on `checkout_id` runs in: one of the chat's targets or a registered
    /// submodule inside one.
    async fn action_group(&self, chat: &Chat, checkout_id: CheckoutId) -> RpcResult<Group> {
        let groups = self.chat_groups(chat, &Git::new("git")).await?;
        groups
            .into_iter()
            .find(|group| group.checkout_id == Some(checkout_id))
            .map_or_else(
                || {
                    invalid(format!(
                        "checkout {checkout_id} is not one of this chat's targets or a submodule \
                         of one"
                    ))
                },
                Ok,
            )
    }

    /// `chat.changes` with whitespace shown.
    pub(crate) async fn chat_changes(
        &self,
        chat_id: ChatId,
        base: Option<ChangesBase>,
    ) -> RpcResult<ChatChanges> {
        self.chat_changes_ws(chat_id, base, false).await
    }

    /// `chat.changes`; `ignore_whitespace` is `git diff -w`.
    pub(crate) async fn chat_changes_ws(
        &self,
        chat_id: ChatId,
        base: Option<ChangesBase>,
        ignore_whitespace: bool,
    ) -> RpcResult<ChatChanges> {
        let chat = self.chat_for_git(chat_id).await?;
        let git = Git::new("git");
        let groups = self.chat_groups(&chat, &git).await?;
        let base = base.unwrap_or_default();
        let turn = match base {
            ChangesBase::Turn { turn_id } => {
                Some(Arc::new(self.turn_read(chat_id, turn_id).await?))
            }
            _ => None,
        };
        let permits = Arc::new(Semaphore::new(CHANGES_CONCURRENCY));
        let mut tasks = JoinSet::new();
        let pull_request_of = |group: &Group| {
            group.checkout_id.and_then(|_| {
                chat.pull_requests
                    .iter()
                    .find(|pr| pr.repository_id == group.repository.id)
                    .cloned()
            })
        };
        for (index, group) in groups.iter().enumerate() {
            let (permits, git, group) = (Arc::clone(&permits), git.clone(), group.clone());
            let pull_request = pull_request_of(&group);
            let turn = turn.clone();
            tasks.spawn(async move {
                let _permit = permits.acquire_owned().await;
                let read = read_group(
                    &git,
                    &group,
                    base,
                    turn.as_deref(),
                    pull_request,
                    ignore_whitespace,
                )
                .await;
                (index, read)
            });
        }
        let mut read: Vec<Option<RepoChanges>> = vec![None; groups.len()];
        while let Some(done) = tasks.join_next().await {
            if let Ok((index, changes)) = done {
                read[index] = Some(changes);
            }
        }
        let groups = groups
            .iter()
            .zip(read)
            .map(|(group, changes)| {
                changes.unwrap_or_else(|| {
                    unreadable(
                        group,
                        pull_request_of(group),
                        "reading the changes failed unexpectedly".to_owned(),
                    )
                })
            })
            .collect();
        let snapshot_turns = self.snapshot_turns(chat_id).await;
        let mut changes = ChatChanges {
            groups,
            snapshot_turns,
        };
        self.apply_review_marks(chat_id, base, &mut changes).await;
        Ok(changes)
    }

    /// The snapshots of one turn of the chat, and whether it still runs.
    async fn turn_read(
        &self,
        chat_id: ChatId,
        turn_id: ot_api::domain::ChatTurnId,
    ) -> RpcResult<TurnRead> {
        let mut snapshots = self
            .store
            .turn_snapshots(turn_id)
            .await
            .map_err(store_error)?;
        snapshots.retain(|one| one.chat_id == chat_id);
        let running = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .is_some_and(|turn| turn.chat_id == chat_id && turn.status == TurnStatus::Running);
        Ok(TurnRead { snapshots, running })
    }

    /// The chat's turns that still have a snapshot, newest first. A store failure gives none.
    async fn snapshot_turns(&self, chat_id: ChatId) -> Vec<ot_api::domain::ChatTurnId> {
        let rows = match self.store.chat_snapshots(chat_id).await {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, chat = %chat_id, "could not list the chat's snapshots");
                return Vec::new();
            }
        };
        let mut turns = Vec::new();
        for row in rows {
            if !turns.contains(&row.turn_id) {
                turns.push(row.turn_id);
            }
        }
        turns
    }

    /// Set each file's `looked_at` from the chat's marks, and (for the default merge-base view,
    /// which is what To review follows) record the files and fingerprints now seen. Best effort:
    /// a store failure leaves the files unmarked and is logged, never a failed read.
    async fn apply_review_marks(
        &self,
        chat_id: ChatId,
        base: ChangesBase,
        changes: &mut ChatChanges,
    ) {
        let marks = match self.store.chat_file_marks(chat_id).await {
            Ok(marks) => marks,
            Err(err) => {
                tracing::warn!(%err, chat = %chat_id, "could not read the chat's file marks");
                return;
            }
        };
        for group in &mut changes.groups {
            let Some(checkout_id) = group.checkout_id else {
                continue;
            };
            for file in &mut group.diff.files {
                file.looked_at = marks
                    .get(&(checkout_id, file.path.clone()))
                    .is_some_and(|mark| *mark == file.fingerprint);
            }
            if base == ChangesBase::MergeBase && group.error.is_none() {
                let files: Vec<(String, String)> = group
                    .diff
                    .files
                    .iter()
                    .map(|file| (file.path.clone(), file.fingerprint.clone()))
                    .collect();
                if let Err(err) = self
                    .store
                    .replace_chat_review_files(chat_id, checkout_id, &files)
                    .await
                {
                    tracing::warn!(%err, chat = %chat_id, "could not record the chat's changed files");
                }
            }
        }
    }

    /// The folder of one of the chat's checkouts (a target or a registered submodule of one), for
    /// the Files view.
    pub(crate) async fn chat_checkout_dir(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> RpcResult<PathBuf> {
        let chat = self.chat_for_git(chat_id).await?;
        Ok(self.action_group(&chat, checkout_id).await?.path)
    }

    /// `chat.changes.mark`.
    pub(crate) async fn chat_changes_mark(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: &str,
        fingerprint: &str,
    ) -> RpcResult<()> {
        if fingerprint.is_empty() {
            return invalid("a mark needs the file's fingerprint");
        }
        self.store
            .mark_chat_file(chat_id, checkout_id, path, fingerprint)
            .await
            .map_err(store_error)
    }

    /// `chat.commits`.
    pub(crate) async fn chat_commits(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        limit: Option<u32>,
    ) -> RpcResult<ChatCommits> {
        let chat = self.chat_for_git(chat_id).await?;
        let group = self.action_group(&chat, checkout_id).await?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let default_branch = default_branch_of(&git, &group, &cancel).await;
        let limit = limit.map_or(MAX_COMMITS, |limit| limit.clamp(1, MAX_COMMITS)) as usize;
        let (scope, found) =
            ot_git::branch_commits(&git, &group.path, &default_branch, limit, &cancel)
                .await
                .map_err(|err| ApiError::Invalid(err.to_string()))?;
        Ok(ChatCommits {
            scope: match scope {
                ot_git::CommitScope::Branch => CommitsScope::Branch,
                ot_git::CommitScope::History => CommitsScope::History,
            },
            default_branch,
            commits: found
                .into_iter()
                .map(|commit| ChatCommit {
                    sha: commit.sha,
                    subject: commit.subject,
                    committed_at: commit.committed_at,
                })
                .collect(),
        })
    }

    /// `chat.commitChanges`: refused for a sha that is not in the history of the checkout's `HEAD`.
    pub(crate) async fn chat_commit_changes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: &str,
        ignore_whitespace: bool,
    ) -> RpcResult<RepoDiff> {
        if sha.len() < 4 || sha.len() > 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return invalid("a commit is named by its sha");
        }
        let chat = self.chat_for_git(chat_id).await?;
        let group = self.action_group(&chat, checkout_id).await?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let outside =
            || ApiError::Invalid(format!("commit {sha} is not in this checkout's history"));
        let full = git
            .output(
                &group.path,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &format!("{sha}^{{commit}}"),
                ],
                &cancel,
            )
            .await
            .map_err(|err| ApiError::Invalid(err.to_string()))?;
        let full = full.stdout.trim().to_owned();
        if !full.is_empty()
            && !ot_git::is_ancestor(&git, &group.path, &full, "HEAD", &cancel)
                .await
                .map_err(|err| ApiError::Invalid(err.to_string()))?
        {
            return Err(outside().into());
        }
        if full.is_empty() {
            return Err(outside().into());
        }
        let diff =
            ot_git::diff_commit_ignoring(&git, &group.path, &full, ignore_whitespace, &cancel)
                .await
                .map_err(|err| ApiError::Invalid(err.to_string()))?;
        Ok(repo_diff(diff))
    }

    /// `chat.changes.unmark`.
    pub(crate) async fn chat_changes_unmark(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: &str,
    ) -> RpcResult<()> {
        self.store
            .unmark_chat_file(chat_id, checkout_id, path)
            .await
            .map_err(store_error)
    }

    /// Record a chat's changed files after a turn ended, so To review follows without anyone
    /// opening the changes. Reads the merge-base diff exactly as `chat.changes` does.
    pub(crate) async fn refresh_review_files(&self, chat_id: ChatId) {
        if let Err(err) = self.chat_changes(chat_id, None).await {
            tracing::debug!(chat = %chat_id, ?err, "could not read a finished chat's changes");
        }
    }

    /// The remote a repository's pushes and pull requests go to: the source control setting.
    async fn remote_name(&self, repository: &Repository) -> RpcResult<String> {
        let setting = self
            .store
            .resolve_setting(SettingKey::SourceControlRemote, Some(repository.id))
            .await
            .map_err(store_error)?;
        Ok(setting
            .value
            .as_str()
            .map(str::trim)
            .filter(|remote| !remote.is_empty())
            .unwrap_or("origin")
            .to_owned())
    }

    /// The `-c` pairs a push to `remote` needs: the forge CLI's credential helper when the
    /// remote is HTTPS, as `repository.publish` does.
    async fn push_config(
        &self,
        git: &Git,
        group: &Group,
        remote: &str,
        kind: Option<ForgeKind>,
    ) -> Vec<String> {
        let kind = match kind {
            Some(kind) => Some(kind),
            None => self.forges.kind_of(&group.repository).await.ok(),
        };
        let url = git
            .output(
                &group.path,
                &["config", "--get", &format!("remote.{remote}.url")],
                &CancellationToken::new(),
            )
            .await
            .ok()
            .map(|out| out.stdout.trim().to_owned())
            .unwrap_or_default();
        if is_https(&url) {
            credential_helper(kind)
        } else {
            Vec::new()
        }
    }

    /// A commit message from the text model (when one is set up) for the working tree's changes,
    /// in the repository's own commit style. `refusal` is a message the commit-msg hook refused
    /// and what the hook said, to be corrected.
    async fn generated_commit_message(
        &self,
        chat: &Chat,
        git: &Git,
        dir: &Path,
        conventions: &CommitConventions,
        refusal: Option<(&str, &str)>,
    ) -> Option<String> {
        let textgen = &self.textgen_settings.textgen;
        textgen.generator()?;
        let diff = ot_git::diff(git, dir, &DiffBase::Head, &CancellationToken::new())
            .await
            .ok()?;
        let mut details = summary_of(&diff);
        if let Some(conventions) = conventions.describe() {
            details.push_str("\n\n");
            details.push_str(&conventions);
        }
        if let Some((refused, output)) = refusal {
            details.push_str(&format!(
                "\n\nThe commit message below was refused by the repository's commit-msg hook. \
                 Write a corrected message that breaks none of the rules the hook reports.\n\n\
                 Refused message:\n{}\n\nHook output:\n{}",
                refused.trim(),
                output.trim()
            ));
        }
        let context = TextContext::new(chat.title.clone())
            .with_details(self.without_chat_secrets(chat, details))
            .with_free_form(conventions.style == CommitStyle::FreeForm)
            .with_instructions(self.project_commit_instructions(chat).await);
        let text = textgen.generate(TextKind::CommitMessage, &context).await?;
        text.lines()
            .next()
            .is_some_and(|header| !header.trim().is_empty())
            .then_some(text)
    }

    /// A thread's diff for the text model, without the thread's live secrets: its agent may have
    /// written one to a file.
    fn without_chat_secrets(&self, chat: &Chat, mut text: String) -> String {
        if let Some(scrubber) = self.store.chat_scrubber(chat.id) {
            scrubber.string(&mut text);
        }
        text
    }

    /// The commit and pull request instructions of the chat's project, if it has its own; the
    /// text generator falls back to the global ones.
    async fn project_commit_instructions(&self, chat: &Chat) -> Option<String> {
        match self.store.chat_commit_instructions(chat.id).await {
            Ok(text) => text,
            Err(err) => {
                tracing::warn!(%err, chat = %chat.id, "could not read the commit instructions");
                None
            }
        }
    }

    /// A pull request's title and body from the text model (when one is set up).
    async fn generated_pull_request(
        &self,
        chat: &Chat,
        git: &Git,
        dir: &Path,
        base: &str,
    ) -> Option<(String, String)> {
        let textgen = &self.textgen_settings.textgen;
        textgen.generator()?;
        let diff = ot_git::diff(
            git,
            dir,
            &DiffBase::MergeBase {
                default_branch: base.to_owned(),
            },
            &CancellationToken::new(),
        )
        .await
        .ok()?;
        let context = TextContext::new(chat.title.clone())
            .with_details(self.without_chat_secrets(chat, summary_of(&diff)))
            .with_instructions(self.project_commit_instructions(chat).await);
        let text = textgen.generate(TextKind::PullRequest, &context).await?;
        let pr = PullRequestText::split(&text);
        (!pr.title.is_empty()).then_some((pr.title, pr.body))
    }

    /// `message` if the repository's commit-msg hook accepts it (or there is none, or git cannot
    /// run it by name); else the generator's correction, once. `Err` is the hook's output when
    /// the message, or its correction, is refused.
    async fn hook_checked(
        &self,
        chat: &Chat,
        git: &Git,
        dir: &Path,
        conventions: &CommitConventions,
        message: String,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let output = match ot_git::check_commit_msg(git, dir, &message, cancel).await {
            Ok(HookCheck::Refused(output)) => output,
            _ => return Ok(message),
        };
        let retry = self
            .generated_commit_message(chat, git, dir, conventions, Some((&message, &output)))
            .await;
        let Some(retry) = retry else {
            return Err(output);
        };
        match ot_git::check_commit_msg(git, dir, &retry, cancel).await {
            Ok(HookCheck::Refused(output)) => Err(output),
            _ => Ok(retry),
        }
    }

    /// Commit the group's changes. Sets `result.committed`, or `result.error` on a failure.
    async fn commit_step(
        &self,
        chat: &Chat,
        group: &Group,
        message: Option<String>,
        all: bool,
        result: &mut RepoActionResult,
    ) {
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let message = match message.filter(|message| !message.trim().is_empty()) {
            Some(message) => message,
            None => {
                let conventions = commit_conventions::collect(
                    &git,
                    &group.path,
                    None,
                    "HEAD",
                    &ConfigCommand::default(),
                    &cancel,
                )
                .await;
                let message = match self
                    .generated_commit_message(chat, &git, &group.path, &conventions, None)
                    .await
                {
                    Some(message) => message,
                    None => fallback_message(chat, &conventions),
                };
                // The repository's own commit-msg hook, whatever tool it is, judges the message
                // before the commit: a refusal is a message problem. One retry with what it said.
                match self
                    .hook_checked(chat, &git, &group.path, &conventions, message, &cancel)
                    .await
                {
                    Ok(message) => message,
                    Err(output) => {
                        result.error = Some(failure(
                            GitActionStep::Commit,
                            format!(
                                "the commit-msg hook refused the commit message:\n{}",
                                output.trim()
                            ),
                        ));
                        return;
                    }
                }
            }
        };
        let outcome = ot_git::commit(
            &git,
            &group.path,
            CommitRequest { message, all },
            &CancellationToken::new(),
        )
        .await;
        match outcome {
            Ok(outcome) => {
                result.committed = Some(CommittedChange {
                    sha: outcome.sha,
                    subject: outcome.subject,
                });
            }
            Err(GitError::NothingToCommit) => {
                result.error = Some(failure(GitActionStep::Commit, "there is nothing to commit"));
            }
            Err(err) => result.error = Some(failure(GitActionStep::Commit, err.to_string())),
        }
    }

    /// Whether a push of `group` waits for the user's yes (OT plan 01a29438, P4): the chat is
    /// below full access, the call carries no confirmation and the push would run hooks. Sets
    /// `result.needs_confirmation`, or `result.error` when the hooks cannot be listed.
    async fn push_held(
        &self,
        chat: &Chat,
        group: &Group,
        confirmed: bool,
        result: &mut RepoActionResult,
    ) -> bool {
        if confirmed || chat.access == ChatAccess::FullAccess {
            return false;
        }
        let git = Git::new("git");
        match ot_git::push_hooks(&git, &group.path, &CancellationToken::new()).await {
            Ok(hooks) if hooks.is_empty() => false,
            Ok(hooks) => {
                result.needs_confirmation = Some(Box::new(PushConfirmation {
                    repository_name: group.name.clone(),
                    hooks,
                }));
                true
            }
            Err(err) => {
                result.error = Some(failure(GitActionStep::Push, err.to_string()));
                true
            }
        }
    }

    /// Push the group's branch to `remote` with its upstream. Sets `result.pushed`, or
    /// `result.error` (with `step`) on a failure.
    async fn push_step(
        &self,
        group: &Group,
        remote: &str,
        kind: Option<ForgeKind>,
        step: GitActionStep,
        result: &mut RepoActionResult,
    ) {
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let branch = match ot_git::current_branch(&git, &group.path, &cancel).await {
            Ok(Some(branch)) => branch,
            Ok(None) => {
                result.error = Some(failure(
                    step,
                    "HEAD is detached: check out a branch to push it",
                ));
                return;
            }
            Err(err) => {
                result.error = Some(failure(step, err.to_string()));
                return;
            }
        };
        let config = self.push_config(&git, group, remote, kind).await;
        match ot_git::push_upstream_detecting_rejection(
            &git,
            &group.path,
            remote,
            &branch,
            &config,
            &cancel,
        )
        .await
        {
            Ok(outcome) => result.pushed = result.pushed || !outcome.up_to_date,
            Err(GitError::PushRejected(_)) => {
                result.error = Some(failure(
                    step,
                    format!(
                        "{remote} has commits {branch} lacks: pull or rebase, then push again \
                         (a push is never forced)"
                    ),
                ));
            }
            Err(err) => result.error = Some(failure(step, err.to_string())),
        }
    }

    /// Open (or find) the chat's pull request for the group, pushing first when the branch has no
    /// upstream or is ahead. Sets `result.pull_request` and `result.pushed`, or `result.error`.
    /// Answers what a new pull request needs for its links when one was opened.
    #[allow(clippy::too_many_arguments)]
    async fn pull_request_step(
        &self,
        chat: &Chat,
        group: &Group,
        title: Option<String>,
        body: Option<String>,
        draft: Option<bool>,
        index: usize,
        confirmed: bool,
        result: &mut RepoActionResult,
    ) -> Option<Opened> {
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let resolved = match self.forges.resolve(&group.repository, None).await {
            Ok(resolved) => resolved,
            Err(unavailable) => {
                result.error = Some(failure(GitActionStep::PullRequest, unavailable.0));
                return None;
            }
        };
        let status = match ot_git::status(&git, &group.path, &cancel).await {
            Ok(status) => status,
            Err(err) => {
                result.error = Some(failure(GitActionStep::PullRequest, err.to_string()));
                return None;
            }
        };
        if status.upstream.is_none() || status.ahead > 0 {
            if self.push_held(chat, group, confirmed, result).await {
                return None;
            }
            self.push_step(
                group,
                &resolved.remote,
                Some(resolved.kind),
                GitActionStep::Push,
                result,
            )
            .await;
            if result.error.is_some() {
                return None;
            }
        }
        let existing = match self.store.chat_pull_requests(chat.id).await {
            Ok(all) => all
                .into_iter()
                .find(|pr| pr.repository_id == group.repository.id),
            Err(err) => {
                result.error = Some(failure(GitActionStep::PullRequest, err.to_string()));
                return None;
            }
        };
        if let Some(existing) = existing {
            result.pull_request = Some(existing);
            return None;
        }
        let Some(branch) = status.branch else {
            result.error = Some(failure(
                GitActionStep::PullRequest,
                "HEAD is detached: check out a branch to open a pull request",
            ));
            return None;
        };
        let base = match resolved.base.clone() {
            Some(base) => base,
            None => default_branch_of(&git, group, &cancel).await,
        };
        let head_sha = match ot_git::head(&git, &group.path, &cancel).await {
            Ok(sha) => sha,
            Err(err) => {
                result.error = Some(failure(GitActionStep::PullRequest, err.to_string()));
                return None;
            }
        };
        let generated = if title.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            None
        } else {
            self.generated_pull_request(chat, &git, &group.path, &base)
                .await
        };
        let title = title
            .filter(|title| !title.trim().is_empty())
            .or_else(|| generated.as_ref().map(|(title, _)| title.clone()))
            .unwrap_or_else(|| {
                fallback_message(chat, &CommitConventions::detect(false, None, &[]))
            });
        let body = body
            .or_else(|| generated.map(|(_, body)| body))
            .unwrap_or_else(|| format!("Opened from chat \"{}\".", chat.title.trim()));
        let request = PullRequestRequest {
            kind: resolved.kind,
            worktree: group.path.clone(),
            remote: resolved.remote.clone(),
            branch,
            base,
            draft: draft.unwrap_or(resolved.draft),
            own_history: head_sha.clone(),
            recorded_heads: Vec::new(),
            head_sha,
            title,
            body: body.clone(),
        };
        let number = match resolved.forge.open_pull_request(&request, &cancel).await {
            Ok(number) => number,
            Err(err) => {
                result.error = Some(failure(GitActionStep::PullRequest, err.to_string()));
                return None;
            }
        };
        let url = match resolved
            .forge
            .pull_request(&group.path, number, &cancel)
            .await
        {
            Ok(found) if !found.url.trim().is_empty() => found.url,
            Ok(_) => {
                result.error = Some(failure(
                    GitActionStep::PullRequest,
                    format!("opened pull request #{number} but the forge gave no address for it"),
                ));
                return None;
            }
            Err(err) => {
                result.error = Some(failure(
                    GitActionStep::PullRequest,
                    format!("opened pull request #{number} but could not read it back: {err}"),
                ));
                return None;
            }
        };
        match self
            .store
            .upsert_chat_pull_request(chat.id, group.repository.id, &url, Some(number))
            .await
        {
            Ok(stored) => result.pull_request = Some(stored),
            Err(err) => {
                result.error = Some(failure(
                    GitActionStep::PullRequest,
                    format!("opened {url} but could not record it: {err}"),
                ));
                return None;
            }
        }
        Some(Opened {
            index,
            repository_id: group.repository.id,
            number,
            body,
            path: group.path.clone(),
            forge: resolved.forge,
        })
    }

    /// `chat.commit`.
    pub(crate) async fn chat_commit(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<String>,
        all: Option<bool>,
    ) -> RpcResult<RepoActionResult> {
        let chat = self.chat_for_git(chat_id).await?;
        let group = self.action_group(&chat, checkout_id).await?;
        let mut result = RepoActionResult::new(checkout_id, group.repository.id);
        self.commit_step(&chat, &group, message, all.unwrap_or(true), &mut result)
            .await;
        Ok(result)
    }

    /// `chat.push`.
    pub(crate) async fn chat_push(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<RepoActionResult> {
        let chat = self.chat_for_git(chat_id).await?;
        let group = self.action_group(&chat, checkout_id).await?;
        let mut result = RepoActionResult::new(checkout_id, group.repository.id);
        let confirmed = confirm_hooks.unwrap_or(false);
        if self.push_held(&chat, &group, confirmed, &mut result).await {
            return Ok(result);
        }
        let remote = self.remote_name(&group.repository).await?;
        self.push_step(&group, &remote, None, GitActionStep::Push, &mut result)
            .await;
        Ok(result)
    }

    /// `chat.openPullRequest`.
    pub(crate) async fn chat_open_pull_request(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        title: Option<String>,
        body: Option<String>,
        draft: Option<bool>,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<RepoActionResult> {
        let chat = self.chat_for_git(chat_id).await?;
        let group = self.action_group(&chat, checkout_id).await?;
        let mut result = RepoActionResult::new(checkout_id, group.repository.id);
        let confirmed = confirm_hooks.unwrap_or(false);
        self.pull_request_step(&chat, &group, title, body, draft, 0, confirmed, &mut result)
            .await;
        Ok(result)
    }

    /// `chat.shipAll`.
    pub(crate) async fn chat_ship_all(
        &self,
        chat_id: ChatId,
        messages: Option<ShipMessages>,
        draft: Option<bool>,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<Vec<RepoActionResult>> {
        let chat = self.chat_for_git(chat_id).await?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let groups = self.chat_groups(&chat, &git).await?;
        let messages = messages.unwrap_or_default();

        // A submodule goes before its parent: the parent's commit then records a pointer to a
        // commit that is already pushed.
        let mut order = Vec::with_capacity(groups.len());
        let mut at = 0;
        while at < groups.len() {
            let start = at;
            at += 1;
            while at < groups.len() && groups[at].is_submodule {
                at += 1;
            }
            order.extend(start + 1..at);
            order.push(start);
        }

        let mut results: Vec<Option<RepoActionResult>> = vec![None; groups.len()];
        let confirmed = confirm_hooks.unwrap_or(false);
        // Every repository's push hooks are asked about once, before anything is committed or
        // pushed.
        let mut held = Vec::new();
        for &index in &order {
            let group = &groups[index];
            let Some(checkout_id) = group.checkout_id else {
                continue;
            };
            // A status that cannot be read is reported by the loop below.
            if !matches!(to_ship(&git, &group.path, &cancel).await, Ok(Some(_))) {
                continue;
            }
            let mut result = RepoActionResult::new(checkout_id, group.repository.id);
            if self.push_held(&chat, group, confirmed, &mut result).await {
                held.push(result);
            }
        }
        if !held.is_empty() {
            return Ok(held);
        }

        let mut opened: Vec<Opened> = Vec::new();
        for index in order {
            let group = &groups[index];
            let Some(checkout_id) = group.checkout_id else {
                continue;
            };
            // Read here, not above: a submodule's commit can dirty its parent.
            let dirty = match to_ship(&git, &group.path, &cancel).await {
                Ok(Some(dirty)) => dirty,
                Ok(None) => continue,
                Err(err) => {
                    let mut result = RepoActionResult::new(checkout_id, group.repository.id);
                    result.error = Some(failure(GitActionStep::Commit, err.to_string()));
                    results[index] = Some(result);
                    continue;
                }
            };
            let mut result = RepoActionResult::new(checkout_id, group.repository.id);
            if dirty {
                self.commit_step(
                    &chat,
                    group,
                    messages.get(&checkout_id).cloned(),
                    true,
                    &mut result,
                )
                .await;
            }
            // A push not foreseen above (the parent of a submodule just committed) asks here.
            if result.error.is_none()
                && let Some(new) = self
                    .pull_request_step(
                        &chat,
                        group,
                        None,
                        None,
                        draft,
                        index,
                        confirmed,
                        &mut result,
                    )
                    .await
            {
                opened.push(new);
            }
            results[index] = Some(result);
        }

        self.link_pull_requests(chat_id, &opened, &mut results)
            .await;
        Ok(results.into_iter().flatten().collect())
    }

    /// One edit per pull request this run opened: append the chat's other pull requests to its
    /// body. Skipped when the chat has only one. A failed edit is a warning on that result.
    async fn link_pull_requests(
        &self,
        chat_id: ChatId,
        opened: &[Opened],
        results: &mut [Option<RepoActionResult>],
    ) {
        if opened.is_empty() {
            return;
        }
        let all = match self.store.chat_pull_requests(chat_id).await {
            Ok(all) if all.len() > 1 => all,
            _ => return,
        };
        let mut names: HashMap<RepositoryId, String> = HashMap::new();
        for pr in &all {
            if let Ok(Some(repository)) = self.store.get_repository(pr.repository_id).await {
                names.insert(pr.repository_id, repository.name);
            }
        }
        for pr in opened {
            let links: Vec<String> = all
                .iter()
                .filter(|other| other.repository_id != pr.repository_id)
                .map(|other| {
                    let name = names
                        .get(&other.repository_id)
                        .map_or("pull request", String::as_str);
                    format!("- [{name}]({})", other.url)
                })
                .collect();
            let body = if pr.body.trim().is_empty() {
                format!("## Related pull requests\n\n{}\n", links.join("\n"))
            } else {
                format!(
                    "{}\n\n## Related pull requests\n\n{}\n",
                    pr.body.trim_end(),
                    links.join("\n")
                )
            };
            let edited = pr
                .forge
                .update_pull_request_body(&pr.path, pr.number, &body, &CancellationToken::new())
                .await;
            if let Err(err) = edited
                && let Some(result) = results[pr.index].as_mut()
            {
                result.warnings.push(format!(
                    "could not link the other pull requests into #{}: {err}",
                    pr.number
                ));
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::Command;
    use std::sync::Arc;

    use jsonrpsee::core::params::ObjectParams;
    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::domain::{
        ChatAccess, CheckoutKind, NewChat, NewChatTurn, NewCheckout, NewRepository, RepositoryId,
    };
    use ot_api::{ChatFileContent, ChatFileList, FileChangeKind, GitActionStep};
    use serde_json::{Value, json};

    use super::*;
    use crate::{Config, ForgeChoice};

    fn sh(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, text).expect("write");
    }

    /// A repository with one commit on `main`, an identity, and no remote.
    fn repo(dir: &Path) {
        std::fs::create_dir_all(dir).expect("mkdir");
        sh(dir, &["init", "-q", "-b", "main"]);
        sh(dir, &["config", "user.name", "t"]);
        sh(dir, &["config", "user.email", "t@example.com"]);
        sh(dir, &["config", "commit.gpgsign", "false"]);
        write(dir, "a.txt", "a\n");
        sh(dir, &["add", "-A"]);
        sh(dir, &["commit", "-q", "-m", "init"]);
    }

    /// A bare repository `origin` for `dir`, with `main` pushed and tracked.
    fn with_remote(dir: &Path, bare: &Path) {
        std::fs::create_dir_all(bare).expect("mkdir");
        sh(bare, &["init", "-q", "--bare", "-b", "main"]);
        sh(dir, &["remote", "add", "origin", &bare.to_string_lossy()]);
        sh(dir, &["push", "-q", "-u", "origin", "main"]);
    }

    async fn open(dir: &Path) -> anyhow::Result<Service> {
        let config = Config {
            model_dir: dir.join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: ForgeChoice::Fake(None),
            ..Config::default()
        };
        Ok(Service::open(&dir.join("otd.db"), config).await?)
    }

    /// Register `path` as a repository with a primary checkout.
    async fn register(
        service: &Service,
        name: &str,
        path: &Path,
    ) -> anyhow::Result<(RepositoryId, CheckoutId)> {
        let repository = service
            .store
            .register_repository(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok((repository.id, checkout.id))
    }

    async fn chat_of(service: &Service, targets: Vec<CheckoutId>) -> anyhow::Result<ChatId> {
        chat_with(service, targets, ChatAccess::Supervised).await
    }

    async fn chat_with(
        service: &Service,
        targets: Vec<CheckoutId>,
        access: ChatAccess,
    ) -> anyhow::Result<ChatId> {
        Ok(service
            .store
            .create_chat(NewChat {
                id: None,
                title: "Ship it".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access,
                targets,
            })
            .await?
            .id)
    }

    /// Two repositories (`app` with a submodule at `libs/sub`, and `lib`) under `root`.
    fn workspace(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let (app, lib, sub) = (root.join("app"), root.join("lib"), root.join("sub-origin"));
        repo(&sub);
        repo(&app);
        sh(
            &app,
            &["submodule", "add", "-q", &sub.to_string_lossy(), "libs/sub"],
        );
        sh(&app, &["config", "-f", ".gitmodules", "--list"]);
        sh(&app, &["add", "-A"]);
        sh(&app, &["commit", "-q", "-m", "add the submodule"]);
        repo(&lib);
        (app, lib, sub)
    }

    /// A generator that answers with each of `answers` in turn and records its prompts.
    #[derive(Debug)]
    struct Scripted {
        answers: std::sync::Mutex<std::collections::VecDeque<String>>,
        prompts: Arc<std::sync::Mutex<Vec<ot_textgen::Prompt>>>,
    }

    impl ot_textgen::Generator for Scripted {
        fn label(&self) -> String {
            "scripted".to_owned()
        }

        fn complete<'a>(&'a self, prompt: &'a ot_textgen::Prompt) -> ot_textgen::GenFuture<'a> {
            self.prompts.lock().expect("lock").push(prompt.clone());
            let answer = self.answers.lock().expect("lock").pop_front();
            Box::pin(async move { answer.ok_or(ot_textgen::GenError::Unusable) })
        }
    }

    fn script(
        service: &Service,
        answers: &[&str],
    ) -> Arc<std::sync::Mutex<Vec<ot_textgen::Prompt>>> {
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        service
            .textgen_settings
            .textgen
            .set_generator(Some(Arc::new(Scripted {
                answers: std::sync::Mutex::new(answers.iter().map(|a| (*a).to_owned()).collect()),
                prompts: prompts.clone(),
            })));
        prompts
    }

    fn free_form_history(dir: &Path) {
        for subject in ["Add login page", "Fix crash on start", "Add search"] {
            write(dir, &format!("{}.txt", subject.len()), subject);
            sh(dir, &["add", "-A"]);
            sh(dir, &["commit", "-q", "-m", subject]);
        }
    }

    #[tokio::test]
    async fn a_chat_commit_in_a_free_form_repo_is_free_form() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        free_form_history(&lib);
        let (_, checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![checkout]).await?;
        let prompts = script(&service, &["Add the b file\n\nIt holds b."]);
        write(&lib, "b.txt", "b\n");

        let result = service.chat_commit(chat, checkout, None, None).await?;
        assert_eq!(result.error, None);
        assert_eq!(
            result.committed.as_ref().map(|c| c.subject.as_str()),
            Some("Add the b file")
        );
        let prompts = prompts.lock().expect("lock");
        assert_eq!(prompts.len(), 1);
        assert!(
            !prompts[0].system.contains("type(scope)"),
            "{}",
            prompts[0].system
        );
        assert!(
            prompts[0].user.contains("- Add login page"),
            "{}",
            prompts[0].user
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn commit_instructions_reach_the_prompt_and_the_hook_still_checks() -> anyhow::Result<()>
    {
        use ot_api::domain::{NewProject, Patch, ProjectPatch};
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        free_form_history(&lib);
        require_capital(&lib);
        let (repository, checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![checkout]).await?;
        service
            .textgen_settings
            .textgen
            .set_commit_instructions(Some("global rule".to_owned()));
        // The global instructions; the first message breaks the hook and is corrected, with the
        // instructions on both prompts.
        let prompts = script(&service, &["add the b file", "Add the b file"]);
        write(&lib, "b.txt", "b\n");
        let result = service.chat_commit(chat, checkout, None, None).await?;
        assert_eq!(result.error, None);
        assert_eq!(
            result.committed.as_ref().map(|c| c.subject.as_str()),
            Some("Add the b file")
        );
        {
            let prompts = prompts.lock().expect("lock");
            assert_eq!(prompts.len(), 2);
            for prompt in prompts.iter() {
                assert!(prompt.system.ends_with("global rule"), "{}", prompt.system);
            }
            assert!(prompts[1].user.contains("subject must be capitalised"));
        }
        // The project's own instructions win.
        let project = service
            .store
            .create_project(NewProject {
                id: None,
                name: "Rules".to_owned(),
                description: None,
                abbreviation: None,
                color: None,
            })
            .await?;
        service
            .store
            .link_repository(project.project.id, repository)
            .await?;
        service
            .store
            .update_project(
                project.project.id,
                ProjectPatch {
                    commit_instructions: Patch::Set("project rule".to_owned()),
                    ..ProjectPatch::default()
                },
            )
            .await?;
        let prompts = script(&service, &["Add the c file"]);
        write(&lib, "c.txt", "c\n");
        let result = service.chat_commit(chat, checkout, None, None).await?;
        assert_eq!(result.error, None);
        let prompts = prompts.lock().expect("lock");
        assert!(
            prompts[0].system.ends_with("project rule"),
            "{}",
            prompts[0].system
        );
        assert!(!prompts[0].system.contains("global rule"));
        Ok(())
    }

    #[cfg(unix)]
    fn require_capital(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let hook = dir.join(".git/hooks/commit-msg");
        std::fs::write(
            &hook,
            "#!/bin/sh\nhead -n1 \"$1\" | grep -q '^[A-Z]' || { echo 'subject must be capitalised' >&2; exit 1; }\n",
        )
        .expect("hook");
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_chat_commit_message_is_retried_once_with_the_hook_output()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        free_form_history(&lib);
        require_capital(&lib);
        let (_, checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![checkout]).await?;
        let prompts = script(&service, &["add the b file", "Add the b file"]);
        write(&lib, "b.txt", "b\n");

        let result = service.chat_commit(chat, checkout, None, None).await?;
        assert_eq!(result.error, None);
        assert_eq!(
            result.committed.as_ref().map(|c| c.subject.as_str()),
            Some("Add the b file")
        );
        {
            let prompts = prompts.lock().expect("lock");
            assert_eq!(prompts.len(), 2);
            assert!(
                prompts[1].user.contains("subject must be capitalised"),
                "{}",
                prompts[1].user
            );

            // Refused twice: the hook's output is the commit step's error, and nothing is committed.
        }
        let again = script(&service, &["still lower", "also lower"]);
        write(&lib, "c.txt", "c\n");
        let result = service.chat_commit(chat, checkout, None, None).await?;
        assert!(result.committed.is_none());
        let error = result.error.expect("an error");
        assert_eq!(error.step, GitActionStep::Commit);
        assert!(
            error.message.contains("subject must be capitalised"),
            "{}",
            error.message
        );
        assert_eq!(again.lock().expect("lock").len(), 2);
        Ok(())
    }

    fn head(dir: &Path) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("git");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// A started turn of `chat` with a snapshot of `dir` whose start commit is `start`.
    async fn snapshotted_turn(
        service: &Service,
        chat: ChatId,
        checkout: CheckoutId,
        repository: RepositoryId,
        dir: &Path,
        start: &str,
        end: Option<&str>,
    ) -> anyhow::Result<ot_api::domain::ChatTurnId> {
        let turn = service
            .store
            .send_chat_turn(ot_api::domain::NewChatTurn {
                chat_id: chat,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: true,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        service.store.start_chat_turn(turn.id).await?;
        service
            .store
            .record_turn_snapshots(&[ot_store::TurnSnapshot {
                turn_id: turn.id,
                chat_id: chat,
                checkout_id: Some(checkout),
                repository_id: repository,
                path: dir.to_string_lossy().into_owned(),
                ref_name: format!("refs/openthrottle/snapshots/{chat}/{}", turn.id),
                commit_sha: start.to_owned(),
                head_sha: Some(start.to_owned()),
                branch: Some("main".to_owned()),
                created_at: ot_api::domain::UnixMillis(1),
                end_ref_name: end.map(|_| "refs/openthrottle/x-end".to_owned()),
                end_commit_sha: end.map(str::to_owned),
            }])
            .await?;
        Ok(turn.id)
    }

    #[tokio::test]
    async fn a_turn_base_shows_what_the_turn_committed_and_leaves_to_review_alone()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        let (repository, checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![checkout]).await?;
        let before = head(&lib);
        write(&lib, "turn.txt", "edited by the turn\n");
        sh(&lib, &["add", "-A"]);
        sh(&lib, &["commit", "-q", "-m", "the turn's commit"]);
        let after = head(&lib);
        let edited = snapshotted_turn(
            &service,
            chat,
            checkout,
            repository,
            &lib,
            &before,
            Some(&after),
        )
        .await?;
        let idle = snapshotted_turn(
            &service,
            chat,
            checkout,
            repository,
            &lib,
            &after,
            Some(&after),
        )
        .await?;
        let review_before = service.chat_changes(chat, None).await?;

        let changes = service
            .chat_changes(chat, Some(ChangesBase::Turn { turn_id: edited }))
            .await?;
        let files: Vec<_> = changes.groups[0]
            .diff
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(files, ["turn.txt"]);
        assert_eq!(changes.snapshot_turns.len(), 2);
        let nothing = service
            .chat_changes(chat, Some(ChangesBase::Turn { turn_id: idle }))
            .await?;
        assert!(nothing.groups[0].diff.files.is_empty());
        assert_eq!(nothing.groups[0].diff.note, None);

        // A turn view does not touch what To review records.
        let review_after = service.chat_changes(chat, None).await?;
        assert_eq!(review_before, review_after);
        Ok(())
    }

    #[tokio::test]
    async fn a_turn_whose_snapshot_was_pruned_says_so_instead_of_failing() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        let (repository, checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![checkout]).await?;
        let start = head(&lib);
        let turn =
            snapshotted_turn(&service, chat, checkout, repository, &lib, &start, None).await?;
        // Pruned: its rows are gone.
        service.store.prune_turn_snapshots(chat, 0).await?;

        let changes = service
            .chat_changes(chat, Some(ChangesBase::Turn { turn_id: turn }))
            .await?;
        let group = &changes.groups[0];
        assert_eq!(group.error, None);
        assert!(group.diff.files.is_empty());
        assert_eq!(
            group.diff.note.as_deref(),
            Some("This turn's snapshot is no longer kept")
        );
        assert!(changes.snapshot_turns.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn commits_are_listed_and_a_sha_outside_the_history_is_refused() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        let repository = service
            .store
            .register_repository(NewRepository {
                name: "lib".to_owned(),
                default_branch: Some("main".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        let checkout = service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: lib.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?
            .id;
        let chat = chat_of(&service, vec![checkout]).await?;
        let main = head(&lib);
        sh(&lib, &["checkout", "-q", "-b", "ot/feature"]);
        write(&lib, "n.txt", "n\n");
        sh(&lib, &["add", "-A"]);
        sh(&lib, &["commit", "-q", "-m", "feat: n"]);
        let mine = head(&lib);
        sh(&lib, &["checkout", "-q", "-b", "elsewhere", &main]);
        write(&lib, "o.txt", "o\n");
        sh(&lib, &["add", "-A"]);
        sh(&lib, &["commit", "-q", "-m", "feat: o"]);
        let other = head(&lib);
        sh(&lib, &["checkout", "-q", "ot/feature"]);

        let listed = service.chat_commits(chat, checkout, None).await?;
        assert_eq!(listed.scope, CommitsScope::Branch);
        assert_eq!(listed.commits.len(), 1);
        assert_eq!(listed.commits[0].sha, mine);
        let diff = service
            .chat_commit_changes(chat, checkout, &mine, false)
            .await?;
        assert_eq!(diff.files[0].path, "n.txt");
        assert!(
            service
                .chat_commit_changes(chat, checkout, &other, false)
                .await
                .is_err()
        );
        assert!(
            service
                .chat_commit_changes(chat, checkout, "HEAD~1", false)
                .await
                .is_err()
        );
        Ok(())
    }

    async fn files_chat()
    -> anyhow::Result<(tempfile::TempDir, Service, PathBuf, ChatId, CheckoutId)> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        let (_, checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![checkout]).await?;
        Ok((dir, service, lib, chat, checkout))
    }

    fn code(err: &jsonrpsee::types::ErrorObjectOwned) -> i32 {
        err.code()
    }

    #[tokio::test]
    async fn file_paths_that_leave_the_checkout_are_refused() -> anyhow::Result<()> {
        let (dir, service, lib, chat, checkout) = files_chat().await?;
        std::fs::write(dir.path().join("secret.txt"), "outside")?;
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), lib.join("link.txt"))?;
        std::os::unix::fs::symlink(dir.path(), lib.join("out"))?;
        for path in [
            "../secret.txt",
            "a/../../secret.txt",
            "/etc/passwd",
            "link.txt",
            "out/secret.txt",
            ".git/config",
        ] {
            let read = service
                .chat_files_read_now(chat, checkout, path.to_owned())
                .await;
            assert!(read.is_err(), "{path} was read");
            let bytes = service
                .chat_files_bytes_now(chat, checkout, path.to_owned(), 0)
                .await;
            assert!(bytes.is_err(), "{path} gave bytes");
            let write = service
                .chat_files_write_now(
                    chat,
                    checkout,
                    path.to_owned(),
                    "x".to_owned(),
                    String::new(),
                    true,
                )
                .await;
            assert!(write.is_err(), "{path} was written");
        }
        assert!(
            service
                .chat_files_list_now(chat, checkout, Some("..".to_owned()), false)
                .await
                .is_err()
        );
        assert!(
            service
                .chat_files_list_now(chat, checkout, Some("out".to_owned()), false)
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("secret.txt"))?,
            "outside"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_save_needs_an_idle_chat_and_a_current_fingerprint() -> anyhow::Result<()> {
        let (_dir, service, lib, chat, checkout) = files_chat().await?;
        let ChatFileContent::Text {
            text, fingerprint, ..
        } = service
            .chat_files_read_now(chat, checkout, "a.txt".to_owned())
            .await?
        else {
            anyhow::bail!("a.txt is text");
        };
        assert_eq!(text, "a\n");

        // A running turn refuses it.
        let turn = service
            .store
            .send_chat_turn(NewChatTurn {
                chat_id: chat,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout],
                enqueue: true,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        service.store.start_chat_turn(turn.id).await?;
        let err = service
            .chat_files_write_now(
                chat,
                checkout,
                "a.txt".to_owned(),
                "b\n".to_owned(),
                fingerprint.clone(),
                false,
            )
            .await
            .expect_err("turn running");
        assert_eq!(code(&err), ot_api::codes::TURN_RUNNING);
        assert_eq!(std::fs::read_to_string(lib.join("a.txt"))?, "a\n");
        service
            .store
            .finish_chat_turn(turn.id, ot_api::domain::TurnStatus::Completed, None, None)
            .await?;

        // A file that changed since it was read is refused, unless overwritten.
        write(&lib, "a.txt", "changed elsewhere\n");
        let err = service
            .chat_files_write_now(
                chat,
                checkout,
                "a.txt".to_owned(),
                "mine\n".to_owned(),
                fingerprint.clone(),
                false,
            )
            .await
            .expect_err("changed");
        assert_eq!(code(&err), ot_api::codes::CHANGED_ON_DISK);
        let landed = service
            .chat_files_write_now(
                chat,
                checkout,
                "a.txt".to_owned(),
                "mine\n".to_owned(),
                fingerprint,
                true,
            )
            .await?;
        assert_eq!(std::fs::read_to_string(lib.join("a.txt"))?, "mine\n");

        // A good write returns the new fingerprint, which the next save may use.
        let ChatFileContent::Text {
            fingerprint: read, ..
        } = service
            .chat_files_read_now(chat, checkout, "a.txt".to_owned())
            .await?
        else {
            anyhow::bail!("text");
        };
        assert_eq!(landed.fingerprint, read);
        let again = service
            .chat_files_write_now(
                chat,
                checkout,
                "a.txt".to_owned(),
                "third\n".to_owned(),
                read,
                false,
            )
            .await?;
        assert_ne!(again.fingerprint, landed.fingerprint);
        Ok(())
    }

    #[tokio::test]
    async fn files_read_as_text_image_binary_or_too_large() -> anyhow::Result<()> {
        let (_dir, service, lib, chat, checkout) = files_chat().await?;
        std::fs::write(lib.join("big.txt"), "x\n".repeat(1024 * 1024))?;
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend([0; 32]);
        std::fs::write(lib.join("pic.png"), &png)?;
        std::fs::write(lib.join("blob.bin"), [0u8, 1, 2, 3, 255])?;
        let read =
            |path: &'static str| service.chat_files_read_now(chat, checkout, path.to_owned());
        assert_eq!(
            read("big.txt").await?,
            ChatFileContent::TooLarge {
                size: 2 * 1024 * 1024,
                mime: ot_api::domain::AttachmentMime::Text
            }
        );
        assert_eq!(
            read("pic.png").await?,
            ChatFileContent::Image {
                size: png.len() as u64,
                mime: ot_api::domain::AttachmentMime::Png
            }
        );
        assert_eq!(
            read("blob.bin").await?,
            ChatFileContent::Binary {
                size: 5,
                mime: ot_api::domain::AttachmentMime::File
            }
        );
        // Any size comes back in pieces.
        let first = service
            .chat_files_bytes_now(chat, checkout, "big.txt".to_owned(), 0)
            .await?;
        assert_eq!(first.size, 2 * 1024 * 1024);
        assert_eq!(first.data.0.len(), ot_api::domain::ATTACHMENT_CHUNK_BYTES);
        let rest = service
            .chat_files_bytes_now(
                chat,
                checkout,
                "big.txt".to_owned(),
                ot_api::domain::ATTACHMENT_CHUNK_BYTES as u64,
            )
            .await?;
        assert_eq!(rest.data.0.len(), first.data.0.len());
        Ok(())
    }

    #[tokio::test]
    async fn the_file_list_hides_ignored_entries_unless_asked_and_shows_untracked()
    -> anyhow::Result<()> {
        let (_dir, service, lib, chat, checkout) = files_chat().await?;
        write(&lib, ".gitignore", "*.log\nbuild/\n");
        sh(&lib, &["add", ".gitignore"]);
        sh(&lib, &["commit", "-q", "-m", "ignore"]);
        write(&lib, "debug.log", "noise\n");
        write(&lib, "build/out.o", "obj\n");
        write(&lib, "src/new.rs", "fn main() {}\n");
        let names = |list: &ChatFileList| {
            list.entries
                .iter()
                .map(|entry| (entry.name.clone(), entry.ignored))
                .collect::<Vec<_>>()
        };

        let shown = service
            .chat_files_list_now(chat, checkout, None, false)
            .await?;
        assert_eq!(
            names(&shown),
            [
                ("src".to_owned(), false),
                (".gitignore".to_owned(), false),
                ("a.txt".to_owned(), false)
            ]
        );
        let all = service
            .chat_files_list_now(chat, checkout, None, true)
            .await?;
        assert_eq!(
            names(&all),
            [
                ("build".to_owned(), true),
                ("src".to_owned(), false),
                (".gitignore".to_owned(), false),
                ("a.txt".to_owned(), false),
                ("debug.log".to_owned(), true)
            ]
        );
        // An untracked file in a folder, and what is inside an ignored folder.
        let src = service
            .chat_files_list_now(chat, checkout, Some("src".to_owned()), false)
            .await?;
        assert_eq!(src.entries[0].path, "src/new.rs");
        let build = service
            .chat_files_list_now(chat, checkout, Some("build".to_owned()), true)
            .await?;
        assert!(build.entries[0].ignored);
        Ok(())
    }

    #[tokio::test]
    async fn changes_are_one_group_per_target_and_one_per_submodule() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (app, lib, _) = workspace(dir.path());
        let (app_repo, app_checkout) = register(&service, "app", &app).await?;
        let (_, lib_checkout) = register(&service, "lib", &lib).await?;
        let (sub_repo, sub_checkout) = register(&service, "sub", &app.join("libs/sub")).await?;
        write(&app, "a.txt", "changed\n");
        write(&app, "libs/sub/new.txt", "inside the submodule\n");
        let chat = chat_of(&service, vec![app_checkout, lib_checkout]).await?;

        let changes = service.chat_changes(chat, None).await?;
        let shown: Vec<_> = changes
            .groups
            .iter()
            .map(|group| (group.name.as_str(), group.is_submodule))
            .collect();
        assert_eq!(shown, [("app", false), ("sub", true), ("lib", false)]);

        let (parent, sub, clean) = (&changes.groups[0], &changes.groups[1], &changes.groups[2]);
        assert_eq!(parent.repository_id, app_repo);
        assert_eq!(parent.checkout_id, Some(app_checkout));
        assert_eq!(parent.branch.as_deref(), Some("main"));
        assert_eq!(parent.error, None);
        // The parent's diff has its own file; the submodule shows only as a pointer at most.
        let own = parent.diff.files.iter().find(|file| file.path == "a.txt");
        assert_eq!(own.map(|file| file.kind), Some(FileChangeKind::Modified));
        assert!(
            parent
                .diff
                .files
                .iter()
                .all(|file| file.path != "libs/sub/new.txt")
        );
        assert_eq!(sub.repository_id, sub_repo);
        assert_eq!(sub.checkout_id, Some(sub_checkout));
        assert_eq!(sub.parent_checkout_id, Some(app_checkout));
        assert!(sub.diff.files.iter().any(|file| file.path == "new.txt"));
        assert!(clean.diff.files.is_empty() && clean.error.is_none());

        // The head base answers too.
        let head = service.chat_changes(chat, Some(ChangesBase::Head)).await?;
        assert_eq!(head.groups[0].diff.base_ref, "HEAD");
        Ok(())
    }

    #[tokio::test]
    async fn a_submodule_without_a_checkout_is_shown_but_has_no_actions() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (app, _, _) = workspace(dir.path());
        let (app_repo, app_checkout) = register(&service, "app", &app).await?;
        write(&app, "libs/sub/new.txt", "x\n");
        let chat = chat_of(&service, vec![app_checkout]).await?;

        let changes = service.chat_changes(chat, None).await?;
        assert_eq!(changes.groups.len(), 2);
        let sub = &changes.groups[1];
        assert!(sub.is_submodule && sub.checkout_id.is_none());
        assert_eq!(sub.repository_id, app_repo);
        assert_eq!(sub.parent_checkout_id, Some(app_checkout));
        assert_eq!(sub.name, "sub");
        Ok(())
    }

    #[tokio::test]
    async fn a_group_git_cannot_read_carries_an_error_and_the_rest_still_answer()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        let gone = dir.path().join("gone");
        let (_, gone_checkout) = register(&service, "gone", &gone).await?;
        let (_, lib_checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![gone_checkout, lib_checkout]).await?;

        let changes = service.chat_changes(chat, None).await?;
        assert_eq!(changes.groups.len(), 2);
        assert!(changes.groups[0].error.is_some());
        assert!(changes.groups[0].diff.files.is_empty());
        assert_eq!(changes.groups[1].error, None);
        Ok(())
    }

    #[tokio::test]
    async fn commit_then_push_and_a_foreign_checkout_is_invalid() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        let bare = dir.path().join("lib.git");
        with_remote(&lib, &bare);
        let (lib_repo, lib_checkout) = register(&service, "lib", &lib).await?;
        let (_, other_checkout) = register(&service, "other", &dir.path().join("other")).await?;
        let chat = chat_of(&service, vec![lib_checkout]).await?;
        write(&lib, "b.txt", "b\n");

        let committed = service
            .chat_commit(chat, lib_checkout, Some("feat: add b".to_owned()), None)
            .await?;
        assert_eq!(committed.repository_id, lib_repo);
        assert_eq!(committed.error, None);
        assert_eq!(
            committed.committed.as_ref().map(|c| c.subject.as_str()),
            Some("feat: add b")
        );
        let ahead = service.chat_changes(chat, None).await?.groups[0].ahead;
        assert_eq!(ahead, 1);

        let again = service.chat_commit(chat, lib_checkout, None, None).await?;
        assert_eq!(
            again.error.map(|e| (e.step, e.message)),
            Some((
                GitActionStep::Commit,
                "there is nothing to commit".to_owned()
            ))
        );

        let pushed = service.chat_push(chat, lib_checkout, None).await?;
        assert!(pushed.pushed && pushed.error.is_none(), "{pushed:?}");
        assert_eq!(service.chat_changes(chat, None).await?.groups[0].ahead, 0);

        // Not one of the chat's targets.
        let refused = service.chat_push(chat, other_checkout, None).await;
        assert!(refused.is_err());
        let refused = service
            .chat_commit(chat, CheckoutId::new_v7(), None, None)
            .await;
        assert!(refused.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_message_falls_back_to_the_chats_title() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        write(&lib, "history.txt", "h\n");
        sh(&lib, &["add", "-A"]);
        sh(
            &lib,
            &["commit", "-q", "-m", "feat: a conventional history"],
        );
        let (_, lib_checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![lib_checkout]).await?;
        write(&lib, "b.txt", "b\n");
        let result = service.chat_commit(chat, lib_checkout, None, None).await?;
        assert_eq!(
            result.committed.map(|c| c.subject),
            Some("chore: changes from chat \"Ship it\"".to_owned())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_pull_request_is_opened_once_per_repository_and_stored() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        with_remote(&lib, &dir.path().join("lib.git"));
        let (lib_repo, lib_checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![lib_checkout]).await?;
        write(&lib, "b.txt", "b\n");
        service
            .chat_commit(chat, lib_checkout, Some("feat: b".to_owned()), None)
            .await?;

        let opened = service
            .chat_open_pull_request(
                chat,
                lib_checkout,
                Some("feat: b".to_owned()),
                None,
                None,
                None,
            )
            .await?;
        assert_eq!(opened.error, None, "{opened:?}");
        assert!(
            opened.pushed,
            "the branch was ahead, so it was pushed first"
        );
        let pull_request = opened.pull_request.clone().expect("a pull request");
        assert_eq!(pull_request.repository_id, lib_repo);
        assert_eq!(pull_request.number, Some(1));
        let stored = service.store.get_chat(chat).await?.expect("chat");
        assert_eq!(stored.pull_requests, vec![pull_request.clone()]);

        // Again: the same one comes back and nothing new is opened.
        let again = service
            .chat_open_pull_request(chat, lib_checkout, None, None, None, None)
            .await?;
        assert_eq!(again.pull_request, Some(pull_request));
        let fake = service.forges.fake_forge().expect("fake forge");
        assert_eq!(fake.opened().len(), 1);
        assert!(fake.opened()[0].request.draft);
        Ok(())
    }

    /// Three repositories with remotes; the third's remote has moved on, so its push is rejected.
    async fn ship_setup(
        dir: &Path,
        service: &Service,
    ) -> anyhow::Result<(ChatId, Vec<CheckoutId>)> {
        let mut checkouts = Vec::new();
        for name in ["one", "two", "three"] {
            let path = dir.join(name);
            repo(&path);
            let bare = dir.join(format!("{name}.git"));
            with_remote(&path, &bare);
            write(&path, "work.txt", &format!("{name}\n"));
            checkouts.push(register(service, name, &path).await?.1);
        }
        // `three`'s remote gets a commit it does not have locally.
        let other = dir.join("three-other");
        sh(
            dir,
            &[
                "clone",
                "-q",
                &dir.join("three.git").to_string_lossy(),
                &other.to_string_lossy(),
            ],
        );
        sh(&other, &["config", "user.name", "t"]);
        sh(&other, &["config", "user.email", "t@example.com"]);
        write(&other, "remote.txt", "r\n");
        sh(&other, &["add", "-A"]);
        sh(&other, &["commit", "-q", "-m", "remote work"]);
        sh(&other, &["push", "-q"]);
        let chat = chat_of(service, checkouts.clone()).await?;
        Ok((chat, checkouts))
    }

    #[tokio::test]
    async fn ship_all_goes_on_past_a_rejected_push_and_links_the_pull_requests()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (chat, checkouts) = ship_setup(dir.path(), &service).await?;

        let mut messages = ShipMessages::new();
        messages.insert(checkouts[0], "feat: one".to_owned());
        let results = service
            .chat_ship_all(chat, Some(messages), None, None)
            .await?;
        assert_eq!(results.len(), 3);

        let by_checkout = |id: CheckoutId| {
            results
                .iter()
                .find(|r| r.checkout_id == id)
                .expect("result")
        };
        let one = by_checkout(checkouts[0]);
        assert_eq!(one.error, None, "{one:?}");
        assert_eq!(
            one.committed.as_ref().map(|c| c.subject.as_str()),
            Some("feat: one")
        );
        assert!(one.pushed && one.pull_request.is_some());
        let two = by_checkout(checkouts[1]);
        assert!(two.error.is_none() && two.pull_request.is_some(), "{two:?}");
        let three = by_checkout(checkouts[2]);
        assert!(
            three.committed.is_some(),
            "committed before its push failed"
        );
        assert_eq!(
            three.error.as_ref().map(|e| e.step),
            Some(GitActionStep::Push)
        );
        assert!(three.pull_request.is_none() && !three.pushed);

        // Two pull requests exist, so each got one edit linking the other.
        let fake = service.forges.fake_forge().expect("fake forge");
        let edits = fake.edits();
        assert_eq!(edits.len(), 2, "{edits:?}");
        let urls: Vec<String> = results
            .iter()
            .filter_map(|r| r.pull_request.as_ref().map(|pr| pr.url.clone()))
            .collect();
        for (number, body) in &edits {
            assert!(body.contains("## Related pull requests"), "{body}");
            let other = urls
                .iter()
                .find(|url| !url.ends_with(&format!("/{number}")))
                .expect("the other");
            assert!(body.contains(other.as_str()), "{body}");
        }
        assert!(one.warnings.is_empty() && two.warnings.is_empty());

        // Everything shipped but `three`; running it again has only `three` left to do.
        let again = service.chat_ship_all(chat, None, None, None).await?;
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].checkout_id, checkouts[2]);
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_link_edit_is_a_warning_not_a_failure() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (chat, _) = ship_setup(dir.path(), &service).await?;
        let fake = service.forges.fake_forge().expect("fake forge");
        fake.refuse_edits(true);

        let results = service.chat_ship_all(chat, None, None, None).await?;
        let shipped: Vec<_> = results
            .iter()
            .filter(|r| r.pull_request.is_some())
            .collect();
        assert_eq!(shipped.len(), 2);
        for result in shipped {
            assert_eq!(result.error, None);
            assert_eq!(result.warnings.len(), 1, "{result:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_single_pull_request_gets_no_link_edit() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, checkouts) = ship_setup(dir.path(), &service).await?;
        let chat = chat_of(&service, vec![checkouts[0]]).await?;

        let results = service.chat_ship_all(chat, None, None, None).await?;
        assert_eq!(results.len(), 1);
        assert!(results[0].pull_request.is_some() && results[0].error.is_none());
        let fake = service.forges.fake_forge().expect("fake forge");
        assert!(fake.edits().is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_push_that_runs_hooks_asks_first_below_full_access() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (chat, checkouts) = ship_setup(dir.path(), &service).await?;
        for name in ["one", "two"] {
            let hook = dir.path().join(name).join(".git/hooks/pre-push");
            std::fs::write(&hook, "#!/bin/sh\ntouch ran-pre-push\n")?;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))?;
        }
        let ran = |name: &str| dir.path().join(name).join("ran-pre-push").exists();
        let asked = |result: &RepoActionResult| {
            result
                .needs_confirmation
                .as_ref()
                .map(|ask| (ask.repository_name.clone(), ask.hooks.clone()))
        };
        let hooks = vec!["pre-push".to_owned()];

        // Ship all asks once, for every repository with hooks, and does nothing.
        let held = service.chat_ship_all(chat, None, None, None).await?;
        assert_eq!(
            held.iter().filter_map(asked).collect::<Vec<_>>(),
            [
                ("one".to_owned(), hooks.clone()),
                ("two".to_owned(), hooks.clone())
            ]
        );
        assert!(held.iter().all(|r| r.committed.is_none() && !r.pushed));
        let pushed = service.chat_push(chat, checkouts[0], None).await?;
        assert_eq!(asked(&pushed), Some(("one".to_owned(), hooks.clone())));
        // Opening a pull request asks only when it has to push: once the branch is ahead.
        let one = dir.path().join("one");
        sh(&one, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
        let opened = service
            .chat_open_pull_request(chat, checkouts[0], None, None, None, None)
            .await?;
        assert_eq!(asked(&opened), Some(("one".to_owned(), hooks.clone())));
        assert!(opened.pull_request.is_none() && !ran("one"));

        // A repository without hooks, and a full-access thread, push without asking.
        let none = service.chat_push(chat, checkouts[2], None).await?;
        assert_eq!(none.needs_confirmation, None);
        let full = chat_with(&service, checkouts.clone(), ChatAccess::FullAccess).await?;
        let pushed = service.chat_push(full, checkouts[1], None).await?;
        assert_eq!(pushed.needs_confirmation, None);
        assert!(ran("two"));

        let confirmed = service.chat_push(chat, checkouts[0], Some(true)).await?;
        assert_eq!(confirmed.needs_confirmation, None);
        assert!(ran("one"));
        let shipped = service.chat_ship_all(chat, None, None, Some(true)).await?;
        assert!(shipped.iter().all(|r| r.needs_confirmation.is_none()));
        assert!(shipped.iter().any(|r| r.pull_request.is_some()));
        Ok(())
    }

    #[tokio::test]
    async fn chat_changes_answers_over_json_rpc() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let service = open(dir.path()).await?;
        let (_, lib, _) = workspace(dir.path());
        let (_, lib_checkout) = register(&service, "lib", &lib).await?;
        let chat = chat_of(&service, vec![lib_checkout]).await?;
        write(&lib, "b.txt", "b\n");

        let module = ot_api::OtApiServer::into_rpc(service);
        let mut params = ObjectParams::new();
        params.insert("chatId", json!(chat))?;
        params.insert("base", json!("head"))?;
        let answer: Value = module.call("chat.changes", params).await?;
        let group = &answer["groups"][0];
        assert_eq!(group["name"], "lib");
        assert_eq!(group["isSubmodule"], false);
        assert_eq!(group["diff"]["baseRef"], "HEAD");
        assert_eq!(group["diff"]["files"][0]["path"], "b.txt");
        Ok(())
    }
}
