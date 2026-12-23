//! The demo daemon's side of multi-repository projects (OT plan a2a61f62): a project's folders and
//! their discovery, a chat's per-repository changes with commit, push and pull request, repositories
//! queued for a running thread, a repository's own worktree commands and their approval, and
//! rewinding a chat. The data is canned and small, enough for the UIs' demo mode and for tests.

use std::collections::HashMap;

use ot_client::domain::{
    Chat, ChatId, ChatPullRequest, ChatTurn, ChatTurnId, Checkout, CheckoutId, CheckoutKind,
    DiscoveryReport, ProjectFolder, ProjectFolderId, ProjectFolderKind, ProjectId, RefusedFolder,
    RefusedFolderReason, RepositoryId, UnixMillis, WorkspaceImport, WorktreeCommand,
    WorktreeCommandKind, WorktreeCommands,
};
use ot_client::{
    ChangesBase, ChatChanges, CommittedChange, Conflict, DiffHunk, DiffLine, DiffLineKind,
    FileChangeKind, FileDiff, GitActionError, GitActionStep, ProjectSummary, RepoActionResult,
    RepoChanges, RepoDiff, RewindConfirm, RewindPreview, RewindRepo, RewindResult, RewoundRepo,
    ShipMessages,
};

use super::{MemoryDaemon, State, conflict, not_found, summarize};
use crate::client::{ClientFailure, FailureKind, Fallible};

/// A fake commit's id.
const DEMO_SHA: &str = "a1b2c3d";

/// What the demo daemon holds of multi-repository projects.
#[derive(Debug, Default)]
pub(super) struct MultiRepoState {
    folders: Vec<ProjectFolder>,
    /// How many times a rescan ran.
    rescans: u32,
    commands: Vec<CommandRow>,
    git: HashMap<CheckoutId, GitState>,
    /// A step to fail for a checkout, for a test of a partial failure.
    failures: HashMap<CheckoutId, GitActionStep>,
    next_pull_request: i64,
    rewinds: u32,
    /// A folder cap smaller than the real one, so a test reaches it quickly.
    folder_cap: Option<usize>,
}

/// What the demo knows of one checkout's git state.
#[derive(Clone, Copy, Debug, Default)]
struct GitState {
    committed: bool,
    pushed: bool,
}

/// A repository's `.openthrottle/worktree.json`, as the demo reads it.
#[derive(Clone, Debug)]
struct CommandRow {
    repository_id: RepositoryId,
    create: Option<String>,
    remove: Option<String>,
    setup: Option<ListRow>,
    teardown: Option<ListRow>,
    /// The approved hash of each kind.
    approved: HashMap<WorktreeCommandKind, String>,
    warnings: Vec<String>,
}

/// One command list of the file.
#[derive(Clone, Debug)]
struct ListRow {
    /// One per line.
    commands: String,
    timeout_minutes: u32,
}

impl ListRow {
    /// `None` when there is nothing to run.
    fn new(commands: &[&str], timeout_minutes: u32) -> Option<Self> {
        (!commands.is_empty()).then(|| Self {
            commands: commands.join("\n"),
            timeout_minutes,
        })
    }
}

/// A stable stand-in for the command's SHA-256.
pub(super) fn hash_of(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}{hash:016x}{hash:016x}{hash:016x}")
}

fn invalid(message: &str) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message)
}

/// Seed what the demo shows without anyone asking: the first project's folders and the apex
/// repository's worktree commands.
pub(super) fn seed(state: &mut State) {
    let Some(project) = state.projects.first() else {
        return;
    };
    let project_id = project.id;
    let now = UnixMillis::now();
    let id_of = |n: u128| ProjectFolderId::from(super::id(7_000 + n));
    let folder = |n: u128, path: &str, kind: ProjectFolderKind| ProjectFolder {
        id: id_of(n),
        project_id,
        path: path.to_owned(),
        kind,
        created_at: now,
        missing: false,
    };
    state.multi.folders = vec![
        folder(1, "/Users/demo/Development", ProjectFolderKind::Root),
        folder(
            2,
            "/Users/demo/Code/design-system",
            ProjectFolderKind::External,
        ),
    ];
    // A project with no repository whose folder is gone: the page's setup state and notice.
    let lost = ProjectId::from(super::id(5_207));
    if state.projects.iter().any(|p| p.id == lost) {
        state.multi.folders.push(ProjectFolder {
            id: id_of(3),
            project_id: lost,
            path: "/Users/demo/.openthrottle/worktrees/loop-plan-slash-commands".to_owned(),
            kind: ProjectFolderKind::Root,
            created_at: now,
            missing: true,
        });
    }
    if let Some(apex) = state.repositories.first() {
        state.multi.commands.push(CommandRow {
            repository_id: apex.id,
            create: Some("scripts/new-worktree.sh \"$OT_PATH\" \"$OT_BRANCH\"".to_owned()),
            remove: Some("scripts/remove-worktree.sh \"$OT_PATH\"".to_owned()),
            setup: ListRow::new(
                &[
                    "bash skills/ot-skill-sync/scripts/sync.sh",
                    "bash scripts/seed-target.sh",
                ],
                5,
            ),
            teardown: ListRow::new(&["docker compose down", "bash scripts/stop-servers.sh"], 5),
            approved: HashMap::new(),
            warnings: Vec::new(),
        });
    }
}

impl MemoryDaemon {
    // ----- project folders -----

    /// Use a smaller folder cap than the real one (128), so a test reaches it at once.
    pub fn set_folder_cap(&self, cap: usize) {
        self.state().multi.folder_cap = Some(cap);
    }

    /// How many times a rescan ran.
    #[must_use]
    pub fn rescans(&self) -> u32 {
        self.state().multi.rescans
    }

    /// Make the next `step` of any action on `checkout_id` fail, or none with `None`.
    pub fn fail_git_action(&self, checkout_id: CheckoutId, step: Option<GitActionStep>) {
        let mut state = self.state();
        match step {
            Some(step) => {
                state.multi.failures.insert(checkout_id, step);
            }
            None => {
                state.multi.failures.remove(&checkout_id);
            }
        }
    }

    /// Register a repository called `name` with a primary checkout, for a test that needs one
    /// more to add to a thread. Returns its id.
    pub fn add_repository_with_checkout(&self, name: &str) -> RepositoryId {
        let mut guard = self.state();
        let state = &mut *guard;
        let now = UnixMillis::now();
        let repository_id = RepositoryId::new_v7();
        state.repositories.push(ot_client::domain::Repository {
            id: repository_id,
            name: name.to_owned(),
            remote_url: Some(format!("https://github.com/OpenThrottle/{name}")),
            default_branch: Some("main".to_owned()),
            created_at: now,
            updated_at: now,
            archived_at: None,
        });
        let checkout = Checkout {
            id: CheckoutId::new_v7(),
            repository_id,
            kind: CheckoutKind::Primary,
            path: format!("/Users/demo/Development/{name}"),
            branch: Some("main".to_owned()),
            display_name: name.to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: now,
            updated_at: now,
        };
        state.chat.checkouts_mut().push(checkout.clone());
        state.checkouts.push(checkout);
        repository_id
    }

    /// Mark the primary checkouts of the repository called `name` gone (or back).
    pub fn set_repository_missing(&self, name: &str, missing: bool) {
        let mut guard = self.state();
        let state = &mut *guard;
        let at = missing.then(UnixMillis::now);
        let Some(repository_id) = state
            .repositories
            .iter()
            .find(|r| r.name == name)
            .map(|r| r.id)
        else {
            return;
        };
        for checkout in state
            .chat
            .checkouts_mut()
            .iter_mut()
            .chain(state.checkouts.iter_mut())
            .filter(|c| c.repository_id == repository_id && c.kind == CheckoutKind::Primary)
        {
            checkout.missing_since = at;
        }
    }

    /// Forget a checkout altogether, as the daemon does once its folder is deleted (for tests).
    pub fn remove_checkout(&self, checkout_id: CheckoutId) {
        let mut guard = self.state();
        let state = &mut *guard;
        state.chat.checkouts_mut().retain(|c| c.id != checkout_id);
        state.checkouts.retain(|c| c.id != checkout_id);
    }

    /// Mark a chat checkout's folder gone (or back), as a rescan would.
    pub fn set_checkout_missing(&self, checkout_id: CheckoutId, missing: bool) {
        let mut guard = self.state();
        let state = &mut *guard;
        let at = missing.then(UnixMillis::now);
        for checkout in state
            .chat
            .checkouts_mut()
            .iter_mut()
            .chain(state.checkouts.iter_mut())
            .filter(|c| c.id == checkout_id)
        {
            checkout.missing_since = at;
        }
    }

    pub(super) fn folders_now(&self, project_id: ProjectId) -> Fallible<Vec<ProjectFolder>> {
        let state = self.state();
        if !state.projects.iter().any(|p| p.id == project_id) {
            return Err(not_found("project"));
        }
        Ok(state
            .multi
            .folders
            .iter()
            .filter(|f| f.project_id == project_id)
            .cloned()
            .collect())
    }

    /// Whether `path` is the folder of a checkout the demo knows: a repository of its own.
    fn is_repository_folder(state: &State, path: &str) -> bool {
        state
            .chat
            .checkouts()
            .iter()
            .chain(state.checkouts.iter())
            .any(|c| c.path == path)
    }

    fn insert_folder(
        state: &mut State,
        project_id: ProjectId,
        path: &str,
    ) -> Fallible<ProjectFolder> {
        if let Some(existing) = state
            .multi
            .folders
            .iter()
            .find(|f| f.project_id == project_id && f.path == path)
        {
            return Ok(existing.clone());
        }
        let cap = state
            .multi
            .folder_cap
            .unwrap_or(ot_client::domain::PROJECT_FOLDER_CAP);
        let count = state
            .multi
            .folders
            .iter()
            .filter(|f| f.project_id == project_id)
            .count();
        if count >= cap {
            return Err(conflict(&Conflict::ProjectFolderCapReached {
                max: u32::try_from(cap).unwrap_or(u32::MAX),
            }));
        }
        let kind = if Self::is_repository_folder(state, path) {
            ProjectFolderKind::External
        } else {
            ProjectFolderKind::Root
        };
        let folder = ProjectFolder {
            id: ProjectFolderId::new_v7(),
            project_id,
            path: path.to_owned(),
            kind,
            created_at: UnixMillis::now(),
            missing: false,
        };
        state.multi.folders.push(folder.clone());
        Ok(folder)
    }

    pub(super) fn folder_add_now(
        &self,
        project_id: ProjectId,
        path: &str,
    ) -> Fallible<ProjectFolder> {
        let mut state = self.state();
        if !state.projects.iter().any(|p| p.id == project_id) {
            return Err(not_found("project"));
        }
        if !path.starts_with('/') {
            return Err(invalid("The folder's path must be absolute."));
        }
        let folder = Self::insert_folder(&mut state, project_id, path.trim_end_matches('/'))?;
        Self::publish(&mut state, ot_client::Change::ProjectChanged(project_id));
        Ok(folder)
    }

    pub(super) fn workspace_import_now(
        &self,
        project_id: ProjectId,
        path: &str,
    ) -> Fallible<WorkspaceImport> {
        let mut state = self.state();
        if !state.projects.iter().any(|p| p.id == project_id) {
            return Err(not_found("project"));
        }
        if !path.ends_with(".code-workspace") {
            return Err(invalid("That is not a .code-workspace file."));
        }
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let mut import = WorkspaceImport::default();
        for name in ["apex-web", "apex-api"] {
            let path = format!("{dir}/{name}");
            match Self::insert_folder(&mut state, project_id, &path) {
                Ok(folder) => import.added.push(folder),
                // An import reports what it could not add; only a single add is refused outright.
                Err(failure) if failure.conflict.is_some() => import.refused.push(RefusedFolder {
                    path,
                    reason: RefusedFolderReason::FolderCap,
                    detail: None,
                }),
                Err(failure) => return Err(failure),
            }
        }
        import.refused.push(RefusedFolder {
            path: format!("{dir}/old-notes"),
            reason: RefusedFolderReason::Missing,
            detail: None,
        });
        Self::publish(&mut state, ot_client::Change::ProjectChanged(project_id));
        Ok(import)
    }

    pub(super) fn folder_remove_now(
        &self,
        project_id: ProjectId,
        folder_id: ProjectFolderId,
    ) -> Fallible<ProjectSummary> {
        let mut state = self.state();
        let before = state.multi.folders.len();
        state
            .multi
            .folders
            .retain(|f| !(f.project_id == project_id && f.id == folder_id));
        if state.multi.folders.len() == before {
            return Err(not_found("folder"));
        }
        Self::publish(&mut state, ot_client::Change::ProjectChanged(project_id));
        let state = &*state;
        state
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .and_then(|p| summarize(state, p))
            .ok_or_else(|| not_found("project"))
    }

    pub(super) fn folders_rescan_now(
        &self,
        project_id: ProjectId,
    ) -> Fallible<Vec<DiscoveryReport>> {
        let mut state = self.state();
        if !state.projects.iter().any(|p| p.id == project_id) {
            return Err(not_found("project"));
        }
        state.multi.rescans += 1;
        let first = state.multi.rescans == 1;
        Ok(state
            .multi
            .folders
            .iter()
            .filter(|f| f.project_id == project_id)
            .map(|f| DiscoveryReport {
                folder_id: Some(f.id),
                path: f.path.clone(),
                // The first pass finds one repository in a root folder; later ones nothing new.
                registered: u32::from(first && f.kind == ProjectFolderKind::Root),
                linked: u32::from(first && f.kind == ProjectFolderKind::Root),
                ..DiscoveryReport::default()
            })
            .collect())
    }

    // ----- a chat's changes -----

    fn target_checkouts(state: &State, chat: &Chat) -> Vec<Checkout> {
        chat.targets
            .iter()
            .filter_map(|id| state.chat.checkouts().iter().find(|c| c.id == *id).cloned())
            .collect()
    }

    pub(super) fn demo_files(repo: &str) -> Vec<FileDiff> {
        let line = |kind, text: &str| DiffLine {
            kind,
            text: text.to_owned(),
            no_newline_at_eof: false,
        };
        let mut files = vec![
            FileDiff {
                path: "src/lib.rs".to_owned(),
                original_path: None,
                kind: FileChangeKind::Modified,
                binary: false,
                additions: 3,
                deletions: 1,
                hunks: vec![DiffHunk {
                    old_start: 10,
                    old_lines: 4,
                    new_start: 10,
                    new_lines: 6,
                    header: "@@ -10,4 +10,6 @@ pub fn run()".to_owned(),
                    lines: vec![
                        line(DiffLineKind::Context, "pub fn run() {"),
                        line(DiffLineKind::Removed, "    start();"),
                        line(
                            DiffLineKind::Added,
                            &format!("    log(\"{repo} starting\");"),
                        ),
                        line(DiffLineKind::Added, "    start();"),
                        line(DiffLineKind::Added, "    log(\"started\");"),
                        line(DiffLineKind::Context, "}"),
                    ],
                }],
                submodule: false,
                fingerprint: String::new(),
                looked_at: false,
            },
            FileDiff {
                path: "NOTES.md".to_owned(),
                original_path: None,
                kind: FileChangeKind::Added,
                binary: false,
                additions: 2,
                deletions: 0,
                hunks: vec![DiffHunk {
                    old_start: 0,
                    old_lines: 0,
                    new_start: 1,
                    new_lines: 2,
                    header: "@@ -0,0 +1,2 @@".to_owned(),
                    lines: vec![
                        line(DiffLineKind::Added, "# Notes"),
                        line(DiffLineKind::Added, "What changed in this thread."),
                    ],
                }],
                submodule: false,
                fingerprint: String::new(),
                looked_at: false,
            },
        ];
        for file in &mut files {
            file.fingerprint = file.compute_fingerprint();
        }
        files
    }

    /// A few demo commits for the first checkout of the chat.
    pub(super) fn chat_commits_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> Fallible<ot_client::ChatCommits> {
        let state = self.state();
        state
            .chat
            .chats()
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .ok_or_else(|| not_found("chat"))?;
        let _ = checkout_id;
        let commit = |sha: &str, subject: &str, ago: i64| ot_client::ChatCommit {
            sha: sha.to_owned(),
            subject: subject.to_owned(),
            committed_at: 1_700_000_000 - ago,
        };
        Ok(ot_client::ChatCommits {
            scope: ot_client::CommitsScope::Branch,
            default_branch: "main".to_owned(),
            commits: vec![
                commit(
                    "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3",
                    "fix: handle empty input",
                    600,
                ),
                commit(
                    "b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2",
                    "feat: add the parser",
                    7_200,
                ),
                commit(
                    "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1",
                    "chore: set up the crate",
                    90_000,
                ),
            ],
        })
    }

    /// The demo files of a commit.
    pub(super) fn chat_commit_changes_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: &str,
    ) -> Fallible<ot_client::RepoDiff> {
        let state = self.state();
        let chat = state
            .chat
            .chats()
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .ok_or_else(|| not_found("chat"))?;
        let checkout = Self::target_checkouts(&state, chat)
            .into_iter()
            .find(|c| c.id == checkout_id)
            .ok_or_else(|| not_found("checkout"))?;
        let name = state
            .repositories
            .iter()
            .find(|r| r.id == checkout.repository_id)
            .map_or_else(|| checkout.display_name.clone(), |r| r.name.clone());
        let mut files = Self::demo_files(&name);
        files.truncate(1);
        Ok(RepoDiff {
            base_ref: format!("{sha}^"),
            files,
            truncated: false,
            note: None,
        })
    }

    pub(super) fn chat_changes_now(
        &self,
        chat_id: ChatId,
        base: Option<ChangesBase>,
    ) -> Fallible<ChatChanges> {
        let state = self.state();
        let chat = state
            .chat
            .chats()
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .ok_or_else(|| not_found("chat"))?;
        let base = base.unwrap_or_default();
        let groups = Self::target_checkouts(&state, chat)
            .into_iter()
            .map(|checkout| {
                let git = state
                    .multi
                    .git
                    .get(&checkout.id)
                    .copied()
                    .unwrap_or_default();
                let repo = state
                    .repositories
                    .iter()
                    .find(|r| r.id == checkout.repository_id);
                let name = repo.map_or_else(|| checkout.display_name.clone(), |r| r.name.clone());
                let mut files = match base {
                    ChangesBase::MergeBase | ChangesBase::Turn { .. } => Self::demo_files(&name),
                    ChangesBase::Head if git.committed => Vec::new(),
                    ChangesBase::Head => Self::demo_files(&name),
                };
                for file in &mut files {
                    file.looked_at = state.chat.is_marked(chat_id, checkout.id, file);
                }
                let branch = checkout.branch.clone();
                RepoChanges {
                    repository_id: checkout.repository_id,
                    checkout_id: Some(checkout.id),
                    path: checkout.path.clone(),
                    name,
                    upstream: git
                        .pushed
                        .then(|| format!("origin/{}", branch.clone().unwrap_or_default())),
                    branch,
                    ahead: u32::from(git.committed && !git.pushed),
                    behind: 0,
                    is_submodule: false,
                    parent_checkout_id: None,
                    diff: RepoDiff {
                        base_ref: match base {
                            ChangesBase::Head => "HEAD".to_owned(),
                            ChangesBase::MergeBase => "9f8e7d6".to_owned(),
                            ChangesBase::Turn { .. } => "5c4d3e2".to_owned(),
                        },
                        files,
                        truncated: false,
                        note: None,
                    },
                    pull_request: chat
                        .pull_requests
                        .iter()
                        .find(|pr| pr.repository_id == checkout.repository_id)
                        .cloned(),
                    error: None,
                }
            })
            .collect();
        Ok(ChatChanges {
            groups,
            ..Default::default()
        })
    }

    /// `chat.changes.mark` and `.unmark` (`fingerprint` none): the demo keeps the marks and tells the
    /// list's followers the chat changed.
    pub(super) fn chat_mark_file_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: &str,
        fingerprint: Option<String>,
    ) -> Fallible<()> {
        let mut state = self.state();
        Self::action_target(&state, chat_id, checkout_id)?;
        state.chat.set_mark(chat_id, checkout_id, path, fingerprint);
        Ok(())
    }

    /// The checkout, when it is one of the chat's targets; else `Invalid`.
    fn action_target(
        state: &State,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> Fallible<Checkout> {
        let chat = state
            .chat
            .chats()
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .ok_or_else(|| not_found("chat"))?;
        if !chat.targets.contains(&checkout_id) {
            return Err(invalid("That checkout is not one of the chat's."));
        }
        state
            .chat
            .checkouts()
            .iter()
            .find(|c| c.id == checkout_id)
            .cloned()
            .ok_or_else(|| not_found("checkout"))
    }

    fn failed(state: &State, checkout: &Checkout, step: GitActionStep) -> Option<GitActionError> {
        (state.multi.failures.get(&checkout.id) == Some(&step)).then(|| GitActionError {
            step,
            message: match step {
                GitActionStep::Commit => "nothing could be committed: the index is locked",
                GitActionStep::Push => "rejected: the remote branch has new commits",
                GitActionStep::PullRequest => "the forge refused the pull request",
                GitActionStep::Link => "could not edit the pull request body",
            }
            .to_owned(),
        })
    }

    fn do_commit(
        state: &mut State,
        chat_id: ChatId,
        checkout: &Checkout,
        message: Option<&str>,
        result: &mut RepoActionResult,
    ) -> bool {
        if let Some(error) = Self::failed(state, checkout, GitActionStep::Commit) {
            result.error = Some(error);
            return false;
        }
        let git = state.multi.git.entry(checkout.id).or_default();
        if git.committed {
            return true;
        }
        git.committed = true;
        let subject = message
            .map(|m| m.lines().next().unwrap_or_default().to_owned())
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| "feat: changes from the chat".to_owned());
        result.committed = Some(CommittedChange {
            sha: DEMO_SHA.to_owned(),
            subject,
        });
        let _ = chat_id;
        true
    }

    fn do_push(state: &mut State, checkout: &Checkout, result: &mut RepoActionResult) -> bool {
        if let Some(error) = Self::failed(state, checkout, GitActionStep::Push) {
            result.error = Some(error);
            return false;
        }
        let git = state.multi.git.entry(checkout.id).or_default();
        if !git.pushed {
            git.pushed = true;
            result.pushed = true;
        }
        true
    }

    fn do_pull_request(
        state: &mut State,
        chat_id: ChatId,
        checkout: &Checkout,
        result: &mut RepoActionResult,
    ) -> bool {
        if !Self::do_push(state, checkout, result) {
            return false;
        }
        if let Some(error) = Self::failed(state, checkout, GitActionStep::PullRequest) {
            result.error = Some(error);
            return false;
        }
        let existing = state
            .chat
            .chats()
            .iter()
            .find(|c| c.id == chat_id)
            .and_then(|c| {
                c.pull_requests
                    .iter()
                    .find(|pr| pr.repository_id == checkout.repository_id)
                    .cloned()
            });
        if let Some(existing) = existing {
            result.pull_request = Some(existing);
            return true;
        }
        state.multi.next_pull_request += 1;
        let number = 40 + state.multi.next_pull_request;
        let remote = state
            .repositories
            .iter()
            .find(|r| r.id == checkout.repository_id)
            .and_then(|r| r.remote_url.clone())
            .unwrap_or_else(|| "https://example.com/demo".to_owned());
        let pull_request = ChatPullRequest {
            repository_id: checkout.repository_id,
            url: format!("{remote}/pull/{number}"),
            number: Some(number),
            merged_at: None,
        };
        state.chat.add_pull_request(chat_id, pull_request.clone());
        result.pull_request = Some(pull_request);
        true
    }

    pub(super) fn chat_commit_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<&str>,
    ) -> Fallible<RepoActionResult> {
        let mut state = self.state();
        let checkout = Self::action_target(&state, chat_id, checkout_id)?;
        let mut result = RepoActionResult::new(checkout_id, checkout.repository_id);
        Self::do_commit(&mut state, chat_id, &checkout, message, &mut result);
        Ok(result)
    }

    pub(super) fn chat_push_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> Fallible<RepoActionResult> {
        let mut state = self.state();
        let checkout = Self::action_target(&state, chat_id, checkout_id)?;
        let mut result = RepoActionResult::new(checkout_id, checkout.repository_id);
        Self::do_push(&mut state, &checkout, &mut result);
        Ok(result)
    }

    pub(super) fn chat_open_pull_request_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> Fallible<RepoActionResult> {
        let mut state = self.state();
        let checkout = Self::action_target(&state, chat_id, checkout_id)?;
        let mut result = RepoActionResult::new(checkout_id, checkout.repository_id);
        Self::do_pull_request(&mut state, chat_id, &checkout, &mut result);
        Ok(result)
    }

    pub(super) fn chat_ship_all_now(
        &self,
        chat_id: ChatId,
        messages: Option<&ShipMessages>,
    ) -> Fallible<Vec<RepoActionResult>> {
        let mut state = self.state();
        let chat = state
            .chat
            .chats()
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .cloned()
            .ok_or_else(|| not_found("chat"))?;
        let mut results = Vec::new();
        for checkout in Self::target_checkouts(&state, &chat) {
            let git = state
                .multi
                .git
                .get(&checkout.id)
                .copied()
                .unwrap_or_default();
            let has_pr = chat
                .pull_requests
                .iter()
                .any(|pr| pr.repository_id == checkout.repository_id);
            if git.committed && git.pushed && has_pr {
                continue;
            }
            let mut result = RepoActionResult::new(checkout.id, checkout.repository_id);
            let message = messages
                .and_then(|m| m.get(&checkout.id))
                .map(String::as_str);
            let ok = Self::do_commit(&mut state, chat_id, &checkout, message, &mut result)
                && Self::do_pull_request(&mut state, chat_id, &checkout, &mut result);
            let _ = ok;
            results.push(result);
        }
        Ok(results)
    }

    // ----- repositories queued for a thread -----

    pub(super) fn chat_add_repositories_now(
        &self,
        chat_id: ChatId,
        repository_ids: &[RepositoryId],
    ) -> Fallible<Chat> {
        if repository_ids.is_empty() {
            return Err(invalid("Choose at least one repository."));
        }
        let mut state = self.state();
        for id in repository_ids {
            if !state.repositories.iter().any(|r| r.id == *id) {
                return Err(not_found("repository"));
            }
        }
        let in_thread: Vec<RepositoryId> = {
            let chat = state
                .chat
                .chats()
                .iter()
                .find(|c| c.id == chat_id && c.deleted_at.is_none())
                .ok_or_else(|| not_found("chat"))?;
            Self::target_checkouts(&state, chat)
                .iter()
                .map(|c| c.repository_id)
                .collect()
        };
        let chat = state
            .chat
            .chat_mut(chat_id)
            .ok_or_else(|| not_found("chat"))?;
        for id in repository_ids {
            if !in_thread.contains(id) && !chat.pending_repository_ids.contains(id) {
                chat.pending_repository_ids.push(*id);
            }
        }
        let chat = chat.clone();
        state.chat.touch(chat_id);
        Ok(chat)
    }

    pub(super) fn chat_remove_pending_now(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
    ) -> Fallible<Chat> {
        let mut state = self.state();
        let chat = state
            .chat
            .chat_mut(chat_id)
            .ok_or_else(|| not_found("chat"))?;
        chat.pending_repository_ids
            .retain(|id| *id != repository_id);
        let chat = chat.clone();
        state.chat.touch(chat_id);
        Ok(chat)
    }

    // ----- worktree commands -----

    fn commands_of(state: &State, repository_id: RepositoryId) -> Fallible<WorktreeCommands> {
        if !state.repositories.iter().any(|r| r.id == repository_id) {
            return Err(not_found("repository"));
        }
        let row = state
            .multi
            .commands
            .iter()
            .find(|r| r.repository_id == repository_id);
        let command = |kind, text: Option<&String>, timeout_minutes| {
            text.map(|text| {
                let hash = hash_of(text);
                WorktreeCommand {
                    kind,
                    command: text.clone(),
                    approved: row.and_then(|r| r.approved.get(&kind)) == Some(&hash),
                    hash,
                    timeout_minutes,
                }
            })
        };
        let list = |kind, list: Option<&ListRow>| {
            command(
                kind,
                list.map(|l| &l.commands),
                list.map(|l| l.timeout_minutes),
            )
        };
        Ok(WorktreeCommands {
            repository_id,
            create: row.and_then(|r| command(WorktreeCommandKind::Create, r.create.as_ref(), None)),
            remove: row.and_then(|r| command(WorktreeCommandKind::Remove, r.remove.as_ref(), None)),
            setup: row.and_then(|r| list(WorktreeCommandKind::WorktreeSetup, r.setup.as_ref())),
            teardown: row
                .and_then(|r| list(WorktreeCommandKind::WorktreeTeardown, r.teardown.as_ref())),
            warnings: row.map(|r| r.warnings.clone()).unwrap_or_default(),
        })
    }

    pub(crate) fn worktree_commands_now(&self, id: RepositoryId) -> Fallible<WorktreeCommands> {
        Self::commands_of(&self.state(), id)
    }

    pub(crate) fn worktree_approve_now(
        &self,
        id: RepositoryId,
        kind: WorktreeCommandKind,
        hash: &str,
    ) -> Fallible<WorktreeCommands> {
        let mut state = self.state();
        let current = Self::commands_of(&state, id)?;
        let wanted = match kind {
            WorktreeCommandKind::Create => current.create,
            WorktreeCommandKind::Remove => current.remove,
            WorktreeCommandKind::WorktreeSetup => current.setup,
            WorktreeCommandKind::WorktreeTeardown => current.teardown,
        };
        if wanted.as_ref().map(|c| c.hash.as_str()) != Some(hash) {
            return Err(invalid(
                "The command changed since you looked. Review it again.",
            ));
        }
        if let Some(row) = state
            .multi
            .commands
            .iter_mut()
            .find(|r| r.repository_id == id)
        {
            row.approved.insert(kind, hash.to_owned());
        }
        Self::publish(&mut state, ot_client::Change::RepositoryChanged(id));
        Self::commands_of(&state, id)
    }

    pub(crate) fn worktree_revoke_now(
        &self,
        id: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> Fallible<WorktreeCommands> {
        let mut state = self.state();
        Self::commands_of(&state, id)?;
        if let Some(row) = state
            .multi
            .commands
            .iter_mut()
            .find(|r| r.repository_id == id)
        {
            row.approved.remove(&kind);
        }
        Self::publish(&mut state, ot_client::Change::RepositoryChanged(id));
        Self::commands_of(&state, id)
    }

    /// Give a repository worktree commands, for a test or a staged demo.
    pub fn set_worktree_commands(
        &self,
        repository_id: RepositoryId,
        create: Option<&str>,
        remove: Option<&str>,
        warnings: &[&str],
    ) {
        let mut state = self.state();
        state
            .multi
            .commands
            .retain(|r| r.repository_id != repository_id);
        state.multi.commands.push(CommandRow {
            repository_id,
            create: create.map(str::to_owned),
            remove: remove.map(str::to_owned),
            setup: None,
            teardown: None,
            approved: HashMap::new(),
            warnings: warnings.iter().map(|w| (*w).to_owned()).collect(),
        });
    }

    /// Give a repository `setup` and `teardown` lists (an empty one is none), keeping its other
    /// commands and every approval, as an edit of the file does.
    pub fn set_worktree_lists(
        &self,
        repository_id: RepositoryId,
        setup: &[&str],
        teardown: &[&str],
        timeout_minutes: u32,
    ) {
        let mut state = self.state();
        let commands = &mut state.multi.commands;
        let index = commands
            .iter()
            .position(|r| r.repository_id == repository_id)
            .unwrap_or_else(|| {
                commands.push(CommandRow {
                    repository_id,
                    create: None,
                    remove: None,
                    setup: None,
                    teardown: None,
                    approved: HashMap::new(),
                    warnings: Vec::new(),
                });
                commands.len() - 1
            });
        commands[index].setup = ListRow::new(setup, timeout_minutes);
        commands[index].teardown = ListRow::new(teardown, timeout_minutes);
    }

    // ----- rewind -----

    fn rewind_target(
        state: &State,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> Fallible<(Chat, ChatTurn)> {
        let chat = state
            .chat
            .chats()
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .cloned()
            .ok_or_else(|| not_found("chat"))?;
        let turn = state
            .chat
            .turns()
            .iter()
            .find(|t| t.id == turn_id && t.chat_id == chat_id)
            .cloned()
            .ok_or_else(|| not_found("turn"))?;
        Ok((chat, turn))
    }

    pub(super) fn chat_rewind_preview_now(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> Fallible<RewindPreview> {
        let state = self.state();
        let (chat, turn) = Self::rewind_target(&state, chat_id, turn_id)?;
        let busy = state.chat.is_busy(chat_id);
        let repos: Vec<RewindRepo> = Self::target_checkouts(&state, &chat)
            .into_iter()
            .map(|checkout| {
                let git = state
                    .multi
                    .git
                    .get(&checkout.id)
                    .copied()
                    .unwrap_or_default();
                let primary = checkout.kind == CheckoutKind::Primary;
                RewindRepo {
                    checkout_id: Some(checkout.id),
                    repository_id: checkout.repository_id,
                    path: checkout.path.clone(),
                    name: state
                        .repositories
                        .iter()
                        .find(|r| r.id == checkout.repository_id)
                        .map_or_else(|| checkout.display_name.clone(), |r| r.name.clone()),
                    is_primary_checkout: primary,
                    has_snapshot: true,
                    files_changed: 2,
                    commits_dropped: u32::from(git.committed),
                    unpushed_only: git.committed && !git.pushed,
                    remote_has_dropped_commits: git.committed && git.pushed,
                    outside_changes: if primary {
                        vec!["scripts/local.sh".to_owned()]
                    } else {
                        Vec::new()
                    },
                    problem: None,
                }
            })
            .collect();
        let pushed = repos.iter().any(|r| r.remote_has_dropped_commits);
        Ok(RewindPreview {
            turn_id: turn.id,
            repos,
            blocked: busy.then(|| "A turn of this chat is running. Wait for it or stop it first.".to_owned()),
            note: pushed.then(|| {
                "The remote is not changed. Pushing this branch again is rejected until you update it."
                    .to_owned()
            }),
        })
    }

    pub(super) fn chat_rewind_now(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: RewindConfirm,
    ) -> Fallible<RewindResult> {
        let preview = self.chat_rewind_preview_now(chat_id, turn_id)?;
        let mut state = self.state();
        if state.chat.is_busy(chat_id) {
            return Err(conflict(&Conflict::ChatBusy { chat_id }));
        }
        if let Some(reason) = &preview.blocked {
            return Err(invalid(reason));
        }
        if preview.repos.iter().any(|r| r.remote_has_dropped_commits)
            && !confirm.drop_pushed_commits
        {
            return Err(invalid("Confirm dropping the pushed commits first."));
        }
        if preview.repos.iter().any(|r| r.is_primary_checkout) && !confirm.primary_checkouts {
            return Err(invalid("Confirm rewinding the primary checkouts first."));
        }
        let (_, turn) = Self::rewind_target(&state, chat_id, turn_id)?;
        let failing = preview.repos.iter().find_map(|r| {
            r.checkout_id
                .filter(|id| state.multi.failures.contains_key(id))
        });
        if failing.is_some() {
            return Ok(RewindResult {
                repos: preview
                    .repos
                    .iter()
                    .map(|r| RewoundRepo {
                        path: r.path.clone(),
                        restored: false,
                        error: Some(if r.checkout_id == failing {
                            "git could not restore the working tree".to_owned()
                        } else {
                            "put back as it was".to_owned()
                        }),
                    })
                    .collect(),
                marker_turn_id: None,
                applied: false,
                undo_failed: false,
                message: Some("A repository could not be restored, so none were.".to_owned()),
            });
        }
        for repo in &preview.repos {
            if let Some(id) = repo.checkout_id {
                state.multi.git.remove(&id);
            }
        }
        state.multi.rewinds += 1;
        let marker = state.chat.add_marker_turn(chat_id, &turn);
        Ok(RewindResult {
            repos: preview
                .repos
                .iter()
                .map(|r| RewoundRepo {
                    path: r.path.clone(),
                    restored: true,
                    error: None,
                })
                .collect(),
            marker_turn_id: Some(marker),
            applied: true,
            undo_failed: false,
            message: None,
        })
    }

    /// How many rewinds were applied.
    #[must_use]
    pub fn rewinds(&self) -> u32 {
        self.state().multi.rewinds
    }

    /// Add a thread over two worktrees (apex and openthrottle), with two finished turns: what the
    /// demo shows for per-repository changes and rewind. Returns the chat.
    pub(super) fn seed_multi_repo_chat(&self) {
        let mut state = self.state();
        let targets: Vec<CheckoutId> = [1_usize, 5]
            .iter()
            .filter_map(|n| state.chat.checkouts().get(*n).map(|c| c.id))
            .collect();
        if targets.len() < 2 {
            return;
        }
        state.chat.seed_thread(
            "Move the shared types into one crate",
            &targets,
            &[
                "Find where the shared types live in apex and openthrottle.",
                "Move them into one crate and update both repositories.",
            ],
        );
    }
}
