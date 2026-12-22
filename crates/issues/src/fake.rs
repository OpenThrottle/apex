//! The fake tracker: keeps issues in memory and files nothing anywhere.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use ot_store::domain::{
    HideReason, Issue, IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount,
    IssueCounts, IssueFilter, IssueLabel, IssueMilestone, IssuePermissions, IssuePriority,
    IssuePriorityRank, IssueSort, IssueState, IssueStateCategory, IssueStateFilter,
    IssueStateReason, IssueSummary, IssueTrackerKind, IssueTransition, IssueType, IssueUser,
    NewIssue, PullRequestQuery, RepositoryPullRequest, RepositoryPullRequestState,
    pull_request_rank,
};
use tokio_util::sync::CancellationToken;

use crate::forge::listed;
use crate::{
    BoxFuture, IssueError, IssueTracker, PullRequestSource, checked_assignees,
    checked_comment_edit, checked_issue_update, checked_labels, checked_new_issue, comment_body,
    unsupported,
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
    /// A logical clock: every change ticks it, and a tick reads as a timestamp, so the fake
    /// sorts by "created" and "updated" without a real clock.
    clock: AtomicU64,
    issues: Mutex<BTreeMap<u64, Issue>>,
    calls: Mutex<Vec<FakeTrackerCall>>,
    pull_requests: Vec<RepositoryPullRequest>,
}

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
            clock: AtomicU64::new(0),
            issues: Mutex::default(),
            calls: Mutex::default(),
            pull_requests: seed_pull_requests(),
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
        self.insert(&issue).key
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
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        format!(
            "2026-01-01T{:02}:{:02}:{:02}Z",
            tick / 3600 % 24,
            tick / 60 % 60,
            tick % 60
        )
    }

    /// Record `change` on `issue` and mark it updated now.
    fn touch(&self, issue: &mut Issue, change: Option<IssueChange>) {
        let at = self.stamp();
        if let Some(change) = change {
            issue.activity.push(IssueActivity {
                actor: Some("fake-user".to_owned()),
                at: Some(at.clone()),
                change,
            });
        }
        issue.summary.updated_at = Some(at);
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

    fn insert(&self, issue: &NewIssue) -> IssueSummary {
        let mut issues = lock(&self.issues);
        let number = issues.keys().next_back().map_or(1, |last| last + 1);
        let key = self.key_for(number);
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
            updated_at: None,
            priority: None,
            project: None,
            cycle: None,
            estimate: None,
            parent: None,
        };
        let mut created = Issue {
            body: issue.body.clone(),
            author: Some("fake-user".to_owned()),
            reporter: Some("fake-user".to_owned()),
            ..Issue::new(summary)
        };
        created.created_at = Some(self.stamp());
        self.touch(&mut created, Some(IssueChange::Opened));
        // The opening shares the creation's time.
        created.activity[0].at.clone_from(&created.created_at);
        let summary = created.summary.clone();
        issues.insert(number, created);
        summary
    }

    fn check(&self, cancel: &CancellationToken) -> Result<(), IssueError> {
        if cancel.is_cancelled() {
            return Err(IssueError::Cancelled);
        }
        if self.unreachable {
            return Err(IssueError::Unavailable(format!(
                "{} is not available",
                self.kind.display_name()
            )));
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
                    found.sort_by_key(|(n, i)| Reverse((i.created_at.clone(), *n)));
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
                author: Some("fake-user".to_owned()),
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
            let summary = self.insert(&issue);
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
            Ok(self.users.clone())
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
        url: "https://github.com/acme/fixture/pull/11".to_owned(),
        created_at: Some("2026-12-11T09:00:00Z".to_owned()),
        from_fork: true,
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
        branch: branch.to_owned(),
        url: format!("https://github.com/acme/fixture/pull/{number}"),
        created_at: Some(format!("2026-12-{number:02}T09:00:00Z")),
        from_fork: false,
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
            let mut found = self.pull_requests.clone();
            if matches!(asked, PullRequestQuery::Text(_)) {
                found.retain(|pull| pull_request_rank(pull, query).is_some());
            }
            Ok(listed(found, &asked, query))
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
        assert_eq!(fake.capabilities(), all_capabilities());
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
        assert_eq!(issue.activity[0].at, issue.created_at);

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
}
