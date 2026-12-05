//! A chat's changes, one group per repository (OT plan a2a61f62): the files each repository's
//! worktree changed with their diffs, and Commit, Push and Open pull request for each, or Ship all.
//!
//! The model belongs to one conversation ([`crate::conversation::ConversationScreen`]) and its view
//! is the chat's `changes`. It reads `chat.changes` when the conversation opens, after every turn
//! that ends, on Refresh and when the base changes. Diff lines stay data (kind and text): the UI
//! draws them. Every action is the daemon's (`chat.commit`, `.push`, `.openPullRequest`,
//! `.shipAll`); this model holds what the user typed (a commit message per repository, the draft
//! switch), what is running, and what each repository's last action did.
//!
//! **Messages.** An empty commit message lets otd write one. Ship all sends the messages typed so
//! far, by checkout.
//!
//! **Base.** "Branch" compares against the merge base with the repository's default branch (what
//! the branch holds), "Uncommitted" against `HEAD` (what is not committed yet).

use std::collections::{BTreeMap, BTreeSet};

use ot_client::domain::{ChatId, CheckoutId, RepositoryId};
use ot_client::{
    ChangesBase, ChatChanges, DiffLineKind, FileChangeKind, GitActionStep, RepoActionResult,
    RepoChanges,
};

use crate::chat_ref::pr_label;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, count_of};
use crate::effect::Effect;
use crate::toasts::{Toast, ToastAction};

/// What the changes are measured against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangesBaseChoice {
    /// Everything on the branch, against the merge base with the default branch.
    #[default]
    MergeBase,
    /// Everything not committed yet.
    Head,
}

impl ChangesBaseChoice {
    const fn wire(self) -> ChangesBase {
        match self {
            Self::MergeBase => ChangesBase::MergeBase,
            Self::Head => ChangesBase::Head,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::MergeBase => "Branch",
            Self::Head => "Uncommitted",
        }
    }
}

/// What the user can do in the changes panel. A UI sends these through `Intent::Changes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesInput {
    /// Read the changes again.
    Refresh,
    SetBase {
        base: ChangesBaseChoice,
    },
    /// Open or close a repository's group (`ChangeGroupView::key`). Groups start open.
    ToggleGroup {
        key: String,
    },
    /// Open or close a file's hunks.
    ToggleFile {
        key: String,
        path: String,
    },
    /// The commit message box of a repository changed. Empty lets otd write the message.
    SetCommitMessage {
        key: String,
        text: String,
    },
    Commit {
        key: String,
    },
    Push {
        key: String,
    },
    OpenPullRequest {
        key: String,
    },
    /// Open pull requests as drafts (the switch above Ship all).
    SetDraft {
        draft: bool,
    },
    /// Commit, push and open a pull request in every repository that has changes.
    ShipAll,
    /// Clear a repository's last result.
    DismissResult {
        key: String,
    },
}

/// One repository action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAction {
    Commit,
    Push,
    PullRequest,
}

impl GroupAction {
    const fn busy_label(self) -> &'static str {
        match self {
            Self::Commit => "Committing…",
            Self::Push => "Pushing…",
            Self::PullRequest => "Opening the pull request…",
        }
    }
}

/// What can happen to the changes panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The conversation loaded (or the daemon came back): read the changes.
    Opened,
    /// A turn of the chat ended: its repositories changed.
    TurnSettled,
    Input(ChangesInput),
    Loaded {
        generation: u64,
        outcome: Result<ChatChanges, ClientFailure>,
    },
    ActionDone {
        checkout_id: CheckoutId,
        action: GroupAction,
        outcome: Result<RepoActionResult, ClientFailure>,
    },
    ShipDone {
        outcome: Result<Vec<RepoActionResult>, ClientFailure>,
    },
}

/// One changed line of a hunk: drawn as is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLineView {
    pub kind: DiffLineKindView,
    /// Without the marker and the newline.
    pub text: String,
    /// git marked it "No newline at end of file".
    pub no_newline_at_eof: bool,
}

/// What a diff line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKindView {
    Context,
    Added,
    Removed,
}

/// One `@@` block of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunkView {
    /// The whole `@@ -a,b +c,d @@ section` line.
    pub header: String,
    pub lines: Vec<DiffLineView>,
}

/// One changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFileView {
    pub path: String,
    /// For a rename or copy, where it came from.
    pub original_path: Option<String>,
    /// "Added", "Modified", "Deleted", "Renamed", "Copied" or "Type changed".
    pub kind_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    /// The path is a submodule: its hunks are the pointer move.
    pub submodule: bool,
    /// Whether the hunks are open; they are empty while closed.
    pub expanded: bool,
    pub has_hunks: bool,
    pub hunks: Vec<DiffHunkView>,
}

/// A pull request of the chat in one repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestLinkView {
    pub url: String,
    /// `owner/repo#12`, or the address.
    pub label: String,
    pub number: Option<i64>,
}

/// What a repository's last action did, in plain words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupResultView {
    /// "Committed a1b2c3d: subject", "Pushed", "Pull request opened: owner/repo#12".
    pub lines: Vec<String>,
    /// The step that failed, in words: "Could not push: rejected, the remote has new commits".
    pub error: Option<String>,
    /// "Commit", "Push", "Pull request" or "Link": which step failed.
    pub failed_step: Option<String>,
    pub warnings: Vec<String>,
}

/// One repository of the chat, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeGroupView {
    /// What every action of the group takes: its checkout's id (a submodule that is not a
    /// checkout is keyed by its path, and has no actions).
    pub key: String,
    pub repository_id: String,
    pub checkout_id: Option<String>,
    pub name: String,
    pub path: String,
    pub is_submodule: bool,
    pub branch: Option<String>,
    /// The branch, or "Detached HEAD".
    pub branch_label: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// "2 ahead, 1 behind", or none when level.
    pub sync_label: Option<String>,
    pub expanded: bool,
    pub files: Vec<ChangedFileView>,
    pub additions: u32,
    pub deletions: u32,
    /// "2 files changed".
    pub files_label: String,
    /// Hunks or file contents were left out for size.
    pub truncated: bool,
    /// Why the asked-for base could not be used.
    pub note: Option<String>,
    /// Why git could not be asked about this repository.
    pub error: Option<String>,
    /// The commit message box's text. Empty lets otd write it.
    pub commit_message: String,
    pub commit_placeholder: String,
    pub can_commit: bool,
    pub commit_disabled_reason: Option<String>,
    pub can_push: bool,
    pub push_disabled_reason: Option<String>,
    pub can_open_pull_request: bool,
    pub pull_request_disabled_reason: Option<String>,
    /// "Committing…" while an action of the group runs.
    pub busy: Option<String>,
    pub pull_request: Option<PullRequestLinkView>,
    pub result: Option<GroupResultView>,
}

/// One entry of the base switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesBaseOptionView {
    pub base: ChangesBaseChoice,
    pub label: String,
    pub selected: bool,
}

/// The changes panel, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesView {
    /// The chat has started: a chat not started yet has no changes.
    pub visible: bool,
    pub loading: bool,
    pub stale: bool,
    /// What went wrong reading the changes.
    pub error: Option<String>,
    pub base: ChangesBaseChoice,
    pub base_options: Vec<ChangesBaseOptionView>,
    pub groups: Vec<ChangeGroupView>,
    /// "3 files changed in 2 repositories", or "No changes".
    pub summary: String,
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
    pub empty_message: Option<String>,
    /// Pull requests open as drafts.
    pub draft: bool,
    pub can_ship_all: bool,
    pub ship_all_disabled_reason: Option<String>,
    /// Ship all is running.
    pub shipping: bool,
}

/// The changes panel's model.
#[derive(Debug, Default)]
pub struct ChatChangesModel {
    chat_id: Option<ChatId>,
    online: bool,
    base: ChangesBaseChoice,
    generation: u64,
    loading: bool,
    changes: Option<ChatChanges>,
    error: Option<String>,
    collapsed: BTreeSet<String>,
    open_files: BTreeSet<(String, String)>,
    messages: BTreeMap<String, String>,
    draft: Option<bool>,
    busy: BTreeMap<CheckoutId, GroupAction>,
    shipping: bool,
    results: BTreeMap<String, GroupResultView>,
}

fn group_key(group: &RepoChanges) -> String {
    group
        .checkout_id
        .map_or_else(|| format!("path:{}", group.path), |id| id.to_string())
}

/// What a failed step is called.
fn step_label(step: GitActionStep) -> &'static str {
    match step {
        GitActionStep::Commit => "Commit",
        GitActionStep::Push => "Push",
        GitActionStep::PullRequest => "Pull request",
        GitActionStep::Link => "Link",
    }
}

/// A failed step as a sentence: "Could not push: rejected".
fn step_error(step: GitActionStep, message: &str) -> String {
    let what = match step {
        GitActionStep::Commit => "Could not commit",
        GitActionStep::Push => "Could not push",
        GitActionStep::PullRequest => "Could not open the pull request",
        GitActionStep::Link => "Could not link the other pull requests",
    };
    format!("{what}: {message}")
}

/// What `result` did, as lines and a failure.
fn result_view(result: &RepoActionResult) -> GroupResultView {
    let mut lines = Vec::new();
    if let Some(commit) = &result.committed {
        lines.push(format!("Committed {}: {}", commit.sha, commit.subject));
    }
    if result.pushed {
        lines.push("Pushed".to_owned());
    }
    if let Some(pr) = &result.pull_request {
        lines.push(format!("Pull request: {}", pr_label(&pr.url)));
    }
    if lines.is_empty() && result.error.is_none() {
        lines.push("Nothing to do".to_owned());
    }
    GroupResultView {
        lines,
        error: result
            .error
            .as_ref()
            .map(|e| step_error(e.step, &e.message)),
        failed_step: result.error.as_ref().map(|e| step_label(e.step).to_owned()),
        warnings: result.warnings.clone(),
    }
}

fn file_kind_label(kind: FileChangeKind) -> &'static str {
    match kind {
        FileChangeKind::Added => "Added",
        FileChangeKind::Modified => "Modified",
        FileChangeKind::Deleted => "Deleted",
        FileChangeKind::Renamed => "Renamed",
        FileChangeKind::Copied => "Copied",
        FileChangeKind::TypeChanged => "Type changed",
    }
}

impl ChatChangesModel {
    /// The model of conversation `chat_id` (none for a chat not started yet).
    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        Self {
            chat_id,
            ..Self::default()
        }
    }

    /// The chat started: it is this chat's now.
    pub(crate) const fn set_chat(&mut self, chat_id: ChatId) {
        if self.chat_id.is_none() {
            self.chat_id = Some(chat_id);
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.busy.clear();
            self.shipping = false;
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        self.generation += 1;
        self.loading = true;
        vec![Effect::LoadChatChanges {
            chat_id,
            base: self.base.wire(),
            generation: self.generation,
        }]
    }

    fn group(&self, key: &str) -> Option<&RepoChanges> {
        self.changes
            .as_ref()?
            .groups
            .iter()
            .find(|g| group_key(g) == key)
    }

    fn name_of(&self, checkout_id: CheckoutId) -> String {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .find(|g| g.checkout_id == Some(checkout_id))
            .map_or_else(|| "the repository".to_owned(), |g| g.name.clone())
    }

    fn working(&self) -> bool {
        self.shipping || !self.busy.is_empty()
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::TurnSettled => self.load(),
            Event::Input(input) => self.input(input),
            Event::Loaded {
                generation,
                outcome,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.loading = false;
                match outcome {
                    Ok(changes) => {
                        self.error = None;
                        self.changes = Some(changes);
                    }
                    Err(failure) => self.error = failure.display(),
                }
                Vec::new()
            }
            Event::ActionDone {
                checkout_id,
                action,
                outcome,
            } => self.action_done(checkout_id, action, outcome),
            Event::ShipDone { outcome } => self.ship_done(outcome),
        }
    }

    fn action_done(
        &mut self,
        checkout_id: CheckoutId,
        action: GroupAction,
        outcome: Result<RepoActionResult, ClientFailure>,
    ) -> Vec<Effect> {
        self.busy.remove(&checkout_id);
        let name = self.name_of(checkout_id);
        let key = checkout_id.to_string();
        let result = match outcome {
            Ok(result) => result,
            Err(failure) => {
                let title = match action {
                    GroupAction::Commit => format!("Could not commit in {name}"),
                    GroupAction::Push => format!("Could not push {name}"),
                    GroupAction::PullRequest => {
                        format!("Could not open the pull request in {name}")
                    }
                };
                return Toast::action_failed(title, &failure);
            }
        };
        let view = result_view(&result);
        self.results.insert(key.clone(), view);
        if action == GroupAction::Commit && result.error.is_none() {
            self.messages.remove(&key);
        }
        let mut effects = vec![Effect::Toast(self.action_toast(&name, action, &result))];
        effects.extend(self.load());
        effects
    }

    fn action_toast(&self, name: &str, action: GroupAction, result: &RepoActionResult) -> Toast {
        let key = format!("changes-{}", result.checkout_id);
        if let Some(error) = &result.error {
            let title = match error.step {
                GitActionStep::Commit => format!("Could not commit in {name}"),
                GitActionStep::Push => format!("Could not push {name}"),
                GitActionStep::PullRequest => format!("Could not open the pull request in {name}"),
                GitActionStep::Link => format!("Could not link the pull requests of {name}"),
            };
            return Toast::error(title, error.message.clone()).with_key(key);
        }
        match action {
            GroupAction::Commit => match &result.committed {
                Some(commit) => {
                    Toast::success(format!("Committed in {name}")).with_body(commit.subject.clone())
                }
                None => Toast::info(format!("Nothing to commit in {name}")),
            },
            GroupAction::Push => {
                if result.pushed {
                    Toast::success(format!("Pushed {name}"))
                } else {
                    Toast::info(format!("{name} is up to date"))
                }
            }
            GroupAction::PullRequest => match &result.pull_request {
                Some(pr) => pull_request_toast(pr.url.clone()),
                None => Toast::info(format!("No pull request opened in {name}")),
            },
        }
        .with_key(key)
    }

    fn ship_done(&mut self, outcome: Result<Vec<RepoActionResult>, ClientFailure>) -> Vec<Effect> {
        self.shipping = false;
        let results = match outcome {
            Ok(results) => results,
            Err(failure) => return Toast::action_failed("Could not ship the changes", &failure),
        };
        for result in &results {
            self.results
                .insert(result.checkout_id.to_string(), result_view(result));
            if result.error.is_none() {
                self.messages.remove(&result.checkout_id.to_string());
            }
        }
        let toast = self.ship_toast(&results);
        let mut effects = vec![Effect::Toast(toast)];
        effects.extend(self.load());
        effects
    }

    fn ship_toast(&self, results: &[RepoActionResult]) -> Toast {
        let total = u32::try_from(results.len()).unwrap_or(u32::MAX);
        if total == 0 {
            return Toast::info("Nothing to ship").with_key("changes-ship");
        }
        let failed: Vec<String> = results
            .iter()
            .filter_map(|r| {
                r.error.as_ref().map(|e| {
                    format!(
                        "{}: {}",
                        self.name_of(r.checkout_id),
                        step_error(e.step, &e.message)
                    )
                })
            })
            .collect();
        let links: Vec<String> = results
            .iter()
            .filter_map(|r| r.pull_request.as_ref().map(|pr| pr.url.clone()))
            .collect();
        let opened = u32::try_from(links.len()).unwrap_or(u32::MAX);
        let ok = total - u32::try_from(failed.len()).unwrap_or(u32::MAX);
        let with_links = |toast: Toast| match links.first() {
            Some(first) => {
                let toast = toast.with_action(
                    if opened == 1 {
                        "Open PR"
                    } else {
                        "Open first PR"
                    },
                    ToastAction::OpenUrl { url: first.clone() },
                    true,
                );
                toast.with_action(
                    if opened == 1 {
                        "Copy link"
                    } else {
                        "Copy links"
                    },
                    ToastAction::Copy {
                        text: links.join("\n"),
                    },
                    false,
                )
            }
            None => toast,
        };
        let labels = links
            .iter()
            .map(|url| pr_label(url))
            .collect::<Vec<_>>()
            .join(", ");
        let toast = if failed.is_empty() {
            let mut toast = Toast::success(format!(
                "Shipped {}",
                count_of(total, "repository", "repositories")
            ));
            if !labels.is_empty() {
                toast = toast.with_body(labels);
            }
            with_links(toast)
        } else if ok == 0 {
            Toast::error("Could not ship the changes", failed.join("\n"))
        } else {
            let toast = Toast::warning(format!("Shipped {ok} of {total} repositories"))
                .with_body(failed.join("\n"));
            // One button for the links, one for the failures (both fit).
            if let Some(first) = links.first() {
                toast
                    .with_action("Open PR", ToastAction::OpenUrl { url: first.clone() }, true)
                    .with_action(
                        "Copy",
                        ToastAction::Copy {
                            text: failed.join("\n"),
                        },
                        false,
                    )
            } else {
                toast.with_action(
                    "Copy",
                    ToastAction::Copy {
                        text: failed.join("\n"),
                    },
                    false,
                )
            }
        };
        toast.with_key("changes-ship")
    }

    /// Why an action on `group` is not possible now, when it is not.
    fn blocked(&self, group: &RepoChanges) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.working() {
            Some("Working…".to_owned())
        } else if group.checkout_id.is_none() {
            Some("This submodule is not a registered checkout".to_owned())
        } else if group.error.is_some() {
            Some("Git could not read this repository".to_owned())
        } else {
            None
        }
    }

    fn commit_block(&self, group: &RepoChanges) -> Option<String> {
        self.blocked(group).or_else(|| {
            group
                .diff
                .files
                .is_empty()
                .then(|| "Nothing to commit".to_owned())
        })
    }

    fn push_block(&self, group: &RepoChanges) -> Option<String> {
        self.blocked(group).or_else(|| {
            if group.branch.is_none() {
                Some("Check out a branch first".to_owned())
            } else if group.ahead == 0 && group.upstream.is_some() {
                Some("Nothing to push".to_owned())
            } else {
                None
            }
        })
    }

    fn pull_request_block(&self, group: &RepoChanges) -> Option<String> {
        self.blocked(group).or_else(|| {
            if group.branch.is_none() {
                Some("Check out a branch first".to_owned())
            } else if group.pull_request.is_some() {
                Some("A pull request is already open".to_owned())
            } else {
                None
            }
        })
    }

    fn input(&mut self, input: ChangesInput) -> Vec<Effect> {
        match input {
            ChangesInput::Refresh => self.load(),
            ChangesInput::SetBase { base } => {
                if self.base == base {
                    return Vec::new();
                }
                self.base = base;
                self.load()
            }
            ChangesInput::ToggleGroup { key } => {
                if !self.collapsed.remove(&key) {
                    self.collapsed.insert(key);
                }
                Vec::new()
            }
            ChangesInput::ToggleFile { key, path } => {
                let entry = (key, path);
                if !self.open_files.remove(&entry) {
                    self.open_files.insert(entry);
                }
                Vec::new()
            }
            ChangesInput::SetCommitMessage { key, text } => {
                if text.is_empty() {
                    self.messages.remove(&key);
                } else {
                    self.messages.insert(key, text);
                }
                Vec::new()
            }
            ChangesInput::SetDraft { draft } => {
                self.draft = Some(draft);
                Vec::new()
            }
            ChangesInput::DismissResult { key } => {
                self.results.remove(&key);
                Vec::new()
            }
            ChangesInput::Commit { key } => self.run(&key, GroupAction::Commit),
            ChangesInput::Push { key } => self.run(&key, GroupAction::Push),
            ChangesInput::OpenPullRequest { key } => self.run(&key, GroupAction::PullRequest),
            ChangesInput::ShipAll => self.ship(),
        }
    }

    fn run(&mut self, key: &str, action: GroupAction) -> Vec<Effect> {
        let (Some(chat_id), Some(group)) = (self.chat_id, self.group(key)) else {
            return Vec::new();
        };
        let block = match action {
            GroupAction::Commit => self.commit_block(group),
            GroupAction::Push => self.push_block(group),
            GroupAction::PullRequest => self.pull_request_block(group),
        };
        let (Some(checkout_id), None) = (group.checkout_id, block) else {
            return Vec::new();
        };
        let message = self
            .messages
            .get(key)
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty());
        self.busy.insert(checkout_id, action);
        self.results.remove(key);
        vec![match action {
            GroupAction::Commit => Effect::CommitChat {
                chat_id,
                checkout_id,
                message,
            },
            GroupAction::Push => Effect::PushChat {
                chat_id,
                checkout_id,
            },
            GroupAction::PullRequest => Effect::OpenChatPullRequest {
                chat_id,
                checkout_id,
                draft: self.draft,
            },
        }]
    }

    fn ship_block(&self) -> Option<String> {
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        if self.working() {
            return Some("Working…".to_owned());
        }
        let any = self.changes.iter().flat_map(|c| &c.groups).any(|g| {
            g.checkout_id.is_some()
                && g.error.is_none()
                && (!g.diff.files.is_empty()
                    || g.ahead > 0
                    || g.pull_request.is_none() && g.branch.is_some() && !g.diff.files.is_empty())
        });
        (!any).then(|| "Nothing to ship".to_owned())
    }

    fn ship(&mut self) -> Vec<Effect> {
        let (Some(chat_id), None) = (self.chat_id, self.ship_block()) else {
            return Vec::new();
        };
        let messages: BTreeMap<CheckoutId, String> = self
            .messages
            .iter()
            .filter_map(|(key, text)| {
                let id = key.parse::<CheckoutId>().ok()?;
                let text = text.trim();
                (!text.is_empty()).then(|| (id, text.to_owned()))
            })
            .collect();
        self.shipping = true;
        self.results.clear();
        vec![Effect::ShipChat {
            chat_id,
            messages,
            draft: self.draft,
        }]
    }

    /// The panel as drawn.
    #[must_use]
    pub fn view(&self) -> ChangesView {
        let groups: Vec<ChangeGroupView> = self
            .changes
            .iter()
            .flat_map(|c| &c.groups)
            .map(|g| self.group_view(g))
            .collect();
        let files_changed: u32 = groups
            .iter()
            .map(|g| u32::try_from(g.files.len()).unwrap_or(u32::MAX))
            .sum();
        let additions = groups.iter().map(|g| g.additions).sum();
        let deletions = groups.iter().map(|g| g.deletions).sum();
        let with_changes = u32::try_from(groups.iter().filter(|g| !g.files.is_empty()).count())
            .unwrap_or(u32::MAX);
        let summary = if files_changed == 0 {
            "No changes".to_owned()
        } else {
            format!(
                "{} changed in {}",
                count_of(files_changed, "file", "files"),
                count_of(with_changes, "repository", "repositories")
            )
        };
        let ship_block = self.ship_block();
        ChangesView {
            visible: self.chat_id.is_some(),
            loading: self.loading,
            stale: !self.online && self.chat_id.is_some(),
            error: self.error.clone(),
            base: self.base,
            base_options: [ChangesBaseChoice::MergeBase, ChangesBaseChoice::Head]
                .into_iter()
                .map(|base| ChangesBaseOptionView {
                    base,
                    label: base.label().to_owned(),
                    selected: base == self.base,
                })
                .collect(),
            empty_message: (groups.is_empty() && !self.loading)
                .then(|| {
                    if self.changes.is_some() {
                        "This chat has no repositories".to_owned()
                    } else if self.error.is_some() {
                        String::new()
                    } else {
                        "Loading changes…".to_owned()
                    }
                })
                .filter(|m| !m.is_empty()),
            groups,
            summary,
            files_changed,
            additions,
            deletions,
            draft: self.draft.unwrap_or(true),
            can_ship_all: ship_block.is_none(),
            ship_all_disabled_reason: ship_block,
            shipping: self.shipping,
        }
    }

    fn group_view(&self, group: &RepoChanges) -> ChangeGroupView {
        let key = group_key(group);
        let files: Vec<ChangedFileView> = group
            .diff
            .files
            .iter()
            .map(|file| {
                let expanded = self.open_files.contains(&(key.clone(), file.path.clone()));
                ChangedFileView {
                    path: file.path.clone(),
                    original_path: file.original_path.clone(),
                    kind_label: file_kind_label(file.kind).to_owned(),
                    additions: file.additions,
                    deletions: file.deletions,
                    binary: file.binary,
                    submodule: file.submodule,
                    expanded,
                    has_hunks: !file.hunks.is_empty(),
                    hunks: if expanded {
                        file.hunks
                            .iter()
                            .map(|hunk| DiffHunkView {
                                header: hunk.header.clone(),
                                lines: hunk
                                    .lines
                                    .iter()
                                    .map(|line| DiffLineView {
                                        kind: match line.kind {
                                            DiffLineKind::Context => DiffLineKindView::Context,
                                            DiffLineKind::Added => DiffLineKindView::Added,
                                            DiffLineKind::Removed => DiffLineKindView::Removed,
                                        },
                                        text: line.text.clone(),
                                        no_newline_at_eof: line.no_newline_at_eof,
                                    })
                                    .collect(),
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },
                }
            })
            .collect();
        let additions = group.diff.files.iter().map(|f| f.additions).sum();
        let deletions = group.diff.files.iter().map(|f| f.deletions).sum();
        let sync_label = match (group.ahead, group.behind) {
            (0, 0) => None,
            (a, 0) => Some(format!("{a} ahead")),
            (0, b) => Some(format!("{b} behind")),
            (a, b) => Some(format!("{a} ahead, {b} behind")),
        };
        let commit_block = self.commit_block(group);
        let push_block = self.push_block(group);
        let pr_block = self.pull_request_block(group);
        ChangeGroupView {
            repository_id: group.repository_id.to_string(),
            checkout_id: group.checkout_id.map(|id| id.to_string()),
            name: group.name.clone(),
            path: group.path.clone(),
            is_submodule: group.is_submodule,
            branch: group.branch.clone(),
            branch_label: group
                .branch
                .clone()
                .unwrap_or_else(|| "Detached HEAD".to_owned()),
            upstream: group.upstream.clone(),
            ahead: group.ahead,
            behind: group.behind,
            sync_label,
            expanded: !self.collapsed.contains(&key),
            files_label: count_of(
                u32::try_from(files.len()).unwrap_or(u32::MAX),
                "file changed",
                "files changed",
            ),
            files,
            additions,
            deletions,
            truncated: group.diff.truncated,
            note: group.diff.note.clone(),
            error: group.error.clone(),
            commit_message: self.messages.get(&key).cloned().unwrap_or_default(),
            commit_placeholder: "Leave empty and OpenThrottle writes it".to_owned(),
            can_commit: commit_block.is_none(),
            commit_disabled_reason: commit_block,
            can_push: push_block.is_none(),
            push_disabled_reason: push_block,
            can_open_pull_request: pr_block.is_none(),
            pull_request_disabled_reason: pr_block,
            busy: group
                .checkout_id
                .and_then(|id| self.busy.get(&id))
                .map(|a| a.busy_label().to_owned()),
            pull_request: group.pull_request.as_ref().map(|pr| PullRequestLinkView {
                url: pr.url.clone(),
                label: pr_label(&pr.url),
                number: pr.number,
            }),
            result: self.results.get(&key).cloned(),
            key,
        }
    }

    /// The repositories the chat's groups belong to, for tests and the rewind panel.
    #[must_use]
    pub fn repositories(&self) -> Vec<RepositoryId> {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .map(|g| g.repository_id)
            .collect()
    }
}

/// "Pull request opened", with Open PR and Copy link.
fn pull_request_toast(url: String) -> Toast {
    Toast::success("Pull request opened")
        .with_body(pr_label(&url))
        .with_action("Open PR", ToastAction::OpenUrl { url: url.clone() }, true)
        .with_action("Copy link", ToastAction::Copy { text: url }, false)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::ChatPullRequest;
    use ot_client::{CommittedChange, DiffHunk, DiffLine, FileDiff, GitActionError, RepoDiff};

    use super::*;
    use crate::client::FailureKind;

    fn file(path: &str) -> FileDiff {
        FileDiff {
            path: path.to_owned(),
            original_path: None,
            kind: FileChangeKind::Modified,
            binary: false,
            additions: 3,
            deletions: 1,
            hunks: vec![DiffHunk {
                old_start: 1,
                old_lines: 2,
                new_start: 1,
                new_lines: 4,
                header: "@@ -1,2 +1,4 @@".to_owned(),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Context,
                        text: "fn a() {".to_owned(),
                        no_newline_at_eof: false,
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        text: "    b();".to_owned(),
                        no_newline_at_eof: false,
                    },
                ],
            }],
            submodule: false,
        }
    }

    fn group(name: &str, files: &[&str]) -> RepoChanges {
        RepoChanges {
            repository_id: RepositoryId::new_v7(),
            checkout_id: Some(CheckoutId::new_v7()),
            path: format!("/work/{name}"),
            name: name.to_owned(),
            branch: Some("feat/x".to_owned()),
            upstream: None,
            ahead: 0,
            behind: 0,
            is_submodule: false,
            parent_checkout_id: None,
            diff: RepoDiff {
                base_ref: "abc".to_owned(),
                files: files.iter().map(|p| file(p)).collect(),
                truncated: false,
                note: None,
            },
            pull_request: None,
            error: None,
        }
    }

    fn open(chat: ChatId, groups: Vec<RepoChanges>) -> ChatChangesModel {
        let mut model = ChatChangesModel::new(Some(chat));
        model.set_online(true);
        let effects = model.update(Event::Opened);
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load: {effects:?}");
        };
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Ok(ChatChanges { groups }),
        });
        model
    }

    fn key(group: &RepoChanges) -> String {
        group
            .checkout_id
            .map(|id| id.to_string())
            .unwrap_or_default()
    }

    fn titles(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Toast(toast) => Some(toast.0.title.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn it_loads_on_open_and_after_a_turn_and_groups_each_repository() {
        let chat = ChatId::new_v7();
        let (a, b) = (
            group("apex", &["src/a.rs", "README.md"]),
            group("web", &["x.ts"]),
        );
        let mut model = open(chat, vec![a.clone(), b]);
        let view = model.view();
        assert!(view.visible);
        assert_eq!(view.groups.len(), 2);
        assert_eq!(view.summary, "3 files changed in 2 repositories");
        assert_eq!(view.files_changed, 3);
        assert_eq!((view.additions, view.deletions), (9, 3));
        assert_eq!(view.groups[0].branch_label, "feat/x");
        assert!(view.groups[0].expanded);
        // A turn ending reads them again.
        assert!(matches!(
            model.update(Event::TurnSettled).as_slice(),
            [Effect::LoadChatChanges { .. }]
        ));
        // A load from before the refresh is dropped.
        let stale = model.update(Event::Loaded {
            generation: 1,
            outcome: Ok(ChatChanges { groups: Vec::new() }),
        });
        assert!(stale.is_empty());
        assert_eq!(model.view().groups.len(), 2);
        // A chat not started yet shows nothing and loads nothing.
        let mut fresh = ChatChangesModel::new(None);
        fresh.set_online(true);
        assert!(fresh.update(Event::Opened).is_empty());
        assert!(!fresh.view().visible);
    }

    #[test]
    fn hunks_open_per_file_and_stay_data() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["src/a.rs"]);
        let k = key(&a);
        let mut model = open(chat, vec![a]);
        assert!(model.view().groups[0].files[0].hunks.is_empty());
        assert!(model.view().groups[0].files[0].has_hunks);
        model.update(Event::Input(ChangesInput::ToggleFile {
            key: k.clone(),
            path: "src/a.rs".to_owned(),
        }));
        let file = &model.view().groups[0].files[0];
        assert!(file.expanded);
        assert_eq!(file.hunks[0].header, "@@ -1,2 +1,4 @@");
        assert_eq!(file.hunks[0].lines[1].kind, DiffLineKindView::Added);
        assert_eq!(file.hunks[0].lines[1].text, "    b();");
        model.update(Event::Input(ChangesInput::ToggleGroup { key: k }));
        assert!(!model.view().groups[0].expanded);
    }

    #[test]
    fn the_base_switch_loads_again_with_that_base() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a"])]);
        let effects = model.update(Event::Input(ChangesInput::SetBase {
            base: ChangesBaseChoice::Head,
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadChatChanges {
                base: ChangesBase::Head,
                ..
            }]
        ));
        assert!(
            model
                .update(Event::Input(ChangesInput::SetBase {
                    base: ChangesBaseChoice::Head,
                }))
                .is_empty()
        );
    }

    #[test]
    fn commit_sends_the_typed_message_or_none_and_pushes_and_opens_per_group() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["a"]);
        let b = group("web", &["b"]);
        let (ka, kb) = (key(&a), key(&b));
        let (ida, idb) = (a.checkout_id.expect("id"), b.checkout_id.expect("id"));
        let mut model = open(chat, vec![a, b]);
        model.update(Event::Input(ChangesInput::SetCommitMessage {
            key: ka.clone(),
            text: "  feat: share types ".to_owned(),
        }));
        assert_eq!(
            model.update(Event::Input(ChangesInput::Commit { key: ka.clone() })),
            [Effect::CommitChat {
                chat_id: chat,
                checkout_id: ida,
                message: Some("feat: share types".to_owned())
            }]
        );
        assert_eq!(model.view().groups[0].busy.as_deref(), Some("Committing…"));
        assert!(!model.view().groups[0].can_commit);
        // The other group is blocked too while one action runs.
        assert!(
            model
                .update(Event::Input(ChangesInput::Push { key: kb.clone() }))
                .is_empty()
        );
        let mut done = RepoActionResult::new(ida, model.repositories()[0]);
        done.committed = Some(CommittedChange {
            sha: "a1b2c3d".to_owned(),
            subject: "feat: share types".to_owned(),
        });
        let effects = model.update(Event::ActionDone {
            checkout_id: ida,
            action: GroupAction::Commit,
            outcome: Ok(done),
        });
        assert_eq!(titles(&effects), ["Committed in apex"]);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChatChanges { .. }))
        );
        let view = model.view();
        assert_eq!(
            view.groups[0].result.as_ref().map(|r| r.lines.clone()),
            Some(vec!["Committed a1b2c3d: feat: share types".to_owned()])
        );
        assert_eq!(view.groups[0].commit_message, "", "the message was used");
        // An empty message lets otd write one.
        assert_eq!(
            model.update(Event::Input(ChangesInput::Commit { key: kb.clone() })),
            [Effect::CommitChat {
                chat_id: chat,
                checkout_id: idb,
                message: None
            }]
        );
        model.update(Event::ActionDone {
            checkout_id: idb,
            action: GroupAction::Commit,
            outcome: Err(ClientFailure::new(FailureKind::Other, "locked")),
        });
        assert!(model.view().groups[1].busy.is_none());
        // Push needs a branch that is ahead or has no upstream.
        assert_eq!(
            model.update(Event::Input(ChangesInput::Push { key: ka })),
            [Effect::PushChat {
                chat_id: chat,
                checkout_id: ida
            }]
        );
    }

    #[test]
    fn the_pull_request_toast_opens_and_copies_and_an_existing_one_blocks_a_second() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["a"]);
        let (ka, ida) = (key(&a), a.checkout_id.expect("id"));
        let mut model = open(chat, vec![a]);
        assert_eq!(
            model.update(Event::Input(ChangesInput::SetDraft { draft: false })),
            []
        );
        assert_eq!(
            model.update(Event::Input(ChangesInput::OpenPullRequest {
                key: ka.clone()
            })),
            [Effect::OpenChatPullRequest {
                chat_id: chat,
                checkout_id: ida,
                draft: Some(false)
            }]
        );
        let repository = model.repositories()[0];
        let mut done = RepoActionResult::new(ida, repository);
        done.pushed = true;
        done.pull_request = Some(ChatPullRequest {
            repository_id: repository,
            url: "https://github.com/o/apex/pull/12".to_owned(),
            number: Some(12),
            merged_at: None,
        });
        let effects = model.update(Event::ActionDone {
            checkout_id: ida,
            action: GroupAction::PullRequest,
            outcome: Ok(done),
        });
        let toast = effects
            .iter()
            .find_map(|e| match e {
                Effect::Toast(t) => Some(t.0.clone()),
                _ => None,
            })
            .expect("toast");
        assert_eq!(toast.title, "Pull request opened");
        assert_eq!(toast.body.as_deref(), Some("o/apex#12"));
        let labels: Vec<&str> = toast.actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Open PR", "Copy link"]);
        // The reload brings the group's own pull request.
        let mut with_pr = group("apex", &["a"]);
        with_pr.checkout_id = Some(ida);
        with_pr.repository_id = repository;
        with_pr.pull_request = Some(ChatPullRequest {
            repository_id: repository,
            url: "https://github.com/o/apex/pull/12".to_owned(),
            number: Some(12),
            merged_at: None,
        });
        let generation = model.generation;
        model.update(Event::Loaded {
            generation,
            outcome: Ok(ChatChanges {
                groups: vec![with_pr],
            }),
        });
        let view = model.view();
        let group = &view.groups[0];
        assert_eq!(
            group.pull_request.as_ref().map(|p| p.label.as_str()),
            Some("o/apex#12")
        );
        assert!(!group.can_open_pull_request);
        assert_eq!(
            group.pull_request_disabled_reason.as_deref(),
            Some("A pull request is already open")
        );
    }

    #[test]
    fn ship_all_sends_the_messages_and_reports_a_partial_failure_per_repository() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["a"]);
        let b = group("web", &["b"]);
        let (ka, ida, idb) = (
            key(&a),
            a.checkout_id.expect("id"),
            b.checkout_id.expect("id"),
        );
        let mut model = open(chat, vec![a, b]);
        model.update(Event::Input(ChangesInput::SetCommitMessage {
            key: ka,
            text: "feat: x".to_owned(),
        }));
        let effects = model.update(Event::Input(ChangesInput::ShipAll));
        assert_eq!(
            effects,
            [Effect::ShipChat {
                chat_id: chat,
                messages: BTreeMap::from([(ida, "feat: x".to_owned())]),
                draft: None
            }]
        );
        assert!(model.view().shipping);
        assert!(!model.view().can_ship_all);
        let repos = model.repositories();
        let mut ok = RepoActionResult::new(ida, repos[0]);
        ok.committed = Some(CommittedChange {
            sha: "a1b2c3d".to_owned(),
            subject: "feat: x".to_owned(),
        });
        ok.pushed = true;
        ok.pull_request = Some(ChatPullRequest {
            repository_id: repos[0],
            url: "https://github.com/o/apex/pull/1".to_owned(),
            number: Some(1),
            merged_at: None,
        });
        let mut failed = RepoActionResult::new(idb, repos[1]);
        failed.committed = Some(CommittedChange {
            sha: "e4f5a6b".to_owned(),
            subject: "chore: changes".to_owned(),
        });
        failed.error = Some(GitActionError {
            step: GitActionStep::Push,
            message: "rejected".to_owned(),
        });
        let effects = model.update(Event::ShipDone {
            outcome: Ok(vec![ok, failed]),
        });
        assert_eq!(titles(&effects), ["Shipped 1 of 2 repositories"]);
        let view = model.view();
        assert!(!view.shipping);
        assert_eq!(
            view.groups[0].result.as_ref().and_then(|r| r.error.clone()),
            None
        );
        let second = view.groups[1].result.as_ref().expect("result");
        assert_eq!(second.error.as_deref(), Some("Could not push: rejected"));
        assert_eq!(second.failed_step.as_deref(), Some("Push"));
        assert_eq!(second.lines, ["Committed e4f5a6b: chore: changes"]);
        model.update(Event::Input(ChangesInput::DismissResult {
            key: idb.to_string(),
        }));
        assert!(model.view().groups[1].result.is_none());
    }

    #[test]
    fn a_submodule_without_a_checkout_and_a_group_with_an_error_have_no_actions() {
        let chat = ChatId::new_v7();
        let mut sub = group("lib", &["a"]);
        sub.checkout_id = None;
        sub.is_submodule = true;
        let mut broken = group("broken", &[]);
        broken.error = Some("not a git repository".to_owned());
        let model = open(chat, vec![sub, broken]);
        let view = model.view();
        assert!(view.groups[0].key.starts_with("path:"));
        assert_eq!(
            view.groups[0].commit_disabled_reason.as_deref(),
            Some("This submodule is not a registered checkout")
        );
        assert_eq!(
            view.groups[1].commit_disabled_reason.as_deref(),
            Some("Git could not read this repository")
        );
        assert!(!view.can_ship_all);
    }

    #[test]
    fn offline_every_action_is_disabled() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a"])]);
        model.set_online(false);
        let view = model.view();
        assert!(view.stale);
        assert_eq!(
            view.groups[0].commit_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        assert!(model.update(Event::Opened).is_empty());
    }

    #[test]
    fn a_failed_load_keeps_what_was_shown_and_says_why() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a"])]);
        let effects = model.update(Event::Input(ChangesInput::Refresh));
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load");
        };
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Err(ClientFailure::new(FailureKind::Other, "git is busy")),
        });
        let view = model.view();
        assert_eq!(view.error.as_deref(), Some("git is busy"));
        assert_eq!(view.groups.len(), 1);
    }
}
