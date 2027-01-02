//! The fake tracker: keeps issues in memory and files nothing anywhere.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use ot_store::domain::{
    CiJob, CiJobLog, CiJobStatus, CiPipeline, CiStage, ForgeKind, HideReason, Issue, IssueActivity,
    IssueCapabilities, IssueChange, IssueComment, IssueCount, IssueCounts, IssueFilter, IssueLabel,
    IssueMilestone, IssuePermissions, IssuePriority, IssuePriorityRank, IssueSort, IssueState,
    IssueStateCategory, IssueStateFilter, IssueStateReason, IssueSummary, IssueTrackerKind,
    IssueTransition, IssueType, IssueUser, MergeMethod, NewIssue, PullRequestCapabilities,
    PullRequestCheck, PullRequestCheckState, PullRequestComment, PullRequestCommit,
    PullRequestDetail, PullRequestFile, PullRequestFilesPage, PullRequestFilter,
    PullRequestMergeability, PullRequestPart, PullRequestQuery, PullRequestRef,
    PullRequestReviewState, PullRequestReviewThread, PullRequestReviewer, PullRequestWrite,
    RepositoryPullRequest, RepositoryPullRequestState, apply_pull_request_filter,
    compare_pull_requests, pull_request_rank,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::forge::{Changes, check_write, listed, plain_reason, pull_request_capabilities};
use crate::{
    BoxFuture, ChangedIssues, IssueError, IssueTracker, PULL_REQUEST_FILES_PAGE_SIZE,
    PullRequestAskPart, PullRequestDetailSource, PullRequestPage, PullRequestPageAsk,
    PullRequestPageFailure, PullRequestPageRow, PullRequestSource, PullRequestWriter,
    checked_assignees, checked_comment_edit, checked_issue_update, checked_labels,
    checked_new_issue, comment_body, rfc3339, timestamp_ms, unsupported,
};

/// The workflow a fake Linear or Jira tracker moves issues through. A transition's id is the
/// state's name, lower-cased with spaces as dashes.
const WORKFLOW: [(&str, IssueStateCategory); 4] = [
    ("Todo", IssueStateCategory::Open),
    ("In Progress", IssueStateCategory::Started),
    ("Done", IssueStateCategory::Done),
    ("Canceled", IssueStateCategory::Cancelled),
];

/// The team key a fake Linear or Jira tracker files issues under (`FAKE-1`).
pub const FAKE_TEAM: &str = "FAKE";

/// Who the fake is signed in as: the author of every issue and comment written through it.
const FAKE_USER: &str = "fake-user";

/// Where the fake's clock starts: 2026-01-01T00:00:00Z, in Unix milliseconds.
const CLOCK_START: i64 = 1_767_225_600_000;

/// A write the fake was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FakeTrackerCall {
    Comment {
        key: String,
        body: String,
    },
    Transition {
        key: String,
        transition: String,
    },
    Create(NewIssue),
    /// A close or reopen that carried a reason or a duplicate-of key.
    TransitionWith {
        key: String,
        transition: String,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<String>,
    },
    Update {
        key: String,
        title: Option<String>,
        body: Option<String>,
    },
    UpdateComment {
        key: String,
        comment_id: String,
        body: String,
    },
    DeleteComment {
        key: String,
        comment_id: String,
    },
    HideComment {
        key: String,
        comment_id: String,
        reason: HideReason,
    },
    UnhideComment {
        key: String,
        comment_id: String,
    },
    Pin(String),
    Unpin(String),
    Delete(String),
    SetAssignees {
        key: String,
        assignees: Vec<String>,
    },
    SetLabels {
        key: String,
        labels: Vec<String>,
    },
    SetType {
        key: String,
        type_id: Option<String>,
    },
    SetMilestone {
        key: String,
        milestone_id: Option<String>,
    },
    SetPriority {
        key: String,
        priority_id: Option<String>,
    },
}

/// Every capability on, more than one assignee allowed: what the fake reports unless built
/// with [`FakeTracker::with_capabilities`].
#[must_use]
pub fn all_capabilities() -> IssueCapabilities {
    IssueCapabilities {
        edit_issue: true,
        edit_comment: true,
        delete_issue: true,
        delete_comment: true,
        pin: true,
        hide_comment: true,
        set_assignees: true,
        multiple_assignees: true,
        set_labels: true,
        close_reasons: true,
        issue_types: true,
        milestones: true,
        priority: true,
        set_priority: true,
        project: true,
        cycle: true,
        estimate: true,
        parent: true,
        activity: true,
        counts: true,
    }
}

/// The viewer may do everything: what the fake reports unless built with
/// [`FakeTracker::with_permissions`].
#[must_use]
pub fn all_permissions() -> IssuePermissions {
    IssuePermissions {
        can_update: true,
        can_delete: true,
        can_minimize: true,
        can_pin: true,
        can_set_labels: true,
        can_set_assignees: true,
    }
}

/// Keeps issues in memory. A forge kind numbers them `1`, `2`, … and moves them between open and
/// closed; Linear and Jira number them `FAKE-1`, … and move them through Todo, In Progress, Done
/// and Canceled. Every write is recorded, in order.
#[derive(Debug)]
pub struct FakeTracker {
    kind: IssueTrackerKind,
    /// Whether the tracker cannot be asked at all, as with no CLI installed.
    unreachable: bool,
    capabilities: IssueCapabilities,
    permissions: IssuePermissions,
    labels: Vec<IssueLabel>,
    users: Vec<IssueUser>,
    milestones: Vec<IssueMilestone>,
    types: Vec<IssueType>,
    priorities: Vec<IssuePriority>,
    next_comment: AtomicU64,
    /// A logical clock, in Unix milliseconds: every change ticks it a second, so the fake sorts by
    /// "created" and "updated" without a real clock. [`FakeTracker::set_clock`] moves it.
    clock: AtomicI64,
    /// Whether relabelling counts as a change in [`IssueTracker::changed_since`].
    sees_label_changes: bool,
    issues: Mutex<BTreeMap<u64, Issue>>,
    calls: Mutex<Vec<FakeTrackerCall>>,
    change_asks: Mutex<Vec<i64>>,
    pull_requests: Mutex<Vec<RepositoryPullRequest>>,
    /// The pull requests of a repository that has its own, by its lower-case path.
    repository_pull_requests: Mutex<BTreeMap<String, Vec<RepositoryPullRequest>>>,
    /// Why every page fails as a whole.
    pull_request_outage: Mutex<Option<String>>,
    /// Pages leave the checks filter to the caller, as the real forges do.
    checks_left: AtomicBool,
    /// How many pages are being asked for, and the most there have been at once.
    pages_running: AtomicUsize,
    pages_peak: AtomicUsize,
    /// Why a repository's pages fail, by its lower-case path.
    pull_request_failures: Mutex<BTreeMap<String, String>>,
    /// How long a page takes.
    pull_request_delay: Mutex<Duration>,
    /// A file that says how pages behave, read at each ask ([`FakePages`]).
    pull_request_script: Option<PathBuf>,
    /// As the script's `missing`.
    missing_parts: Mutex<BTreeMap<PullRequestPart, String>>,
    /// As [`FakePages::files`] and [`FakePages::files_fail_page`], for a test in this process.
    many_files: AtomicUsize,
    failing_files_page: AtomicUsize,
    /// How many pages of files were asked for.
    files_read: AtomicUsize,
    details_read: AtomicUsize,
    /// How often the assignable people were asked for.
    people_read: AtomicUsize,
    pull_request_asks: Mutex<Vec<PullRequestPageAsk>>,
    /// What writes to pull requests added: conversation comments, and the state of auto-merge.
    pull_request_extras: Mutex<BTreeMap<u64, PullRequestExtras>>,
    pull_request_writes: Mutex<Vec<(u64, PullRequestWrite)>>,
    /// The CI jobs a retry restarted, by the id they had.
    ci_retried: Mutex<BTreeSet<u64>>,
}

/// How a scripted fake's pull request pages, and a pull request read on its own, behave. No file
/// means as usual.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct FakePages {
    delay_ms: u64,
    /// Why every page fails as a whole.
    outage: Option<String>,
    /// Why a repository's pages fail, by its path (`owner/name`).
    failures: BTreeMap<String, String>,
    /// How many older open pull requests each repository has besides the fake's own.
    extra: u64,
    /// Who opened those, instead of `bob`.
    extra_author: Option<String>,
    /// Pull request #15 has long names and a wide description ([`widened`]).
    wide: bool,
    /// A pull request read on its own has no description, reviewers or labels.
    bare: bool,
    /// What the forge's CLI prints when it refuses a part of a pull request read on its own, by
    /// part (`{"diff": "HTTP 406: … too_large"}`).
    missing: BTreeMap<PullRequestPart, String>,
    /// How many files pull request #15 changes, instead of its two ([`many_files`]).
    files: usize,
    /// How much longer each page of files takes.
    files_delay_ms: u64,
    /// The page of files that fails, counting from 1.
    files_fail_page: Option<usize>,
    /// Logins of people an issue can be assigned to, besides the fake's own.
    people: Vec<String>,
    /// How long listing the people takes.
    people_delay_ms: u64,
    /// Why listing them fails.
    people_outage: Option<String>,
}

impl FakePages {
    fn read(path: Option<&Path>) -> Result<Self, IssueError> {
        let Some(text) = path.and_then(|path| std::fs::read_to_string(path).ok()) else {
            return Ok(Self::default());
        };
        serde_json::from_str(&text)
            .map_err(|err| IssueError::Invalid(format!("the fake forge's script: {err}")))
    }

    fn extra_pulls(&self) -> impl Iterator<Item = RepositoryPullRequest> {
        let author = self.extra_author.as_deref().unwrap_or("bob");
        (0..self.extra).map(move |n| RepositoryPullRequest {
            number: 1000 + n,
            title: format!("Older change {}", n + 1),
            state: RepositoryPullRequestState::Open,
            author: Some(author.to_owned()),
            branch: format!("older/{}", n + 1),
            base: Some("main".to_owned()),
            url: format!("https://github.com/acme/fixture/pull/{}", 1000 + n),
            created_at: Some(format!(
                "2026-10-{:02}T{:02}:00:00Z",
                28 - (n / 24) % 28,
                23 - n % 24
            )),
            ..RepositoryPullRequest::default()
        })
    }
}

/// `detail` with everything that could widen its page: names with nowhere to break, a wide table
/// and a wide code block in the description, and all three merge methods.
fn widened(detail: PullRequestDetail) -> PullRequestDetail {
    let long = "a_name_with_nowhere_to_break_".repeat(6);
    let columns = |cell: &str| {
        (1..=14).fold("|".to_owned(), |row, n| {
            format!("{row} {}{n} |", cell.replace('_', " "))
        })
    };
    let rule = "|---".repeat(14);
    let code = "let value = compute(first_argument, second_argument); ".repeat(5);
    let description = format!(
        "The start of this description stays in view.\n\nSee {long} and `{long}`.\n\n\
         {}\n{rule}|\n{}\n\n```rust\n{code}// the end of the line\n```\n\nhttps://example.com/{long}",
        columns("Column_number_"),
        columns("The_cell_"),
    );
    let named = |reference: Option<PullRequestRef>, name: String| {
        reference.map(|r| PullRequestRef { name, ..r })
    };
    let mut reviewers = detail.reviewers;
    reviewers.push(PullRequestReviewer {
        login: format!("reviewer-{}", long.replace('_', "-")),
        state: PullRequestReviewState::Requested,
    });
    let mut labels = detail.labels;
    labels.push(long.clone());
    PullRequestDetail {
        description: Some(description),
        head: named(detail.head, format!("feat/{long}")),
        base: named(detail.base, format!("release/{long}")),
        allowed_merge_methods: Some(vec![
            MergeMethod::Merge,
            MergeMethod::Squash,
            MergeMethod::Rebase,
        ]),
        reviewers,
        labels,
        ..detail
    }
}

/// `own` and made-up files up to `count`, by path as GitHub lists them: many small ones, a binary
/// one, some whose patch is too large to give, and files at the root that come late in the list.
fn many_files(mut own: Vec<PullRequestFile>, count: usize) -> Vec<PullRequestFile> {
    let file = |path: &str, additions, patch| PullRequestFile {
        path: path.to_owned(),
        additions: Some(additions),
        deletions: Some(0),
        patch,
        ..PullRequestFile::default()
    };
    own.push(file("assets/logo.png", 0, None));
    for path in ["Cargo.toml", "rustfmt.toml"] {
        let patch = format!("@@ -1,1 +1,2 @@\n # {path}\n+# one more line\n");
        own.push(file(path, 1, Some(patch)));
    }
    for n in own.len()..count {
        let path = format!("crates/part-{:02}/src/file_{n:03}.rs", n / 20);
        let patch = format!("@@ -1,2 +1,3 @@\n fn f{n}() {{\n+    // changed {n}\n }}\n");
        own.push(if n % 40 == 5 {
            file(&path, 24_000, None)
        } else {
            file(&path, 1, Some(patch))
        });
    }
    own.sort_by(|a, b| a.path.cmp(&b.path));
    for file in own.iter_mut().filter(|file| file.patch.is_none()) {
        file.patch_omitted = Some(if file.additions > Some(0) {
            "GitHub leaves out this file's diff because it is too large".to_owned()
        } else {
            "GitHub gives no diff for this file: it is binary or empty".to_owned()
        });
        file.url = Some("https://github.com/acme/fixture/pull/15/files".to_owned());
    }
    own
}

/// What the writes to a fake pull request left on it.
#[derive(Debug, Default)]
struct PullRequestExtras {
    comments: Vec<PullRequestComment>,
    reviewers: Vec<PullRequestReviewer>,
    resolved: BTreeMap<String, bool>,
    auto_merge: bool,
    /// How many times the branch was "pushed" (a comment of [`FAKE_PUSH`]): each moves the head.
    pushes: u64,
    /// A comment of [`FAKE_CONFLICT`] made the pull request conflict with its base.
    conflicting: bool,
    /// The fork pull request's waiting workflow runs were approved.
    runs_approved: bool,
}

/// A comment with exactly this text does not comment: it moves the fake pull request's head
/// commit, as a push to its branch does (for the app's outdated draft comments).
const FAKE_PUSH: &str = "/fake-push";
/// A comment of exactly this makes the fake pull request conflict with its base (a test hook).
const FAKE_CONFLICT: &str = "/fake-conflict";

impl FakeTracker {
    #[must_use]
    pub fn new(kind: IssueTrackerKind) -> Self {
        Self {
            kind,
            unreachable: false,
            capabilities: all_capabilities(),
            permissions: all_permissions(),
            labels: seed_labels(),
            users: seed_users(kind.forge().is_some()),
            milestones: seed_milestones(),
            types: seed_types(),
            priorities: seed_priorities(),
            next_comment: AtomicU64::new(1),
            clock: AtomicI64::new(CLOCK_START),
            sees_label_changes: true,
            issues: Mutex::default(),
            calls: Mutex::default(),
            change_asks: Mutex::default(),
            pull_requests: Mutex::new(seed_pull_requests()),
            repository_pull_requests: Mutex::default(),
            pull_request_outage: Mutex::default(),
            checks_left: AtomicBool::new(false),
            pages_running: AtomicUsize::new(0),
            pages_peak: AtomicUsize::new(0),
            pull_request_failures: Mutex::default(),
            pull_request_delay: Mutex::default(),
            pull_request_script: None,
            missing_parts: Mutex::default(),
            details_read: AtomicUsize::new(0),
            people_read: AtomicUsize::new(0),
            many_files: AtomicUsize::new(0),
            failing_files_page: AtomicUsize::new(0),
            files_read: AtomicUsize::new(0),
            pull_request_asks: Mutex::default(),
            pull_request_extras: Mutex::default(),
            pull_request_writes: Mutex::default(),
            ci_retried: Mutex::default(),
        }
    }

    /// A fake every call to which fails as [`IssueError::Unavailable`].
    #[must_use]
    pub fn unreachable(kind: IssueTrackerKind) -> Self {
        Self {
            unreachable: true,
            ..Self::new(kind)
        }
    }

    /// The same fake whose pull request pages follow the JSON file at `path` ([`FakePages`]), so
    /// `cargo xtask verify-app` can slow them down or fail them while the daemon runs.
    #[must_use]
    pub fn with_pull_request_script(mut self, path: impl Into<PathBuf>) -> Self {
        self.pull_request_script = Some(path.into());
        self
    }

    /// How often the assignable people were asked for.
    #[must_use]
    pub fn people_read(&self) -> usize {
        self.people_read.load(Ordering::Relaxed)
    }

    /// The same fake reporting only `capabilities`. Operations whose capability is off refuse
    /// as [`IssueError::Invalid`], and the issues it returns carry the reduced set.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: IssueCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// The same fake allowing one assignee at a time, as Linear and Jira do.
    #[must_use]
    pub fn with_one_assignee(mut self) -> Self {
        self.capabilities.multiple_assignees = false;
        self
    }

    /// The same fake with the viewer's permissions reduced to `permissions`, which the issues and
    /// comments it returns carry. The fake only reports them; it does not enforce them.
    #[must_use]
    pub fn with_permissions(mut self, permissions: IssuePermissions) -> Self {
        self.permissions = permissions;
        self
    }

    /// The same fake offering these candidates instead of the seeded ones.
    #[must_use]
    pub fn with_candidates(
        mut self,
        labels: Vec<IssueLabel>,
        users: Vec<IssueUser>,
        milestones: Vec<IssueMilestone>,
        types: Vec<IssueType>,
    ) -> Self {
        self.labels = labels;
        self.users = users;
        self.milestones = milestones;
        self.types = types;
        self
    }

    /// File `issue` directly, without recording a call; returns its key.
    pub fn seed(&self, issue: NewIssue) -> String {
        self.insert(&issue, None).key
    }

    /// File `issue` as `author`, opened at `opened_at` (Unix milliseconds), without recording a call;
    /// returns its key. The clock moves on to that time when it is behind it, so what happens to
    /// the issue next happens after it was opened.
    pub fn seed_by(&self, issue: &NewIssue, author: IssueUser, opened_at: i64) -> String {
        self.insert(issue, Some((author, opened_at))).key
    }

    /// Set the fake's clock: the next change (a new issue, a label, a close or a reopen) is made at
    /// `at` (Unix milliseconds), and each one after it a second later.
    pub fn set_clock(&self, at: i64) {
        self.clock.store(at, Ordering::Relaxed);
    }

    /// The same fake as a tracker that does not count a new label as a change: relabelling leaves
    /// an issue's updated date, and [`ChangedIssues::sees_label_changes`] is false.
    #[must_use]
    pub fn without_label_changes(mut self) -> Self {
        self.sees_label_changes = false;
        self
    }

    /// Change issue `key` directly, without recording a call or touching its history: how a test
    /// gives it a project, cycle, estimate, parent or linked pull request.
    ///
    /// # Errors
    /// [`IssueError::NotFound`] for an unknown key.
    pub fn edit(&self, key: &str, f: impl FnOnce(&mut Issue)) -> Result<(), IssueError> {
        self.with_issue(key, f)
    }

    /// The next timestamp of the fake's logical clock (RFC 3339, increasing).
    fn stamp(&self) -> String {
        rfc3339(self.clock.fetch_add(1000, Ordering::Relaxed)).unwrap_or_default()
    }

    /// Record `change` on `issue` and mark it updated now.
    fn touch(&self, issue: &mut Issue, change: Option<IssueChange>) {
        let at = self.stamp();
        if let Some(change) = change {
            issue.activity.push(IssueActivity {
                actor: Some(FAKE_USER.to_owned()),
                at: Some(at.clone()),
                change,
            });
        }
        issue.summary.updated_at = Some(at);
    }

    /// The `since` of every ask for what changed, issues and pull requests, in order.
    #[must_use]
    pub fn change_asks(&self) -> Vec<i64> {
        lock(&self.change_asks).clone()
    }

    /// Every write made so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<FakeTrackerCall> {
        lock(&self.calls).clone()
    }

    fn is_forge(&self) -> bool {
        self.kind.forge().is_some()
    }

    fn key_for(&self, number: u64) -> String {
        if self.is_forge() {
            number.to_string()
        } else {
            format!("{FAKE_TEAM}-{number}")
        }
    }

    fn number_of(&self, key: &str) -> Option<u64> {
        let key = key.trim();
        let digits = if self.is_forge() {
            key.strip_prefix('#').unwrap_or(key)
        } else {
            key.strip_prefix(FAKE_TEAM)?.strip_prefix('-')?
        };
        digits.parse().ok()
    }

    fn url_for(&self, key: &str) -> String {
        format!("https://fake.invalid/{}/issues/{key}", self.kind.as_str())
    }

    fn initial_state(&self) -> IssueState {
        if self.is_forge() {
            IssueState::open()
        } else {
            workflow_state(0)
        }
    }

    fn transitions_from(&self, state: &IssueState) -> Vec<IssueTransition> {
        if self.is_forge() {
            return IssueTransition::forge_transitions(state);
        }
        (0..WORKFLOW.len())
            .map(workflow_state)
            .filter(|to| to.name != state.name)
            .map(|to| IssueTransition {
                id: to.name.to_lowercase().replace(' ', "-"),
                name: to.name.clone(),
                to,
            })
            .collect()
    }

    /// File `issue` as `by` at a time, or as the signed-in account now.
    fn insert(&self, issue: &NewIssue, by: Option<(IssueUser, i64)>) -> IssueSummary {
        let mut issues = lock(&self.issues);
        let number = issues.keys().next_back().map_or(1, |last| last + 1);
        let key = self.key_for(number);
        let (author, opened_at) = match by {
            Some((author, at)) => {
                self.clock.fetch_max(at, Ordering::Relaxed);
                (author, rfc3339(at).unwrap_or_default())
            }
            None => (IssueUser::named(FAKE_USER), self.stamp()),
        };
        let summary = IssueSummary {
            tracker: self.kind,
            url: self.url_for(&key),
            key,
            title: issue.title.clone(),
            state: self.initial_state(),
            assignees: issue
                .assignees
                .iter()
                .cloned()
                .map(IssueUser::named)
                .collect(),
            labels: issue
                .labels
                .iter()
                .cloned()
                .map(IssueLabel::named)
                .collect(),
            updated_at: Some(opened_at.clone()),
            created_at: Some(opened_at.clone()),
            opened_by: Some(author.clone()),
            priority: None,
            project: None,
            cycle: None,
            estimate: None,
            parent: None,
        };
        let created = Issue {
            body: issue.body.clone(),
            author: Some(author.login.clone()),
            reporter: Some(author.login.clone()),
            activity: vec![IssueActivity {
                actor: Some(author.login),
                at: Some(opened_at),
                change: IssueChange::Opened,
            }],
            ..Issue::new(summary)
        };
        let summary = created.summary.clone();
        issues.insert(number, created);
        summary
    }

    fn check(&self, cancel: &CancellationToken) -> Result<(), IssueError> {
        if cancel.is_cancelled() {
            return Err(IssueError::Cancelled);
        }
        if self.unreachable {
            return Err(IssueError::Unavailable(match self.kind {
                // What the real one says.
                IssueTrackerKind::GitHub => {
                    "GitHub is not signed in: run `gh auth login`".to_owned()
                }
                other => format!("{} is not available", other.display_name()),
            }));
        }
        Ok(())
    }

    /// Fail as unsupported unless `allowed`.
    fn require(&self, allowed: bool, what: &str) -> Result<(), IssueError> {
        if allowed {
            Ok(())
        } else {
            Err(unsupported(self.kind, what))
        }
    }

    fn decorate_comment(&self, comment: &IssueComment) -> IssueComment {
        IssueComment {
            permissions: self.permissions,
            ..comment.clone()
        }
    }

    /// `issue` as a client reads it: with the fake's capabilities and permissions.
    fn present(&self, issue: &Issue) -> Issue {
        Issue {
            comments: issue
                .comments
                .iter()
                .map(|comment| self.decorate_comment(comment))
                .collect(),
            permissions: self.permissions,
            capabilities: self.capabilities,
            ..issue.clone()
        }
    }

    /// Run `f` on issue `key` and return the issue as it is afterwards.
    fn change(
        &self,
        key: &str,
        f: impl FnOnce(&mut Issue) -> Result<(), IssueError>,
    ) -> Result<Issue, IssueError> {
        self.with_issue(key, |issue| {
            f(issue)?;
            Ok(self.present(issue))
        })?
    }

    fn with_comment<T>(
        &self,
        key: &str,
        comment_id: &str,
        f: impl FnOnce(&mut IssueComment) -> T,
    ) -> Result<T, IssueError> {
        self.with_issue(key, |issue| {
            issue
                .comments
                .iter_mut()
                .find(|comment| comment.id == comment_id)
                .map(f)
                .ok_or_else(|| IssueError::NotFound(format!("comment {comment_id} on {key}")))
        })?
    }

    fn with_issue<T>(&self, key: &str, f: impl FnOnce(&mut Issue) -> T) -> Result<T, IssueError> {
        let number = self
            .number_of(key)
            .ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
        let mut issues = lock(&self.issues);
        let issue = issues
            .get_mut(&number)
            .ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
        Ok(f(issue))
    }

    fn record(&self, call: FakeTrackerCall) {
        lock(&self.calls).push(call);
    }
}

fn seed_labels() -> Vec<IssueLabel> {
    [
        ("bug", "d73a4a", "Something isn't working"),
        ("enhancement", "a2eeef", "New feature or request"),
        (
            "documentation",
            "0075ca",
            "Improvements or additions to documentation",
        ),
        ("good first issue", "7057ff", "Good for newcomers"),
    ]
    .into_iter()
    .map(|(name, color, description)| IssueLabel {
        name: name.to_owned(),
        color: Some(color.to_owned()),
        description: Some(description.to_owned()),
    })
    .collect()
}

/// A forge assigns by login; Linear and Jira by an opaque id.
fn seed_users(by_login: bool) -> Vec<IssueUser> {
    [
        ("alice", "Alice Archer"),
        ("bob", "Bob Baker"),
        ("carol", "Carol Chen"),
    ]
    .into_iter()
    .map(|(login, name)| IssueUser {
        id: if by_login {
            login.to_owned()
        } else {
            format!("user-{login}")
        },
        login: login.to_owned(),
        name: Some(name.to_owned()),
        avatar_url: Some(format!("https://fake.invalid/avatars/{login}.png")),
    })
    .collect()
}

fn seed_milestones() -> Vec<IssueMilestone> {
    [
        ("1", "v1.0", Some("2027-01-31T00:00:00Z")),
        ("2", "v1.1", None),
    ]
    .into_iter()
    .map(|(id, title, due)| IssueMilestone {
        id: id.to_owned(),
        title: title.to_owned(),
        description: Some(format!("Release {title}")),
        due_on: due.map(str::to_owned),
    })
    .collect()
}

fn seed_types() -> Vec<IssueType> {
    [
        ("bug", "Bug", "red"),
        ("feature", "Feature", "blue"),
        ("task", "Task", "yellow"),
    ]
    .into_iter()
    .map(|(id, name, color)| IssueType {
        id: id.to_owned(),
        name: name.to_owned(),
        description: Some(format!("A {}", name.to_lowercase())),
        color: Some(color.to_owned()),
    })
    .collect()
}

fn seed_priorities() -> Vec<IssuePriority> {
    [
        ("1", "Urgent", IssuePriorityRank::Urgent),
        ("2", "High", IssuePriorityRank::High),
        ("3", "Medium", IssuePriorityRank::Medium),
        ("4", "Low", IssuePriorityRank::Low),
    ]
    .into_iter()
    .map(|(id, name, rank)| IssuePriority {
        id: id.to_owned(),
        name: name.to_owned(),
        rank,
    })
    .collect()
}

fn workflow_state(index: usize) -> IssueState {
    let (name, category) = WORKFLOW[index % WORKFLOW.len()];
    IssueState {
        name: name.to_owned(),
        category,
        reason: None,
    }
}

/// A poisoned lock still holds usable data: a test that panicked mid-call is already failing.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl IssueTracker for FakeTracker {
    fn kind(&self) -> IssueTrackerKind {
        self.kind
    }

    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            let issues = lock(&self.issues);
            // Newest first within every order: the later number wins a tie.
            let mut found: Vec<(u64, &Issue)> = issues
                .iter()
                .rev()
                .map(|(number, issue)| (*number, issue))
                .filter(|(_, issue)| filter.admits(&issue.summary))
                .collect();
            let updated = |issue: &Issue| issue.summary.updated_at.clone();
            match filter.sort {
                IssueSort::Updated => found.sort_by_key(|(n, i)| Reverse((updated(i), *n))),
                IssueSort::Created => {
                    found.sort_by_key(|(n, i)| Reverse((i.summary.created_at.clone(), *n)));
                }
                IssueSort::Priority => found.sort_by_key(|(n, i)| {
                    let rank = i
                        .summary
                        .priority
                        .as_ref()
                        .map_or(IssuePriorityRank::None, |p| p.rank);
                    (rank, Reverse((updated(i), *n)))
                }),
            }
            Ok(found
                .into_iter()
                .take(filter.capped_limit())
                .map(|(_, issue)| issue.summary.clone())
                .collect())
        })
    }

    fn changed_since<'a>(
        &'a self,
        since: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ChangedIssues, IssueError>> {
        Box::pin(async move {
            lock(&self.change_asks).push(since);
            self.check(cancel)?;
            let found = lock(&self.issues)
                .values()
                .map(|issue| &issue.summary)
                .filter(|issue| {
                    let changed = issue.updated_at.as_deref().and_then(timestamp_ms);
                    changed.is_some_and(|at| at >= since)
                })
                .cloned()
                .collect();
            Ok(ChangedIssues {
                sees_label_changes: self.sees_label_changes,
                ..ChangedIssues::new(found)
            })
        })
    }

    fn signed_in_user<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            Ok(IssueUser::named(FAKE_USER))
        })
    }

    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.with_issue(key, |issue| self.present(issue))
        })
    }

    fn comment<'a>(
        &'a self,
        key: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            let body = comment_body(body)?;
            let id = format!("c{}", self.next_comment.fetch_add(1, Ordering::Relaxed));
            let comment = IssueComment {
                url: Some(format!("{}#comment-{id}", self.url_for(key.trim()))),
                id,
                author: Some(FAKE_USER.to_owned()),
                body: body.to_owned(),
                ..IssueComment::default()
            };
            self.with_issue(key, |issue| {
                issue.comments.push(comment.clone());
                self.touch(issue, None);
            })?;
            self.record(FakeTrackerCall::Comment {
                key: key.to_owned(),
                body: body.to_owned(),
            });
            Ok(self.decorate_comment(&comment))
        })
    }

    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            let state = self.with_issue(key, |issue| issue.summary.state.clone())?;
            Ok(self.transitions_from(&state))
        })
    }

    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            let state = self.with_issue(key, |issue| issue.summary.state.clone())?;
            let to = self
                .transitions_from(&state)
                .into_iter()
                .find(|candidate| candidate.id == transition)
                .ok_or_else(|| {
                    IssueError::Invalid(format!(
                        "{key} cannot make transition {transition:?} from {}",
                        state.name
                    ))
                })?
                .to;
            let summary = self.with_issue(key, |issue| {
                let change = IssueChange::StateChanged {
                    from: Some(issue.summary.state.name.clone()),
                    to: to.name.clone(),
                };
                issue.summary.state = to;
                self.touch(issue, Some(change));
                issue.summary.clone()
            })?;
            self.record(FakeTrackerCall::Transition {
                key: key.to_owned(),
                transition: transition.to_owned(),
            });
            Ok(summary)
        })
    }

    fn create<'a>(
        &'a self,
        issue: &'a NewIssue,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            let issue = checked_new_issue(issue)?;
            let summary = self.insert(&issue, None);
            self.record(FakeTrackerCall::Create(issue));
            Ok(summary)
        })
    }

    fn capabilities(&self) -> IssueCapabilities {
        self.capabilities
    }

    fn transition_with<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
        if reason.is_none() && duplicate_of.is_none() {
            return self.transition(key, transition, cancel);
        }
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.close_reasons, "close reasons")?;
            if duplicate_of.is_some() && reason != Some(IssueStateReason::Duplicate) {
                return Err(IssueError::Invalid(
                    "a duplicate-of issue needs the duplicate reason".to_owned(),
                ));
            }
            if let Some(original) = duplicate_of {
                if original.trim() == key.trim() {
                    return Err(IssueError::Invalid(
                        "an issue cannot duplicate itself".to_owned(),
                    ));
                }
                self.with_issue(original, |_| ())?;
            }
            let state = self.with_issue(key, |issue| issue.summary.state.clone())?;
            let mut to = self
                .transitions_from(&state)
                .into_iter()
                .find(|candidate| candidate.id == transition)
                .ok_or_else(|| {
                    IssueError::Invalid(format!(
                        "{key} cannot make transition {transition:?} from {}",
                        state.name
                    ))
                })?
                .to;
            if to.category.is_open() {
                return Err(IssueError::Invalid(
                    "only closing an issue takes a reason".to_owned(),
                ));
            }
            to.reason = reason;
            let summary = self.with_issue(key, |issue| {
                let change = IssueChange::StateChanged {
                    from: Some(issue.summary.state.name.clone()),
                    to: to.name.clone(),
                };
                issue.summary.state = to;
                self.touch(issue, Some(change));
                issue.summary.clone()
            })?;
            self.record(FakeTrackerCall::TransitionWith {
                key: key.to_owned(),
                transition: transition.to_owned(),
                reason,
                duplicate_of: duplicate_of.map(str::to_owned),
            });
            Ok(summary)
        })
    }

    fn labels<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueLabel>, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.set_labels, "labels")?;
            Ok(self.labels.clone())
        })
    }

    fn assignable_users<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueUser>, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.set_assignees, "assigning issues")?;
            self.people_read.fetch_add(1, Ordering::Relaxed);
            let script = FakePages::read(self.pull_request_script.as_deref())?;
            tokio::time::sleep(Duration::from_millis(script.people_delay_ms)).await;
            if let Some(why) = script.people_outage {
                return Err(IssueError::Failed(why));
            }
            let mut users = self.users.clone();
            users.extend(script.people.into_iter().map(IssueUser::named));
            Ok(users)
        })
    }

    fn milestones<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueMilestone>, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.milestones, "milestones")?;
            Ok(self.milestones.clone())
        })
    }

    fn types<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueType>, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.issue_types, "issue types")?;
            Ok(self.types.clone())
        })
    }

    fn update<'a>(
        &'a self,
        key: &'a str,
        title: Option<&'a str>,
        body: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.edit_issue, "editing issues")?;
            let (title, body) = checked_issue_update(title, body)?;
            let issue = self.change(key, |issue| {
                if let Some(title) = &title {
                    issue.summary.title.clone_from(title);
                }
                if let Some(body) = &body {
                    issue.body.clone_from(body);
                }
                Ok(())
            })?;
            self.record(FakeTrackerCall::Update {
                key: key.to_owned(),
                title,
                body,
            });
            Ok(issue)
        })
    }

    fn update_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.edit_comment, "editing comments")?;
            let body = checked_comment_edit(body)?;
            let comment = self.with_comment(key, comment_id, |comment| {
                body.clone_into(&mut comment.body);
                comment.clone()
            })?;
            self.record(FakeTrackerCall::UpdateComment {
                key: key.to_owned(),
                comment_id: comment_id.to_owned(),
                body: body.to_owned(),
            });
            Ok(self.decorate_comment(&comment))
        })
    }

    fn delete_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.delete_comment, "deleting comments")?;
            self.with_comment(key, comment_id, |_| ())?;
            self.with_issue(key, |issue| issue.comments.retain(|c| c.id != comment_id))?;
            self.record(FakeTrackerCall::DeleteComment {
                key: key.to_owned(),
                comment_id: comment_id.to_owned(),
            });
            Ok(())
        })
    }

    fn hide_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        reason: HideReason,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.hide_comment, "hiding comments")?;
            let comment = self.with_comment(key, comment_id, |comment| {
                comment.minimized = Some(reason);
                comment.clone()
            })?;
            self.record(FakeTrackerCall::HideComment {
                key: key.to_owned(),
                comment_id: comment_id.to_owned(),
                reason,
            });
            Ok(self.decorate_comment(&comment))
        })
    }

    fn unhide_comment<'a>(
        &'a self,
        key: &'a str,
        comment_id: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.hide_comment, "hiding comments")?;
            let comment = self.with_comment(key, comment_id, |comment| {
                comment.minimized = None;
                comment.clone()
            })?;
            self.record(FakeTrackerCall::UnhideComment {
                key: key.to_owned(),
                comment_id: comment_id.to_owned(),
            });
            Ok(self.decorate_comment(&comment))
        })
    }

    fn pin<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.pin, "pinning issues")?;
            let issue = self.change(key, |issue| {
                issue.pinned = true;
                Ok(())
            })?;
            self.record(FakeTrackerCall::Pin(key.to_owned()));
            Ok(issue)
        })
    }

    fn unpin<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.pin, "pinning issues")?;
            let issue = self.change(key, |issue| {
                issue.pinned = false;
                Ok(())
            })?;
            self.record(FakeTrackerCall::Unpin(key.to_owned()));
            Ok(issue)
        })
    }

    fn delete<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.delete_issue, "deleting issues")?;
            let number = self
                .number_of(key)
                .ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
            lock(&self.issues)
                .remove(&number)
                .ok_or_else(|| IssueError::NotFound(key.to_owned()))?;
            self.record(FakeTrackerCall::Delete(key.to_owned()));
            Ok(())
        })
    }

    fn set_assignees<'a>(
        &'a self,
        key: &'a str,
        assignees: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.set_assignees, "assigning issues")?;
            let mut ids = checked_assignees(assignees, self.capabilities, self.kind)?;
            // `@me` is the first seeded user, the fake's signed-in account.
            if let Some(me) = self.users.first().map(|user| user.id.clone()) {
                for id in &mut ids {
                    if id == "@me" {
                        id.clone_from(&me);
                    }
                }
                ids.dedup();
            }
            let users = ids
                .iter()
                .map(|id| {
                    self.users
                        .iter()
                        .find(|user| user.id == *id)
                        .cloned()
                        .ok_or_else(|| IssueError::Invalid(format!("{id} cannot be assigned")))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let issue = self.change(key, |issue| {
                let before = std::mem::replace(&mut issue.summary.assignees, users.clone());
                for gone in before.iter().filter(|u| !users.contains(u)) {
                    let change = IssueChange::AssigneeRemoved {
                        assignee: gone.login.clone(),
                    };
                    self.touch(issue, Some(change));
                }
                for added in users.iter().filter(|u| !before.contains(u)) {
                    let change = IssueChange::AssigneeAdded {
                        assignee: added.login.clone(),
                    };
                    self.touch(issue, Some(change));
                }
                Ok(())
            })?;
            self.record(FakeTrackerCall::SetAssignees {
                key: key.to_owned(),
                assignees: ids,
            });
            Ok(issue)
        })
    }

    fn set_labels<'a>(
        &'a self,
        key: &'a str,
        labels: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.set_labels, "setting labels")?;
            let names = checked_labels(labels);
            // A name the repository does not list is kept as a bare label.
            let set: Vec<IssueLabel> = names
                .iter()
                .map(|name| {
                    self.labels
                        .iter()
                        .find(|label| label.name == *name)
                        .cloned()
                        .unwrap_or_else(|| IssueLabel::named(name.clone()))
                })
                .collect();
            let issue = self.change(key, |issue| {
                let before = std::mem::replace(&mut issue.summary.labels, set.clone());
                let updated_at = issue.summary.updated_at.clone();
                for gone in before.iter().filter(|l| !set.contains(l)) {
                    let change = IssueChange::LabelRemoved {
                        label: gone.name.clone(),
                    };
                    self.touch(issue, Some(change));
                }
                for added in set.iter().filter(|l| !before.contains(l)) {
                    let change = IssueChange::LabelAdded {
                        label: added.name.clone(),
                    };
                    self.touch(issue, Some(change));
                }
                if !self.sees_label_changes {
                    issue.summary.updated_at = updated_at;
                }
                Ok(())
            })?;
            self.record(FakeTrackerCall::SetLabels {
                key: key.to_owned(),
                labels: names,
            });
            Ok(issue)
        })
    }

    fn set_type<'a>(
        &'a self,
        key: &'a str,
        type_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.issue_types, "issue types")?;
            let chosen = type_id
                .map(|id| {
                    self.types
                        .iter()
                        .find(|candidate| candidate.id == id)
                        .cloned()
                        .ok_or_else(|| IssueError::Invalid(format!("unknown issue type {id}")))
                })
                .transpose()?;
            let issue = self.change(key, |issue| {
                issue.issue_type = chosen;
                Ok(())
            })?;
            self.record(FakeTrackerCall::SetType {
                key: key.to_owned(),
                type_id: type_id.map(str::to_owned),
            });
            Ok(issue)
        })
    }

    fn set_milestone<'a>(
        &'a self,
        key: &'a str,
        milestone_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.milestones, "milestones")?;
            let chosen = milestone_id
                .map(|id| {
                    self.milestones
                        .iter()
                        .find(|candidate| candidate.id == id)
                        .cloned()
                        .ok_or_else(|| IssueError::Invalid(format!("unknown milestone {id}")))
                })
                .transpose()?;
            let issue = self.change(key, |issue| {
                issue.milestone = chosen;
                Ok(())
            })?;
            self.record(FakeTrackerCall::SetMilestone {
                key: key.to_owned(),
                milestone_id: milestone_id.map(str::to_owned),
            });
            Ok(issue)
        })
    }

    fn priorities<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssuePriority>, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.priority, "priorities")?;
            Ok(self.priorities.clone())
        })
    }

    fn set_priority<'a>(
        &'a self,
        key: &'a str,
        priority_id: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.set_priority, "setting priorities")?;
            let chosen = priority_id
                .map(|id| {
                    self.priorities
                        .iter()
                        .find(|candidate| candidate.id == id)
                        .cloned()
                        .ok_or_else(|| IssueError::Invalid(format!("unknown priority {id}")))
                })
                .transpose()?;
            let issue = self.change(key, |issue| {
                let name = chosen.as_ref().map_or("No priority", |p| p.name.as_str());
                let change = IssueChange::Other {
                    text: format!("set the priority to {name}"),
                };
                issue.summary.priority = chosen;
                self.touch(issue, Some(change));
                Ok(())
            })?;
            self.record(FakeTrackerCall::SetPriority {
                key: key.to_owned(),
                priority_id: priority_id.map(str::to_owned),
            });
            Ok(issue)
        })
    }

    fn counts<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(async move {
            self.check(cancel)?;
            self.require(self.capabilities.counts, "issue counts")?;
            // `@me` is the first seeded user, as in `set_assignees`.
            let me = self.users.first();
            let issues = lock(&self.issues);
            let count = |keep: &dyn Fn(&Issue) -> bool| {
                Some(IssueCount::exact(
                    issues.values().filter(|issue| keep(issue)).count() as u64,
                ))
            };
            let open = |issue: &Issue| IssueStateFilter::Open.admits(issue.summary.state.category);
            Ok(IssueCounts {
                open: count(&open),
                assigned: count(&|issue| {
                    open(issue)
                        && me
                            .is_some_and(|me| issue.summary.assignees.iter().any(|u| u.id == me.id))
                }),
                closed: count(&|issue| !open(issue)),
                all: count(&|_| true),
            })
        })
    }
}

/// The fake's pull requests: two open, a merged and a closed one, then an open one from a fork.
fn seed_pull_requests() -> Vec<RepositoryPullRequest> {
    use RepositoryPullRequestState::{Closed, Merged, Open};
    let fork = RepositoryPullRequest {
        number: 11,
        title: "Translate the README".to_owned(),
        state: Open,
        author: Some("bob".to_owned()),
        branch: "patch-1".to_owned(),
        base: Some("main".to_owned()),
        url: "https://github.com/acme/fixture/pull/11".to_owned(),
        created_at: Some("2026-12-11T09:00:00Z".to_owned()),
        from_fork: Some(true),
        opened_by: Some(IssueUser::named("bob")),
        ..RepositoryPullRequest::default()
    };
    [
        (15, "Fix the crash on launch", Open, "fix/launch-crash"),
        (
            14,
            "Add a dark mode toggle to Settings",
            Open,
            "feat/dark-mode",
        ),
        (12, "Speed up the file index", Merged, "perf/file-index"),
        (9, "Try a different parser", Closed, "spike/parser"),
    ]
    .into_iter()
    .map(|(number, title, state, branch)| RepositoryPullRequest {
        number,
        title: title.to_owned(),
        state,
        author: Some("alice".to_owned()),
        opened_by: Some(IssueUser::named("alice")),
        branch: branch.to_owned(),
        // The dark mode toggle is stacked on the crash fix: a two-layer stack to merge and rebase.
        base: Some(
            if number == 14 {
                "fix/launch-crash"
            } else {
                "main"
            }
            .to_owned(),
        ),
        url: format!("https://github.com/acme/fixture/pull/{number}"),
        created_at: Some(format!("2026-12-{number:02}T09:00:00Z")),
        from_fork: Some(false),
        draft: Some(false),
        labels: if number == 15 {
            vec!["bug".to_owned()]
        } else {
            Vec::new()
        },
        review_requested: if number == 14 {
            vec!["bob".to_owned()]
        } else {
            Vec::new()
        },
        // What a forge's listing says of review and checks, so the Pull requests page has every
        // state to draw.
        checks: match number {
            15 => Some(ot_store::domain::PullRequestChecksState::Failing),
            14 => Some(ot_store::domain::PullRequestChecksState::Pending),
            12 => Some(ot_store::domain::PullRequestChecksState::Passing),
            _ => None,
        },
        review: match number {
            15 => Some(ot_store::domain::PullRequestVerdict::ReviewRequired),
            14 => Some(ot_store::domain::PullRequestVerdict::ChangesRequested),
            12 => Some(ot_store::domain::PullRequestVerdict::Approved),
            _ => None,
        },
        ..RepositoryPullRequest::default()
    })
    .chain([fork])
    .collect()
}

impl PullRequestSource for FakeTracker {
    fn pull_requests<'a>(
        &'a self,
        query: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RepositoryPullRequest>, IssueError>> {
        Box::pin(async move {
            if self.unreachable {
                return Err(IssueError::Unavailable(
                    "GitHub is not signed in: run `gh auth login`".to_owned(),
                ));
            }
            let asked = PullRequestQuery::parse(query);
            let mut found = lock(&self.pull_requests).clone();
            if matches!(asked, PullRequestQuery::Text(_)) {
                found.retain(|pull| pull_request_rank(pull, query).is_some());
            }
            Ok(listed(found, &asked, query))
        })
    }

    fn pull_request_page<'a>(
        &'a self,
        ask: &'a PullRequestPageAsk,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestPage, IssueError>> {
        Box::pin(async move {
            lock(&self.pull_request_asks).push(ask.clone());
            let running = self.pages_running.fetch_add(1, Ordering::SeqCst) + 1;
            self.pages_peak.fetch_max(running, Ordering::SeqCst);
            let _done = Running(&self.pages_running);
            let script = FakePages::read(self.pull_request_script.as_deref())?;
            let delay = *lock(&self.pull_request_delay) + Duration::from_millis(script.delay_ms);
            if !delay.is_zero() {
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    () = cancel.cancelled() => return Err(IssueError::Cancelled),
                }
            }
            if self.unreachable {
                return Err(IssueError::Unavailable(
                    "GitHub is not signed in: run `gh auth login`".to_owned(),
                ));
            }
            let outage = lock(&self.pull_request_outage).clone();
            if let Some(why) = outage.or_else(|| script.outage.clone()) {
                return Err(IssueError::Failed(why));
            }
            let from: usize = match &ask.position {
                Some(position) => position
                    .parse()
                    .map_err(|_| IssueError::Invalid(format!("{position} is not a position")))?,
                None => 0,
            };
            self.fake_page(ask, from, &script)
        })
    }

    /// A pull request with no updated date changed last when it was opened.
    fn changed_pull_requests<'a>(
        &'a self,
        since: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RepositoryPullRequest>, IssueError>> {
        Box::pin(async move {
            lock(&self.change_asks).push(since);
            self.check(cancel)?;
            if let Some(why) = lock(&self.pull_request_outage).clone() {
                return Err(IssueError::Failed(why));
            }
            let mut pulls = lock(&self.pull_requests).clone();
            for pull in &mut pulls {
                if pull.updated_at.is_none() {
                    pull.updated_at.clone_from(&pull.created_at);
                }
            }
            let mut changes = Changes::new(since);
            changes.add(pulls)?;
            Ok(changes.finish())
        })
    }

    fn signed_in_author<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        self.signed_in_user(cancel)
    }

    fn pull_request_labels<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<Vec<IssueLabel>>, IssueError>> {
        Box::pin(crate::labels_offered(self, cancel))
    }
}

/// Counts a page as running until it is dropped.
struct Running<'a>(&'a AtomicUsize);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl FakeTracker {
    /// The page of `ask` from the `from`th row on. Every repository asked for holds the fake's
    /// pull requests, as one fake stands for them all, unless it was given its own.
    fn fake_page(
        &self,
        ask: &PullRequestPageAsk,
        from: usize,
        script: &FakePages,
    ) -> Result<PullRequestPage, IssueError> {
        let checks_left = ask.filter.checks.is_some() && self.checks_left.load(Ordering::SeqCst);
        let filter = PullRequestFilter {
            repository_ids: Vec::new(),
            checks: ask.filter.checks.filter(|_| !checks_left),
            ..ask.filter.clone()
        };
        let kept = |repository: Option<&String>| {
            let own = repository.and_then(|name| {
                lock(&self.repository_pull_requests)
                    .get(&name.to_lowercase())
                    .cloned()
            });
            let mut pulls = own.unwrap_or_else(|| lock(&self.pull_requests).clone());
            pulls.extend(script.extra_pulls());
            apply_pull_request_filter(pulls, &filter, ask.sort, ask.order)
        };
        let mut failures = Vec::new();
        let mut rows = Vec::new();
        let named = ask.repositories.iter().map(|name| Some(name.clone()));
        let repositories: Vec<_> = if ask.repositories.is_empty() {
            vec![None]
        } else {
            named.collect()
        };
        for repository in repositories {
            let failure = repository.as_ref().and_then(|name| {
                lock(&self.pull_request_failures)
                    .get(&name.to_lowercase())
                    .or_else(|| script.failures.get(name))
                    .cloned()
            });
            if let (Some(repository), Some(reason)) = (&repository, failure) {
                failures.push(PullRequestPageFailure {
                    repository: repository.clone(),
                    reason,
                });
                continue;
            }
            rows.extend(
                kept(repository.as_ref())
                    .into_iter()
                    .map(|pull| PullRequestPageRow {
                        repository: repository.clone(),
                        pull_request: pull,
                    }),
            );
        }
        rows.sort_by(|a, b| {
            compare_pull_requests(&a.pull_request, &b.pull_request, ask.sort, ask.order)
        });
        let total = rows.len();
        let end = from.saturating_add(ask.size());
        Ok(PullRequestPage {
            rows: rows.into_iter().skip(from).take(ask.size()).collect(),
            next: (end < total).then(|| end.to_string()),
            total: u64::try_from(total).ok().filter(|_| !checks_left),
            unapplied: if checks_left {
                vec![PullRequestAskPart::Checks]
            } else {
                Vec::new()
            },
            failures,
            ..PullRequestPage::default()
        })
    }

    /// Replace the pull requests every repository holds.
    pub fn set_pull_requests(&self, pull_requests: Vec<RepositoryPullRequest>) {
        *lock(&self.pull_requests) = pull_requests;
    }

    /// Add `pull` as opened by `author` at `opened_at` (Unix milliseconds). The clock moves on to
    /// that time when it is behind it, as in [`Self::seed_by`].
    pub fn open_pull_request_by(
        &self,
        pull: RepositoryPullRequest,
        author: IssueUser,
        opened_at: i64,
    ) {
        self.clock.fetch_max(opened_at, Ordering::Relaxed);
        let at = rfc3339(opened_at).ok();
        lock(&self.pull_requests).push(RepositoryPullRequest {
            author: Some(author.login.clone()),
            opened_by: Some(author),
            created_at: at.clone(),
            updated_at: at,
            ..pull
        });
    }

    /// Change pull request `number` on the fake's clock ([`Self::set_clock`]), as when a draft is
    /// marked ready, a label is added or it is closed.
    ///
    /// # Errors
    /// No such pull request.
    pub fn change_pull_request(
        &self,
        number: u64,
        change: impl FnOnce(&mut RepositoryPullRequest),
    ) -> Result<(), IssueError> {
        let mut pulls = lock(&self.pull_requests);
        let pull = pulls
            .iter_mut()
            .find(|pull| pull.number == number)
            .ok_or_else(|| IssueError::NotFound(format!("pull request #{number}")))?;
        change(pull);
        pull.updated_at = Some(self.stamp());
        Ok(())
    }

    /// Give `repository` (`owner/name`) pull requests of its own in every page that names it.
    pub fn set_repository_pull_requests(
        &self,
        repository: &str,
        pull_requests: Vec<RepositoryPullRequest>,
    ) {
        lock(&self.repository_pull_requests).insert(repository.to_lowercase(), pull_requests);
    }

    /// Make every page fail as a whole with `reason`, or work again.
    pub fn fail_pull_request_pages(&self, reason: Option<&str>) {
        *lock(&self.pull_request_outage) = reason.map(str::to_owned);
    }

    /// Leave the checks filter to the caller, as the real forges do.
    pub fn leave_checks_filter(&self) {
        self.checks_left.store(true, Ordering::SeqCst);
    }

    /// The most pages that were being asked for at the same time.
    #[must_use]
    pub fn pull_request_pages_peak(&self) -> usize {
        self.pages_peak.load(Ordering::SeqCst)
    }

    /// Make the pages of `repository` (`owner/name`) fail with `reason`, or work again. Only a
    /// page names its repository, so the `#` menu's listing does not fail.
    pub fn fail_pull_requests(&self, repository: &str, reason: Option<&str>) {
        let mut failures = lock(&self.pull_request_failures);
        match reason {
            Some(reason) => failures.insert(repository.to_lowercase(), reason.to_owned()),
            None => failures.remove(&repository.to_lowercase()),
        };
    }

    /// Refuse `part` of every pull request read on its own, as if the forge's CLI had printed
    /// `why`, or give it again.
    pub fn fail_pull_request_part(&self, part: PullRequestPart, why: Option<&str>) {
        let mut missing = lock(&self.missing_parts);
        match why {
            Some(why) => missing.insert(part, why.to_owned()),
            None => missing.remove(&part),
        };
    }

    /// How many times a pull request was read on its own.
    #[must_use]
    pub fn pull_request_details_read(&self) -> usize {
        self.details_read.load(Ordering::SeqCst)
    }

    /// Make pull request #15 change `count` files.
    pub fn set_pull_request_files(&self, count: usize) {
        self.many_files.store(count, Ordering::SeqCst);
    }

    /// Fail the page `page` of every pull request's files, counting from 1; 0 fails none.
    pub fn fail_pull_request_files_page(&self, page: usize) {
        self.failing_files_page.store(page, Ordering::SeqCst);
    }

    /// How many pages of files were asked for.
    #[must_use]
    pub fn pull_request_files_read(&self) -> usize {
        self.files_read.load(Ordering::SeqCst)
    }

    /// Pull request `number` with every file it has.
    fn whole_detail(
        &self,
        number: u64,
        script: &FakePages,
    ) -> Result<PullRequestDetail, IssueError> {
        let mut detail = self.fake_detail(number)?;
        let count = script.files.max(self.many_files.load(Ordering::SeqCst));
        if number == 15 && count > 0 {
            detail.files = many_files(detail.files, count);
        }
        Ok(detail)
    }

    /// Wait, or fail, as the script has every read of one pull request do.
    async fn scripted_read(
        &self,
        script: &FakePages,
        more_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<(), IssueError> {
        let delay = script.delay_ms + more_ms;
        if delay > 0 {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(delay)) => {}
                () = cancel.cancelled() => return Err(IssueError::Cancelled),
            }
        }
        if self.unreachable {
            return Err(IssueError::Unavailable(
                "GitHub is not signed in: run `gh auth login`".to_owned(),
            ));
        }
        match &script.outage {
            Some(why) => Err(IssueError::Failed(why.clone())),
            None => Ok(()),
        }
    }

    fn missing_now(&self, script: &FakePages) -> BTreeMap<PullRequestPart, String> {
        let mut missing = script.missing.clone();
        missing.extend(lock(&self.missing_parts).clone());
        missing
    }

    /// Make every page take `delay`.
    pub fn delay_pull_requests(&self, delay: Duration) {
        *lock(&self.pull_request_delay) = delay;
    }

    /// The pages asked for, in order.
    #[must_use]
    pub fn pull_request_asks(&self) -> Vec<PullRequestPageAsk> {
        lock(&self.pull_request_asks).clone()
    }

    /// The writes made to pull requests, in order, by number.
    #[must_use]
    pub fn pull_request_writes(&self) -> Vec<(u64, PullRequestWrite)> {
        lock(&self.pull_request_writes).clone()
    }

    fn fake_detail(&self, number: u64) -> Result<PullRequestDetail, IssueError> {
        let listed = lock(&self.pull_requests)
            .iter()
            .find(|pull| pull.number == number)
            .cloned()
            .ok_or_else(|| IssueError::NotFound(format!("pull request #{number}")))?;
        let extras = lock(&self.pull_request_extras);
        let extra = extras.get(&number);
        let patch = format!(
            "@@ -1,2 +1,3 @@\n fn main() {{\n+    // {}\n }}\n",
            listed.title
        );
        let guide = concat!(
            "@@ -3,6 +3,7 @@ Install\n",
            " Run `cargo build`.\n",
            " \n",
            "-Then start the daemon.\n",
            "+Then start the daemon with `otd`.\n",
            "+Open the app with `ot-app`.\n",
            " \n",
            " ## Notes\n",
            "@@ -20,3 +21,4 @@ Notes\n",
            " Keep it small.\n",
            " \n",
            "-Done.\n",
            "+Done.\n",
            "+Thanks.\n"
        );
        // A push to the branch touches the guide: its patch, and so its viewed mark, changes.
        let guide = if extra.is_some_and(|e| e.pushes > 0) {
            format!("{guide}+Pushed after review.\n")
                .replace("@@ -20,3 +21,4 @@", "@@ -20,3 +21,5 @@")
        } else {
            guide.to_owned()
        };
        let mut reviewers: Vec<PullRequestReviewer> = listed
            .review_requested
            .iter()
            .map(|login| PullRequestReviewer {
                login: login.clone(),
                state: PullRequestReviewState::Requested,
            })
            .collect();
        for reviewer in extra.map(|e| e.reviewers.clone()).unwrap_or_default() {
            reviewers.retain(|r| r.login != reviewer.login);
            reviewers.push(reviewer);
        }
        let resolved = |id: &str| {
            extra
                .and_then(|e| e.resolved.get(id).copied())
                .unwrap_or(false)
        };
        Ok(PullRequestDetail {
            number,
            missing: Vec::new(),
            title: listed.title.clone(),
            url: listed.url.clone(),
            state: listed.state,
            draft: listed.draft,
            base: Some(PullRequestRef {
                name: listed.base.clone().unwrap_or_else(|| "main".to_owned()),
                sha: Some("b".repeat(40)),
            }),
            head: Some(PullRequestRef {
                name: listed.branch.clone(),
                sha: Some(format!(
                    "{:040x}",
                    number + extra.map_or(0, |e| e.pushes) * 0x1_0000
                )),
            }),
            from_fork: listed.from_fork,
            author: listed.author.clone(),
            description: Some(format!(
                "Fixes the problem behind #{number}.\n\n## What changed\n\n- The launch path no longer panics\n- A test keeps it that way\n\nSee [the notes](https://example.com/notes)."
            )),
            created_at: listed.created_at.clone(),
            updated_at: Some(format!("2026-12-{:02}T18:00:00Z", number.min(28))),
            mergeability: Some(if extra.is_some_and(|e| e.conflicting) {
                PullRequestMergeability::Conflicting
            } else {
                PullRequestMergeability::Mergeable
            }),
            merge_status: extra
                .is_some_and(|e| e.auto_merge)
                .then(|| "auto-merge enabled".to_owned()),
            allowed_merge_methods: Some(vec![MergeMethod::Merge, MergeMethod::Squash]),
            auto_merge: Some(extra.is_some_and(|e| e.auto_merge)),
            // A fork's pull request has its first workflow runs held until a maintainer approves.
            awaiting_runs: Some(if listed.from_fork == Some(true) && !extra.is_some_and(|e| e.runs_approved) {
                2
            } else {
                0
            }),
            reviewers,
            labels: vec!["enhancement".to_owned(), "review".to_owned()],
            review_threads: Some(vec![PullRequestReviewThread {
                id: Some(format!("thread-{number}")),
                path: Some("src/main.rs".to_owned()),
                line: Some(2),
                resolved: Some(resolved(&format!("thread-{number}"))),
                comments: vec![PullRequestComment {
                    id: Some(format!("c{number}")),
                    author: Some("bob".to_owned()),
                    body: "Why does this need a comment? The function is obvious.".to_owned(),
                    created_at: Some("2026-12-10T11:00:00Z".to_owned()),
                }],
            }]),
            comments: extra.map(|e| e.comments.clone()).unwrap_or_default(),
            checks: Some(vec![
                PullRequestCheck {
                    name: "build (ubuntu-latest)".to_owned(),
                    state: PullRequestCheckState::Passed,
                    url: Some(format!("{}/checks/1", listed.url)),
                },
                PullRequestCheck {
                    name: "clippy".to_owned(),
                    state: PullRequestCheckState::Failed,
                    url: Some(format!("{}/checks/2", listed.url)),
                },
                PullRequestCheck {
                    name: "nextest".to_owned(),
                    state: PullRequestCheckState::Running,
                    url: None,
                },
            ]),
            commits: vec![
                PullRequestCommit {
                    sha: format!("{number:07x}a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e"),
                    headline: "fix: stop panicking on launch".to_owned(),
                    body: "It stopped unwrapping the config.\n\nCo-authored-by: Claude <noreply@anthropic.com>\nCo-authored-by: Ada Lovelace <ada@example.com>\n🤖 Generated with Claude Code\nPlan-Id: 01a2a1b0-0000-4000-8000-000000000001\nTask-Id: 01a2a1b0-0000-4000-8000-000000000002".to_owned(),
                    author: listed.author.clone(),
                },
                PullRequestCommit {
                    sha: format!("{number:07x}f6e5d4c3b2a1f6e5d4c3b2a1f6e5d4c3b"),
                    headline: "test: keep it from coming back".to_owned(),
                    body: "Co-authored-by: Claude <noreply@anthropic.com>\nPlan-Id: 01a2a1b0-0000-4000-8000-000000000001".to_owned(),
                    author: listed.author.clone(),
                },
            ],
            changed_files: None,
            files_left_out: None,
            files: vec![
                PullRequestFile {
                    path: "src/main.rs".to_owned(),
                    additions: Some(1),
                    deletions: Some(0),
                    patch: Some(patch),
                    ..PullRequestFile::default()
                },
                PullRequestFile {
                    path: "docs/guide.md".to_owned(),
                    additions: Some(3),
                    deletions: Some(2),
                    patch: Some(guide),
                    ..PullRequestFile::default()
                },
            ],
        })
    }
}

impl PullRequestDetailSource for FakeTracker {
    fn pull_request_detail<'a>(
        &'a self,
        number: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestDetail, IssueError>> {
        Box::pin(async move {
            let script = FakePages::read(self.pull_request_script.as_deref())?;
            self.details_read.fetch_add(1, Ordering::SeqCst);
            self.scripted_read(&script, 0, cancel).await?;
            let mut detail = self.whole_detail(number, &script)?;
            detail.changed_files = u32::try_from(detail.files.len()).ok();
            detail.files.clear();
            if script.bare {
                detail.description = None;
                detail.reviewers.clear();
                detail.labels.clear();
            }
            if script.wide && number == 15 {
                detail = widened(detail);
            }
            let forge = self.kind.forge().unwrap_or(ForgeKind::GitHub);
            for (part, why) in self.missing_now(&script) {
                if !matches!(part, PullRequestPart::Diff | PullRequestPart::Files) {
                    detail.mark_missing(part, plain_reason(forge, part, &IssueError::Failed(why)));
                }
            }
            Ok(detail)
        })
    }

    /// Pages of [`PULL_REQUEST_FILES_PAGE_SIZE`]; a cursor is `page:head commit`.
    fn pull_request_files<'a>(
        &'a self,
        number: u64,
        cursor: Option<&'a str>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestFilesPage, IssueError>> {
        Box::pin(async move {
            let script = FakePages::read(self.pull_request_script.as_deref())?;
            self.files_read.fetch_add(1, Ordering::SeqCst);
            self.scripted_read(&script, script.files_delay_ms, cancel)
                .await?;
            let detail = self.whole_detail(number, &script)?;
            let head = detail.head.and_then(|head| head.sha).unwrap_or_default();
            let (page, of) = match cursor {
                None => (1, head.as_str()),
                Some(cursor) => cursor
                    .split_once(':')
                    .and_then(|(page, of)| Some((page.parse::<usize>().ok()?, of)))
                    .filter(|(page, _)| *page > 1)
                    .ok_or_else(|| IssueError::Invalid(format!("no such page: {cursor}")))?,
            };
            let forge = self.kind.forge().unwrap_or(ForgeKind::GitHub);
            let missing = self.missing_now(&script);
            let why = |part: PullRequestPart| {
                missing
                    .get(&part)
                    .map(|why| plain_reason(forge, part, &IssueError::Failed(why.clone())))
            };
            if let Some(why) = why(PullRequestPart::Files) {
                return Err(IssueError::Failed(why));
            }
            let failing = [
                script.files_fail_page.unwrap_or(0),
                self.failing_files_page.load(Ordering::SeqCst),
            ];
            if failing.contains(&page) {
                return Err(IssueError::Failed(plain_reason(
                    forge,
                    PullRequestPart::Files,
                    &IssueError::Failed("HTTP 502: Bad Gateway".to_owned()),
                )));
            }
            let restarted = of != head;
            let page = if restarted { 1 } else { page };
            let diff_missing = why(PullRequestPart::Diff);
            let total = detail.files.len();
            let mut files: Vec<PullRequestFile> = detail
                .files
                .into_iter()
                .skip((page - 1) * PULL_REQUEST_FILES_PAGE_SIZE)
                .take(PULL_REQUEST_FILES_PAGE_SIZE)
                .collect();
            if diff_missing.is_some() {
                for file in &mut files {
                    file.patch = None;
                }
            }
            Ok(PullRequestFilesPage {
                files,
                next: (page * PULL_REQUEST_FILES_PAGE_SIZE < total)
                    .then(|| format!("{}:{head}", page + 1)),
                total: u32::try_from(total).ok(),
                head_sha: Some(head),
                restarted,
                diff_missing,
                incomplete: None,
            })
        })
    }
}

/// The fake pipeline's jobs: id, stage, name, status, seconds.
const FAKE_JOBS: [(u64, &str, &str, CiJobStatus, Option<u64>); 6] = [
    (900, "build", "compile", CiJobStatus::Passed, Some(94)),
    (901, "test", "unit", CiJobStatus::Failed, Some(41)),
    (902, "test", "lint", CiJobStatus::Passed, Some(12)),
    (903, "test", "integration", CiJobStatus::Running, Some(37)),
    (904, "test", "e2e", CiJobStatus::Cancelled, Some(5)),
    (905, "deploy", "review-app", CiJobStatus::Manual, None),
];

/// How many lines a fake job's log has once it is done.
const FAKE_LOG_LINES: usize = 4000;

impl FakeTracker {
    fn fake_job(&self, id: u64) -> Option<CiJob> {
        let retried = lock(&self.ci_retried).contains(&id);
        FAKE_JOBS
            .iter()
            .find(|job| job.0 == id)
            .map(|&(id, _, name, status, secs)| CiJob {
                // A retry makes a new job, which is running.
                id: if retried { id + 100 } else { id }.to_string(),
                name: name.to_owned(),
                status: if retried {
                    CiJobStatus::Running
                } else {
                    status
                },
                duration_secs: if retried { None } else { secs },
                url: Some(format!("https://gitlab.com/acme/app/-/jobs/{id}")),
            })
    }
}

impl PullRequestWriter for FakeTracker {
    fn capabilities(&self) -> PullRequestCapabilities {
        pull_request_capabilities(ot_store::domain::ForgeKind::GitHub)
    }

    fn ci_pipeline<'a>(
        &'a self,
        _number: u64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<CiPipeline>, IssueError>> {
        Box::pin(async move {
            let mut stages: Vec<CiStage> = Vec::new();
            for &(id, stage, ..) in &FAKE_JOBS {
                let Some(job) = self.fake_job(id) else {
                    continue;
                };
                match stages.iter_mut().find(|s| s.name == stage) {
                    Some(existing) => existing.jobs.push(job),
                    None => stages.push(CiStage {
                        name: stage.to_owned(),
                        jobs: vec![job],
                    }),
                }
            }
            Ok(Some(CiPipeline {
                url: Some("https://gitlab.com/acme/app/-/pipelines/501".to_owned()),
                stages,
            }))
        })
    }

    fn ci_job_log<'a>(
        &'a self,
        job_id: &'a str,
        tail_bytes: usize,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CiJobLog, IssueError>> {
        Box::pin(async move {
            let id: u64 = job_id
                .parse()
                .map_err(|_| IssueError::Invalid(format!("`{job_id}` is not a CI job id")))?;
            let job = self
                .fake_job(id)
                .or_else(|| self.fake_job(id.saturating_sub(100)))
                .ok_or_else(|| IssueError::NotFound(format!("CI job {job_id}")))?;
            let mut text = String::new();
            for line in 1..=FAKE_LOG_LINES {
                text.push_str(&format!("$ step {line} of {FAKE_LOG_LINES}: ok\n"));
            }
            if job.status == CiJobStatus::Failed {
                text.push_str(
                    "error: test `parses_the_header` failed\nERROR: Job failed: exit code 1\n",
                );
            }
            let truncated = text.len() > tail_bytes;
            if truncated {
                let mut from = text.len() - tail_bytes;
                while !text.is_char_boundary(from) {
                    from += 1;
                }
                text.drain(..from);
                if let Some(newline) = text.find('\n') {
                    text.drain(..=newline);
                }
            }
            Ok(CiJobLog {
                job_id: job_id.to_owned(),
                text: text.trim_end().to_owned(),
                truncated,
                active: job.status.is_active(),
            })
        })
    }

    fn retry_ci_job<'a>(
        &'a self,
        job_id: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CiJob, IssueError>> {
        Box::pin(async move {
            let id: u64 = job_id
                .parse()
                .map_err(|_| IssueError::Invalid(format!("`{job_id}` is not a CI job id")))?;
            let job = self
                .fake_job(id)
                .ok_or_else(|| IssueError::NotFound(format!("CI job {job_id}")))?;
            if !job.status.can_retry() {
                return Err(IssueError::Invalid(
                    "only a failed or cancelled job can be retried".to_owned(),
                ));
            }
            lock(&self.ci_retried).insert(id);
            self.fake_job(id)
                .ok_or_else(|| IssueError::NotFound(format!("CI job {job_id}")))
        })
    }

    fn revert_pull_request<'a>(
        &'a self,
        number: u64,
        title: &'a str,
        _body: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ot_store::domain::RevertedPullRequest, IssueError>> {
        Box::pin(async move {
            if self.unreachable {
                return Err(IssueError::Unavailable(
                    "GitHub is not signed in: run `gh auth login`".to_owned(),
                ));
            }
            let mut pulls = lock(&self.pull_requests);
            let merged = pulls
                .iter()
                .find(|pull| pull.number == number)
                .ok_or_else(|| IssueError::NotFound(format!("pull request #{number}")))?;
            if merged.state != RepositoryPullRequestState::Merged {
                return Err(IssueError::Invalid(
                    "only a merged pull request can be reverted".to_owned(),
                ));
            }
            let made = pulls.iter().map(|pull| pull.number).max().unwrap_or(0) + 1;
            let url = format!("https://github.com/acme/fixture/pull/{made}");
            pulls.push(RepositoryPullRequest {
                number: made,
                title: title.to_owned(),
                state: RepositoryPullRequestState::Open,
                author: Some("me".to_owned()),
                opened_by: Some(IssueUser::named(FAKE_USER)),
                branch: format!("revert-{number}"),
                base: Some("main".to_owned()),
                url: url.clone(),
                created_at: Some("2026-12-23T09:00:00Z".to_owned()),
                draft: Some(false),
                ..RepositoryPullRequest::default()
            });
            Ok(ot_store::domain::RevertedPullRequest { number: made, url })
        })
    }

    fn write_pull_request<'a>(
        &'a self,
        number: u64,
        write: &'a PullRequestWrite,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>> {
        Box::pin(async move {
            if self.unreachable {
                return Err(IssueError::Unavailable(
                    "GitHub is not signed in: run `gh auth login`".to_owned(),
                ));
            }
            check_write(
                &PullRequestWriter::capabilities(self),
                ot_store::domain::ForgeKind::GitHub,
                write,
            )?;
            self.fake_detail(number)?;
            let set_state = |state| {
                if let Some(pull) = lock(&self.pull_requests)
                    .iter_mut()
                    .find(|pull| pull.number == number)
                {
                    pull.state = state;
                }
            };
            let mut extras = lock(&self.pull_request_extras);
            let extra = extras.entry(number).or_default();
            let comment = |body: &str| PullRequestComment {
                id: None,
                author: Some("me".to_owned()),
                body: body.to_owned(),
                created_at: None,
            };
            match write {
                PullRequestWrite::Comment { body } if body == FAKE_PUSH => extra.pushes += 1,
                PullRequestWrite::Comment { body } if body == FAKE_CONFLICT => {
                    extra.conflicting = true;
                }
                PullRequestWrite::Comment { body } => extra.comments.push(comment(body)),
                PullRequestWrite::Review(review) => {
                    if !review.body.trim().is_empty() {
                        extra.comments.push(comment(&review.body));
                    }
                    extra.reviewers.push(PullRequestReviewer {
                        login: "me".to_owned(),
                        state: match review.verdict {
                            ot_store::domain::ReviewVerdict::Approve => {
                                PullRequestReviewState::Approved
                            }
                            ot_store::domain::ReviewVerdict::RequestChanges => {
                                PullRequestReviewState::ChangesRequested
                            }
                            ot_store::domain::ReviewVerdict::Comment => {
                                PullRequestReviewState::Commented
                            }
                        },
                    });
                }
                PullRequestWrite::ReplyToThread { body, .. } => extra.comments.push(comment(body)),
                PullRequestWrite::ResolveThread { thread_id } => {
                    extra.resolved.insert(thread_id.clone(), true);
                }
                PullRequestWrite::UnresolveThread { thread_id } => {
                    extra.resolved.insert(thread_id.clone(), false);
                }
                PullRequestWrite::Merge(_) => set_state(RepositoryPullRequestState::Merged),
                PullRequestWrite::EnableAutoMerge(_) => extra.auto_merge = true,
                PullRequestWrite::DisableAutoMerge => extra.auto_merge = false,
                PullRequestWrite::Close => set_state(RepositoryPullRequestState::Closed),
                PullRequestWrite::Reopen => set_state(RepositoryPullRequestState::Open),
                PullRequestWrite::ApproveWorkflowRuns { .. } => extra.runs_approved = true,
            }
            drop(extras);
            lock(&self.pull_request_writes).push((number, write.clone()));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_store::domain::IssueStateFilter;

    use super::*;

    fn new(title: &str, labels: &[&str]) -> NewIssue {
        NewIssue {
            title: title.to_owned(),
            labels: labels.iter().map(|&l| l.to_owned()).collect(),
            ..NewIssue::default()
        }
    }

    #[tokio::test]
    async fn pull_requests_page_with_an_old_open_one_fail_and_wait() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        // The oldest is open, under 150 newer ones of which every other is closed.
        fake.set_pull_requests(
            (1..=151)
                .map(|number| RepositoryPullRequest {
                    number,
                    created_at: Some(format!(
                        "2026-01-01T00:{:02}:{:02}Z",
                        number / 60,
                        number % 60
                    )),
                    state: if number % 2 == 1 {
                        RepositoryPullRequestState::Open
                    } else {
                        RepositoryPullRequestState::Closed
                    },
                    ..RepositoryPullRequest::default()
                })
                .collect(),
        );
        fake.fail_pull_requests("Acme/Down", Some("HTTP 502"));
        let mut ask = PullRequestPageAsk {
            repositories: vec!["acme/up".to_owned(), "acme/down".to_owned()],
            ..PullRequestPageAsk::default()
        };
        let first = fake.pull_request_page(&ask, &cancel).await?;
        assert_eq!((first.rows.len(), first.total), (50, Some(76)));
        assert_eq!(first.failures[0].repository, "acme/down");
        assert_eq!(first.failures[0].reason, "HTTP 502");
        ask.position = first.next;
        let last = fake.pull_request_page(&ask, &cancel).await?;
        assert_eq!((last.rows.len(), &last.next), (26, &None));
        assert_eq!(last.rows[25].pull_request.number, 1);

        fake.fail_pull_requests("acme/down", None);
        let both = fake.pull_request_page(&ask, &cancel).await?;
        assert_eq!((both.total, both.failures.len()), (Some(152), 0));
        assert_eq!(fake.pull_request_asks().len(), 3);

        fake.delay_pull_requests(Duration::from_secs(3600));
        cancel.cancel();
        let waiting = fake.pull_request_page(&ask, &cancel).await;
        assert!(matches!(waiting, Err(IssueError::Cancelled)));
        Ok(())
    }

    #[tokio::test]
    async fn a_draft_marked_ready_comes_again_and_a_closed_one_does_not() -> Result<(), IssueError>
    {
        const OPENED: i64 = 1_798_700_000_000;
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        let pull = |number, draft| RepositoryPullRequest {
            number,
            draft: Some(draft),
            ..RepositoryPullRequest::default()
        };
        let me = fake.signed_in_author(&cancel).await?;
        fake.open_pull_request_by(pull(21, false), IssueUser::named("mallory"), OPENED + 5_000);
        fake.open_pull_request_by(pull(20, true), me.clone(), OPENED);
        // Oldest opened first, and none of those the fake starts with.
        let found = fake.changed_pull_requests(OPENED, &cancel).await?;
        let rows: Vec<_> = found.iter().map(|p| (p.number, p.draft)).collect();
        assert_eq!(rows, [(20, Some(true)), (21, Some(false))]);
        assert_eq!(found[0].opened_by, Some(me));
        assert_eq!(found[0].from_fork, None);

        let since = OPENED + 60_000;
        assert!(fake.changed_pull_requests(since, &cancel).await?.is_empty());
        fake.set_clock(since);
        fake.change_pull_request(20, |pull| pull.draft = Some(false))?;
        let found = fake.changed_pull_requests(since, &cancel).await?;
        let rows: Vec<_> = found.iter().map(|p| (p.number, p.draft)).collect();
        assert_eq!(rows, [(20, Some(false))]);
        fake.change_pull_request(20, |pull| pull.state = RepositoryPullRequestState::Closed)?;
        assert!(fake.changed_pull_requests(since, &cancel).await?.is_empty());

        fake.fail_pull_request_pages(Some("HTTP 502"));
        let failed = fake.changed_pull_requests(since, &cancel).await;
        assert!(matches!(failed, Err(IssueError::Failed(why)) if why == "HTTP 502"));
        Ok(())
    }

    #[tokio::test]
    async fn files_come_by_the_page_and_a_script_fails_one() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        fake.set_pull_request_files(250);
        let detail = fake.pull_request_detail(15, &cancel).await?;
        assert_eq!((detail.files.len(), detail.changed_files), (0, Some(250)));
        let first = fake.pull_request_files(15, None, &cancel).await?;
        let omitted = first
            .files
            .iter()
            .filter(|file| file.patch_omitted.is_some() && file.url.is_some())
            .count();
        assert_eq!((first.files.len(), first.total), (100, Some(250)));
        assert!(omitted > 1);

        fake.fail_pull_request_files_page(2);
        let refused = fake
            .pull_request_files(15, first.next.as_deref(), &cancel)
            .await;
        assert!(matches!(refused, Err(IssueError::Failed(_))));
        fake.fail_pull_request_files_page(0);

        // The head moves: the cursor of the old one gives the new first page.
        let push = PullRequestWrite::Comment {
            body: FAKE_PUSH.to_owned(),
        };
        fake.write_pull_request(15, &push, &cancel).await?;
        let moved = fake
            .pull_request_files(15, first.next.as_deref(), &cancel)
            .await?;
        assert!(moved.restarted && moved.head_sha != first.head_sha);
        assert_eq!(moved.files[0].path, first.files[0].path);
        let second = fake
            .pull_request_files(15, moved.next.as_deref(), &cancel)
            .await?;
        assert!(!second.restarted && second.files[0].path != first.files[0].path);
        Ok(())
    }

    #[tokio::test]
    async fn a_script_fails_and_fills_the_pages_as_it_changes() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("pages.json");
        let fake = FakeTracker::new(IssueTrackerKind::GitHub).with_pull_request_script(&file);
        let ask = PullRequestPageAsk {
            repositories: vec!["acme/up".to_owned(), "acme/down".to_owned()],
            ..PullRequestPageAsk::default()
        };
        let usual = fake.pull_request_page(&ask, &cancel).await?;
        assert_eq!((usual.total, usual.failures.len()), (Some(6), 0));

        std::fs::write(
            &file,
            r#"{"delayMs":1,"extra":60,"failures":{"acme/down":"HTTP 502"}}"#,
        )
        .expect("written");
        let some = fake.pull_request_page(&ask, &cancel).await?;
        assert_eq!((some.total, some.failures.len()), (Some(63), 1));
        assert!(some.next.is_some());

        std::fs::write(&file, r#"{"outage":"HTTP 504"}"#).expect("written");
        let none = fake.pull_request_page(&ask, &cancel).await;
        assert!(matches!(none, Err(IssueError::Failed(why)) if why == "HTTP 504"));
        Ok(())
    }

    #[tokio::test]
    async fn forge_fake_lists_comments_and_closes() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        let first = fake.seed(new("First", &["bug"]));
        let created = fake.create(&new("Second", &[]), &cancel).await?;
        assert_eq!((first.as_str(), created.key.as_str()), ("1", "2"));

        let listed = fake.list(&IssueFilter::default(), &cancel).await?;
        let keys: Vec<_> = listed.iter().map(|issue| issue.key.as_str()).collect();
        assert_eq!(keys, ["2", "1"]);
        let bugs = IssueFilter {
            labels: vec!["bug".to_owned()],
            ..IssueFilter::default()
        };
        assert_eq!(fake.list(&bugs, &cancel).await?.len(), 1);

        fake.comment("#1", "Seen it", &cancel).await?;
        assert_eq!(fake.get("1", &cancel).await?.comments.len(), 1);

        let moves = fake.transitions("1", &cancel).await?;
        assert_eq!(moves, vec![IssueTransition::close()]);
        let closed = fake.transition("1", "close", &cancel).await?;
        assert_eq!(closed.state, IssueState::closed());
        assert_eq!(fake.list(&IssueFilter::default(), &cancel).await?.len(), 1);
        let closed_only = IssueFilter {
            state: IssueStateFilter::Closed,
            ..IssueFilter::default()
        };
        assert_eq!(fake.list(&closed_only, &cancel).await?.len(), 1);
        assert!(matches!(
            fake.transition("1", "close", &cancel).await,
            Err(IssueError::Invalid(_))
        ));

        assert_eq!(
            fake.calls(),
            vec![
                FakeTrackerCall::Create(new("Second", &[])),
                FakeTrackerCall::Comment {
                    key: "#1".to_owned(),
                    body: "Seen it".to_owned()
                },
                FakeTrackerCall::Transition {
                    key: "1".to_owned(),
                    transition: "close".to_owned()
                },
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn service_fake_moves_through_a_workflow() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::Linear);
        let key = fake.seed(new("Plan it", &[]));
        assert_eq!(key, "FAKE-1");
        let moves = fake.transitions(&key, &cancel).await?;
        let names: Vec<_> = moves.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["In Progress", "Done", "Canceled"]);
        let started = fake.transition(&key, "in-progress", &cancel).await?;
        assert_eq!(started.state.category, IssueStateCategory::Started);
        assert!(IssueFilter::default().admits(&started));
        assert!(matches!(
            fake.get("ENG-1", &cancel).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn candidates_are_seeded() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        let labels = fake.labels(&cancel).await?;
        assert!(
            labels
                .iter()
                .all(|l| l.color.is_some() && l.description.is_some())
        );
        let users = fake.assignable_users(&cancel).await?;
        assert!(
            users
                .iter()
                .all(|u| u.name.is_some() && u.avatar_url.is_some())
        );
        assert!(!fake.milestones(&cancel).await?.is_empty());
        assert!(!fake.types(&cancel).await?.is_empty());
        let linear = FakeTracker::new(IssueTrackerKind::Linear);
        assert_eq!(linear.assignable_users(&cancel).await?[0].id, "user-alice");
        Ok(())
    }

    #[tokio::test]
    async fn edits_comments_and_pins_round_trip() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        let key = fake.seed(new("Old", &[]));
        assert_eq!(IssueTracker::capabilities(&fake), all_capabilities());
        let got = fake.get(&key, &cancel).await?;
        assert_eq!(got.permissions, all_permissions());
        assert_eq!(got.capabilities, all_capabilities());

        let edited = fake
            .update(&key, Some(" New "), Some("text"), &cancel)
            .await?;
        assert_eq!(
            (edited.summary.title.as_str(), edited.body.as_str()),
            ("New", "text")
        );
        assert!(fake.update(&key, None, None, &cancel).await.is_err());
        assert!(fake.update(&key, None, Some(" "), &cancel).await.is_err());

        let first = fake.comment(&key, "one", &cancel).await?;
        let second = fake.comment(&key, "two", &cancel).await?;
        assert_ne!(first.id, second.id);
        assert!(
            first
                .url
                .as_deref()
                .is_some_and(|u| u.ends_with(&format!("#comment-{}", first.id)))
        );
        assert_eq!(fake.get(&key, &cancel).await?.comments[0].id, first.id);

        let changed = fake.update_comment(&key, &first.id, "uno", &cancel).await?;
        assert_eq!(changed.body, "uno");
        assert!(
            fake.update_comment(&key, &first.id, " ", &cancel)
                .await
                .is_err()
        );
        assert!(matches!(
            fake.update_comment(&key, "nope", "x", &cancel).await,
            Err(IssueError::NotFound(_))
        ));

        let hidden = fake
            .hide_comment(&key, &first.id, HideReason::Spam, &cancel)
            .await?;
        assert_eq!(hidden.minimized, Some(HideReason::Spam));
        assert_eq!(
            fake.get(&key, &cancel).await?.comments[0].minimized,
            Some(HideReason::Spam)
        );
        let shown = fake.unhide_comment(&key, &first.id, &cancel).await?;
        assert_eq!(shown.minimized, None);

        fake.delete_comment(&key, &second.id, &cancel).await?;
        assert_eq!(fake.get(&key, &cancel).await?.comments.len(), 1);

        assert!(fake.pin(&key, &cancel).await?.pinned);
        assert!(!fake.unpin(&key, &cancel).await?.pinned);

        fake.delete(&key, &cancel).await?;
        assert!(matches!(
            fake.get(&key, &cancel).await,
            Err(IssueError::NotFound(_))
        ));
        assert!(matches!(
            fake.delete(&key, &cancel).await,
            Err(IssueError::NotFound(_))
        ));
        assert!(fake.calls().contains(&FakeTrackerCall::Pin(key.clone())));
        Ok(())
    }

    #[tokio::test]
    async fn sets_assignees_labels_type_and_milestone() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        let key = fake.seed(new("x", &[]));
        let ids = ["alice".to_owned(), "bob".to_owned(), "alice".to_owned()];
        let issue = fake.set_assignees(&key, &ids, &cancel).await?;
        let logins: Vec<_> = issue
            .summary
            .assignees
            .iter()
            .map(|u| u.login.as_str())
            .collect();
        assert_eq!(logins, ["alice", "bob"]);
        assert!(issue.summary.assignees[0].avatar_url.is_some());
        assert!(
            fake.set_assignees(&key, &["zed".to_owned()], &cancel)
                .await
                .is_err()
        );
        assert!(
            fake.set_assignees(&key, &[], &cancel)
                .await?
                .summary
                .assignees
                .is_empty()
        );

        let issue = fake
            .set_labels(&key, &["bug".to_owned(), "custom".to_owned()], &cancel)
            .await?;
        assert_eq!(issue.summary.labels[0].color.as_deref(), Some("d73a4a"));
        assert_eq!(issue.summary.labels[1], IssueLabel::named("custom"));

        let issue = fake.set_type(&key, Some("bug"), &cancel).await?;
        assert_eq!(issue.issue_type.map(|t| t.name), Some("Bug".to_owned()));
        assert!(fake.set_type(&key, Some("nope"), &cancel).await.is_err());
        assert!(
            fake.set_type(&key, None, &cancel)
                .await?
                .issue_type
                .is_none()
        );

        let issue = fake.set_milestone(&key, Some("1"), &cancel).await?;
        assert_eq!(issue.milestone.map(|m| m.title), Some("v1.0".to_owned()));
        assert!(fake.set_milestone(&key, Some("9"), &cancel).await.is_err());
        assert!(
            fake.set_milestone(&key, None, &cancel)
                .await?
                .milestone
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn close_reasons_and_duplicates() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        let a = fake.seed(new("a", &[]));
        let b = fake.seed(new("b", &[]));
        let closed = fake
            .transition_with(
                &a,
                "close",
                Some(IssueStateReason::NotPlanned),
                None,
                &cancel,
            )
            .await?;
        assert_eq!(closed.state.reason, Some(IssueStateReason::NotPlanned));
        // Reopening clears it.
        let open = fake
            .transition_with(&a, "reopen", None, None, &cancel)
            .await?;
        assert_eq!(open.state.reason, None);
        assert!(
            fake.transition_with(
                &a,
                "reopen",
                Some(IssueStateReason::Completed),
                None,
                &cancel
            )
            .await
            .is_err()
        );
        let dup = fake
            .transition_with(
                &a,
                "close",
                Some(IssueStateReason::Duplicate),
                Some(&b),
                &cancel,
            )
            .await?;
        assert_eq!(dup.state.reason, Some(IssueStateReason::Duplicate));
        assert!(
            fake.transition_with(
                &b,
                "close",
                Some(IssueStateReason::Duplicate),
                Some(&b),
                &cancel
            )
            .await
            .is_err()
        );
        assert!(
            fake.transition_with(
                &b,
                "close",
                Some(IssueStateReason::Completed),
                Some(&a),
                &cancel
            )
            .await
            .is_err()
        );
        assert!(
            fake.transition_with(
                &b,
                "close",
                Some(IssueStateReason::Duplicate),
                Some("99"),
                &cancel
            )
            .await
            .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn reduced_capabilities_refuse_and_are_reported() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let caps = IssueCapabilities {
            set_assignees: true,
            set_labels: true,
            ..IssueCapabilities::default()
        };
        let fake = FakeTracker::new(IssueTrackerKind::Linear)
            .with_capabilities(caps)
            .with_permissions(IssuePermissions::default());
        let key = fake.seed(new("x", &[]));
        let issue = fake.get(&key, &cancel).await?;
        assert_eq!(issue.capabilities, caps);
        assert_eq!(issue.permissions, IssuePermissions::default());
        for result in [
            fake.pin(&key, &cancel).await.map(drop),
            fake.update(&key, Some("t"), None, &cancel).await.map(drop),
            fake.delete(&key, &cancel).await,
            fake.milestones(&cancel).await.map(drop),
            fake.types(&cancel).await.map(drop),
            fake.transition_with(
                &key,
                "done",
                Some(IssueStateReason::Completed),
                None,
                &cancel,
            )
            .await
            .map(drop),
        ] {
            match result {
                Err(IssueError::Invalid(m)) => assert!(m.starts_with("Linear does not support")),
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
        // Allowed capabilities still work, and nothing was recorded for the refusals.
        fake.set_labels(&key, &["bug".to_owned()], &cancel).await?;
        assert_eq!(fake.calls().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn one_assignee_trackers_refuse_two() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::Jira).with_one_assignee();
        let key = fake.seed(new("x", &[]));
        let two = ["user-alice".to_owned(), "user-bob".to_owned()];
        match fake.set_assignees(&key, &two, &cancel).await {
            Err(IssueError::Invalid(m)) => assert_eq!(m, "Jira takes one assignee"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        let issue = fake.set_assignees(&key, &two[..1], &cancel).await?;
        assert_eq!(issue.summary.assignees.len(), 1);
        assert!(!issue.capabilities.multiple_assignees);
        Ok(())
    }

    #[tokio::test]
    async fn unreachable_and_cancelled_fail_before_anything() {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::unreachable(IssueTrackerKind::Jira);
        assert!(matches!(
            fake.list(&IssueFilter::default(), &cancel).await,
            Err(IssueError::Unavailable(_))
        ));
        let fine = FakeTracker::new(IssueTrackerKind::GitLab);
        cancel.cancel();
        assert!(matches!(
            fine.create(&new("x", &[]), &cancel).await,
            Err(IssueError::Cancelled)
        ));
        assert!(fine.calls().is_empty());
    }

    #[tokio::test]
    async fn blank_writes_are_refused() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::Forgejo);
        let key = fake.seed(new("x", &[]));
        assert!(matches!(
            fake.comment(&key, "  ", &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(matches!(
            fake.create(&new(" ", &[]), &cancel).await,
            Err(IssueError::Invalid(_))
        ));
        assert!(fake.calls().is_empty());
        Ok(())
    }

    fn keys(list: &[IssueSummary]) -> Vec<&str> {
        list.iter().map(|issue| issue.key.as_str()).collect()
    }

    #[tokio::test]
    async fn priorities_are_listed_set_filtered_and_sorted() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::Linear);
        for title in ["a", "b", "c"] {
            fake.seed(new(title, &[]));
        }
        let priorities = fake.priorities(&cancel).await?;
        assert_eq!(priorities.len(), 4);
        assert_eq!(priorities[0].rank, IssuePriorityRank::Urgent);

        // FAKE-1 high, FAKE-2 none, FAKE-3 urgent; FAKE-1 is touched last of the three.
        fake.set_priority("FAKE-3", Some("1"), &cancel).await?;
        let issue = fake.set_priority("FAKE-1", Some("2"), &cancel).await?;
        assert_eq!(
            issue.summary.priority.as_ref().map(|p| p.rank),
            Some(IssuePriorityRank::High)
        );
        assert!(matches!(
            fake.set_priority("FAKE-1", Some("9"), &cancel).await,
            Err(IssueError::Invalid(_))
        ));

        let sorted = |sort| IssueFilter {
            sort,
            ..IssueFilter::default()
        };
        // Updated: the most recently touched first.
        let updated = fake.list(&sorted(IssueSort::Updated), &cancel).await?;
        assert_eq!(keys(&updated), ["FAKE-1", "FAKE-3", "FAKE-2"]);
        // Created: the newest filed first, whatever was touched since.
        let created = fake.list(&sorted(IssueSort::Created), &cancel).await?;
        assert_eq!(keys(&created), ["FAKE-3", "FAKE-2", "FAKE-1"]);
        // Priority: urgent, high, then none.
        let by_priority = fake.list(&sorted(IssueSort::Priority), &cancel).await?;
        assert_eq!(keys(&by_priority), ["FAKE-3", "FAKE-1", "FAKE-2"]);

        let only = |rank| IssueFilter {
            priority: Some(rank),
            ..IssueFilter::default()
        };
        let high = fake.list(&only(IssuePriorityRank::High), &cancel).await?;
        assert_eq!(keys(&high), ["FAKE-1"]);
        let none = fake.list(&only(IssuePriorityRank::None), &cancel).await?;
        assert_eq!(keys(&none), ["FAKE-2"]);

        // Clearing it makes the issue unprioritised again.
        fake.set_priority("FAKE-1", None, &cancel).await?;
        assert_eq!(
            keys(&fake.list(&only(IssuePriorityRank::None), &cancel).await?).len(),
            2
        );
        assert_eq!(
            fake.calls().last(),
            Some(&FakeTrackerCall::SetPriority {
                key: "FAKE-1".to_owned(),
                priority_id: None
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn priority_is_refused_when_the_capability_is_off() {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::Jira)
            .with_capabilities(IssueCapabilities::default());
        assert!(matches!(
            fake.priorities(&cancel).await,
            Err(IssueError::Invalid(message)) if message == "Jira does not support priorities"
        ));
        assert!(matches!(
            fake.set_priority("FAKE-1", None, &cancel).await,
            Err(IssueError::Invalid(_))
        ));
    }

    #[tokio::test]
    async fn activity_records_what_changed() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::Linear);
        let key = fake.seed(new("Crash", &["bug"]));
        fake.transition(&key, "in-progress", &cancel).await?;
        fake.set_labels(&key, &["documentation".to_owned()], &cancel)
            .await?;
        fake.set_assignees(&key, &["user-bob".to_owned()], &cancel)
            .await?;
        let issue = fake.get(&key, &cancel).await?;
        let changes: Vec<_> = issue.activity.iter().map(|a| a.change.clone()).collect();
        assert_eq!(
            changes,
            vec![
                IssueChange::Opened,
                IssueChange::StateChanged {
                    from: Some("Todo".to_owned()),
                    to: "In Progress".to_owned()
                },
                IssueChange::LabelRemoved {
                    label: "bug".to_owned()
                },
                IssueChange::LabelAdded {
                    label: "documentation".to_owned()
                },
                IssueChange::AssigneeAdded {
                    assignee: "bob".to_owned()
                },
            ]
        );
        assert!(issue.activity.iter().all(|a| a.at.is_some()));
        assert_eq!(issue.activity[0].at, issue.summary.created_at);

        // The other new fields are there to be filled.
        fake.edit(&key, |issue| {
            issue.summary.project = Some("Apex".to_owned());
        })?;
        assert_eq!(
            fake.get(&key, &cancel).await?.summary.project.as_deref(),
            Some("Apex")
        );
        Ok(())
    }

    #[tokio::test]
    async fn counts_cover_every_tab() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        for title in ["a", "b", "c"] {
            fake.seed(new(title, &[]));
        }
        fake.set_assignees("1", &["@me".to_owned()], &cancel)
            .await?;
        fake.set_assignees("3", &["bob".to_owned()], &cancel)
            .await?;
        fake.transition("2", "close", &cancel).await?;
        let counts = fake.counts(&cancel).await?;
        assert_eq!(counts.open, Some(IssueCount::exact(2)));
        assert_eq!(counts.assigned, Some(IssueCount::exact(1)));
        assert_eq!(counts.closed, Some(IssueCount::exact(1)));
        assert_eq!(counts.all, Some(IssueCount::exact(3)));

        let none = FakeTracker::new(IssueTrackerKind::Linear)
            .with_capabilities(IssueCapabilities::default());
        assert!(none.counts(&cancel).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_seeded_issue_is_relabelled_closed_and_reopened_on_the_clock()
    -> Result<(), IssueError> {
        const OPENED: i64 = 1_798_700_000_000;
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::GitHub);
        let issue = NewIssue {
            title: "Crash".to_owned(),
            ..NewIssue::default()
        };
        let later = fake.seed_by(&issue, IssueUser::named("mallory"), OPENED + 5_000);
        let key = fake.seed_by(&issue, IssueUser::named("mallory"), OPENED);
        let found = fake.changed_since(OPENED, &cancel).await?;
        let keys: Vec<&str> = found.issues.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, [key.as_str(), later.as_str()], "oldest opened first");
        assert_eq!(found.issues[0].opened_by, Some(IssueUser::named("mallory")));
        let opened = found.issues[0].created_at.as_deref();
        assert_eq!(opened.and_then(timestamp_ms), Some(OPENED));
        assert!(fake.calls().is_empty());

        let since = OPENED + 60_000;
        let changed = async || -> Result<usize, IssueError> {
            Ok(fake.changed_since(since, &cancel).await?.issues.len())
        };
        assert_eq!(changed().await?, 0);
        fake.set_clock(since);
        fake.set_labels(&key, &["bug".to_owned()], &cancel).await?;
        assert_eq!(changed().await?, 1);
        fake.transition(&key, "close", &cancel).await?;
        assert_eq!(changed().await?, 0, "a closed issue is not listed");
        let open = fake.transition(&key, "reopen", &cancel).await?;
        assert_eq!(changed().await?, 1);
        assert_eq!(
            open.created_at.as_deref().and_then(timestamp_ms),
            Some(OPENED)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_tracker_that_misses_labels_says_so() -> Result<(), IssueError> {
        let cancel = CancellationToken::new();
        let fake = FakeTracker::new(IssueTrackerKind::Linear).without_label_changes();
        let issue = NewIssue {
            title: "Crash".to_owned(),
            ..NewIssue::default()
        };
        let mine = fake.create(&issue, &cancel).await?;
        assert_eq!(mine.opened_by, Some(fake.signed_in_user(&cancel).await?));
        let since = CLOCK_START + 60_000;
        fake.set_clock(since);
        let labels = ["bug".to_owned()];
        let labelled = fake.set_labels(&mine.key, &labels, &cancel).await?;
        assert_eq!(labelled.summary.labels[0].name, "bug");
        let found = fake.changed_since(since, &cancel).await?;
        assert!(found.issues.is_empty() && !found.sees_label_changes);
        Ok(())
    }
}
