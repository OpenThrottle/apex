//! The fake tracker: keeps issues in memory and files nothing anywhere.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use ot_store::domain::{
    Issue, IssueComment, IssueFilter, IssueState, IssueStateCategory, IssueSummary,
    IssueTrackerKind, IssueTransition, NewIssue,
};
use tokio_util::sync::CancellationToken;

use crate::{BoxFuture, IssueError, IssueTracker, checked_new_issue, comment_body};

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
    Comment { key: String, body: String },
    Transition { key: String, transition: String },
    Create(NewIssue),
}

/// Keeps issues in memory. A forge kind numbers them `1`, `2`, … and moves them between open and
/// closed; Linear and Jira number them `FAKE-1`, … and move them through Todo, In Progress, Done
/// and Canceled. Every write is recorded, in order.
#[derive(Debug)]
pub struct FakeTracker {
    kind: IssueTrackerKind,
    /// Whether the tracker cannot be asked at all, as with no CLI installed.
    unreachable: bool,
    issues: Mutex<BTreeMap<u64, Issue>>,
    calls: Mutex<Vec<FakeTrackerCall>>,
}

impl FakeTracker {
    #[must_use]
    pub fn new(kind: IssueTrackerKind) -> Self {
        Self {
            kind,
            unreachable: false,
            issues: Mutex::default(),
            calls: Mutex::default(),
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

    /// File `issue` directly, without recording a call; returns its key.
    pub fn seed(&self, issue: NewIssue) -> String {
        self.insert(&issue).key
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
            assignees: issue.assignees.clone(),
            labels: issue.labels.clone(),
            updated_at: None,
        };
        issues.insert(
            number,
            Issue {
                summary: summary.clone(),
                body: issue.body.clone(),
                author: Some("fake-user".to_owned()),
                created_at: None,
                comments: Vec::new(),
            },
        );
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

fn workflow_state(index: usize) -> IssueState {
    let (name, category) = WORKFLOW[index % WORKFLOW.len()];
    IssueState {
        name: name.to_owned(),
        category,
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
            // Newest first, as a tracker sorts by last update.
            Ok(issues
                .values()
                .rev()
                .map(|issue| &issue.summary)
                .filter(|summary| filter.admits(summary))
                .take(filter.capped_limit())
                .cloned()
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
            self.with_issue(key, |issue| issue.clone())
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
            let comment = IssueComment {
                author: Some("fake-user".to_owned()),
                body: body.to_owned(),
                created_at: None,
            };
            self.with_issue(key, |issue| issue.comments.push(comment.clone()))?;
            self.record(FakeTrackerCall::Comment {
                key: key.to_owned(),
                body: body.to_owned(),
            });
            Ok(comment)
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
                issue.summary.state = to;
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
}
