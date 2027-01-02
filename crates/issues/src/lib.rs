//! Issue trackers: one [`IssueTracker`] trait, one adapter per tracker.
//!
//! An adapter is bound to one repository when it is built (its checkout for a forge's CLI, its
//! team or project for Linear and Jira), so the trait's methods name only issues. [`FakeTracker`]
//! keeps issues in memory, for tests and local checks: a real tracker must never run in a test.

mod credentials;
mod fake;
mod feedback;
mod forge;
mod http;
mod jira;
mod linear;
mod registry;

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use ot_store::domain::{
    HideReason, Issue, IssueCapabilities, IssueComment, IssueCounts, IssueFilter, IssueLabel,
    IssueMilestone, IssuePriority, IssueStateReason, IssueSummary, IssueTrackerKind,
    IssueTransition, IssueType, IssueUser, NewIssue,
};
use tokio_util::sync::CancellationToken;

pub use credentials::{
    TrackerCredential, credential_ref, read as read_credential, saved as saved_credential,
    saved_exact as saved_exact_credential,
};
pub use fake::{FAKE_TEAM, FakeTracker, FakeTrackerCall, all_capabilities, all_permissions};
pub use feedback::file_feedback;
pub use forge::{
    AzureTracker, ForgejoTracker, GhTracker, GlabTracker, LOG_TAIL_BYTES,
    PULL_REQUEST_FILES_PAGE_SIZE, PULL_REQUEST_PAGE_SIZE, PullRequestAskPart,
    PullRequestDetailSource, PullRequestForge, PullRequestPage, PullRequestPageAsk,
    PullRequestPageFailure, PullRequestPageRow, PullRequestScope, PullRequestSource,
    PullRequestWriter, RemoteViewedFile, forge_remedy, pull_request_capabilities,
    unsupported_pull_request_detail,
};
pub use jira::JiraTracker;
pub use linear::{LINEAR_API_URL, LinearTracker};
pub use registry::TrackerRegistry;

/// A boxed, sendable future, so [`IssueTracker`] can be used as a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Why a tracker could not answer.
#[derive(Debug, thiserror::Error)]
pub enum IssueError {
    /// No issue with that key, or none the signed-in account can see.
    #[error("issue {0} not found")]
    NotFound(String),
    /// The tracker cannot be asked at all: its CLI is missing, nobody is signed in, or the
    /// repository has no tracker bound. Says what to do about it.
    #[error("{0}")]
    Unavailable(String),
    /// The request itself is wrong: an empty title or comment, an unknown transition.
    #[error("{0}")]
    Invalid(String),
    /// The tracker refused or failed.
    #[error("{0}")]
    Failed(String),
    /// The forge has no such thing, or this build cannot reach it there.
    #[error("{} does not support {what}", .forge.display_name())]
    Unsupported {
        forge: ot_store::domain::ForgeKind,
        what: String,
    },
    #[error("cancelled")]
    Cancelled,
}

/// What [`IssueTracker::changed_since`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedIssues {
    /// Open issues, oldest opened first, each once.
    pub issues: Vec<IssueSummary>,
    /// Whether adding a label counts as a change here. When false, an issue that got a label is
    /// missing, so a caller waiting for one must read the issues it knows again.
    pub sees_label_changes: bool,
}

impl ChangedIssues {
    /// `found` with closed issues and repeats (a page that shifted while it was read) dropped, in
    /// the order they were opened. One without a readable date comes last.
    fn new(found: Vec<IssueSummary>) -> Self {
        let mut seen = HashSet::new();
        let mut issues: Vec<IssueSummary> = found
            .into_iter()
            .filter(|issue| issue.state.category.is_open() && seen.insert(issue.key.clone()))
            .collect();
        // A tie goes to the lower number: `9` before `10`, `ENG-9` before `ENG-10`.
        issues.sort_by_cached_key(|issue| {
            let opened = issue.created_at.as_deref().and_then(timestamp_ms);
            (
                opened.unwrap_or(i64::MAX),
                issue.key.len(),
                issue.key.clone(),
            )
        });
        Self {
            issues,
            sees_label_changes: true,
        }
    }
}

/// Add `page`, the next numbered page of a listing, to `issues`.
///
/// # Errors
/// A page with issues but no new one: the server does not turn pages, and would be asked forever.
fn add_page(issues: &mut Vec<IssueSummary>, page: Vec<IssueSummary>) -> Result<(), IssueError> {
    let known: HashSet<&str> = issues.iter().map(|issue| issue.key.as_str()).collect();
    if !page.is_empty() && page.iter().all(|issue| known.contains(issue.key.as_str())) {
        return Err(IssueError::Failed(
            "the tracker sent the same page of issues twice".to_owned(),
        ));
    }
    issues.extend(page);
    Ok(())
}

/// A tracker's timestamp ([`IssueSummary::created_at`], [`IssueSummary::updated_at`]) as Unix
/// milliseconds; `None` when it is not one.
#[must_use]
pub fn timestamp_ms(text: &str) -> Option<i64> {
    text.trim()
        .parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
}

/// Unix milliseconds as RFC 3339 in UTC, in whole seconds rounded down.
///
/// # Errors
/// A time outside the years a timestamp can hold.
fn rfc3339(ms: i64) -> Result<String, IssueError> {
    jiff::Timestamp::from_second(ms.div_euclid(1000))
        .map(|at| at.to_string())
        .map_err(|err| IssueError::Invalid(format!("not a time: {err}")))
}

/// One repository's issues on one tracker.
pub trait IssueTracker: Send + Sync + fmt::Debug {
    /// The tracker this adapter talks to.
    fn kind(&self) -> IssueTrackerKind;

    /// The issues `filter` admits, most recently updated first, at most
    /// [`IssueFilter::capped_limit`] of them.
    fn list<'a>(
        &'a self,
        filter: &'a IssueFilter,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>>;

    /// Every open issue opened or changed at or after `since` (Unix milliseconds), oldest opened
    /// first, however many there are.
    ///
    /// An issue that changes while the pages are read may be left out: it has then changed after
    /// the call began, so ask next from when this call began, not from when it ended. Allow too for
    /// this clock being ahead of the tracker's, and expect issues already seen. Defaults to refusing.
    fn changed_since<'a>(
        &'a self,
        _since: i64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ChangedIssues, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "listing changed issues")) })
    }

    /// The signed-in account, in the form of [`IssueSummary::opened_by`]: an issue is the user's own
    /// when the two `id`s are equal. Defaults to refusing.
    fn signed_in_user<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueUser, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "naming the signed-in account")) })
    }

    /// Issue `key`, with its body and comments.
    fn get<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>>;

    /// Add a comment to issue `key`; returns it as the tracker recorded it.
    fn comment<'a>(
        &'a self,
        key: &'a str,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>>;

    /// The moves issue `key` can make from where it is now, asked of the tracker each time.
    fn transitions<'a>(
        &'a self,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>>;

    /// Make transition `transition` (an [`IssueTransition::id`] from [`Self::transitions`]);
    /// returns the issue as it is afterwards.
    fn transition<'a>(
        &'a self,
        key: &'a str,
        transition: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>>;

    /// File a new issue; returns it as the tracker recorded it.
    fn create<'a>(
        &'a self,
        issue: &'a NewIssue,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueSummary, IssueError>>;

    /// What this tracker can do beyond the basics. Defaults to nothing; clients draw a control
    /// only when its capability is on.
    fn capabilities(&self) -> IssueCapabilities {
        IssueCapabilities::default()
    }

    /// [`Self::transition`] with a close `reason` and, for a duplicate, the key of the issue it
    /// duplicates. With neither it is [`Self::transition`]; a tracker that takes reasons
    /// overrides this, and any other refuses one.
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
        Box::pin(async move { Err(unsupported(self.kind(), "close reasons")) })
    }

    /// The labels the repository offers, for the picker. Defaults to refusing.
    fn labels<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueLabel>, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "listing labels")) })
    }

    /// The people an issue in the repository can be assigned to, for the picker. Defaults to refusing.
    fn assignable_users<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueUser>, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "assigning issues")) })
    }

    /// The repository's milestones, for the picker. Defaults to refusing.
    fn milestones<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueMilestone>, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "milestones")) })
    }

    /// The issue types the repository's tracker offers, for the picker. Defaults to refusing.
    fn types<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssueType>, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "issue types")) })
    }

    /// Change issue `key`'s title and/or body; returns the issue afterwards. Defaults to refusing.
    fn update<'a>(
        &'a self,
        _key: &'a str,
        _title: Option<&'a str>,
        _body: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "editing issues")) })
    }

    /// Change comment `comment_id` on issue `key`; returns it afterwards. Defaults to refusing.
    fn update_comment<'a>(
        &'a self,
        _key: &'a str,
        _comment_id: &'a str,
        _body: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "editing comments")) })
    }

    /// Delete comment `comment_id` on issue `key`. It cannot be undone. Defaults to refusing.
    fn delete_comment<'a>(
        &'a self,
        _key: &'a str,
        _comment_id: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "deleting comments")) })
    }

    /// Hide comment `comment_id` on issue `key` for `reason`; returns it afterwards. Defaults to refusing.
    fn hide_comment<'a>(
        &'a self,
        _key: &'a str,
        _comment_id: &'a str,
        _reason: HideReason,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "hiding comments")) })
    }

    /// Show hidden comment `comment_id` on issue `key` again; returns it afterwards. Defaults to refusing.
    fn unhide_comment<'a>(
        &'a self,
        _key: &'a str,
        _comment_id: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "hiding comments")) })
    }

    /// Pin issue `key` to the top of its repository's list; returns it afterwards. Defaults to refusing.
    fn pin<'a>(
        &'a self,
        _key: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "pinning issues")) })
    }

    /// Unpin issue `key`; returns it afterwards. Defaults to refusing.
    fn unpin<'a>(
        &'a self,
        _key: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "pinning issues")) })
    }

    /// Delete issue `key`. It cannot be undone. Defaults to refusing.
    fn delete<'a>(
        &'a self,
        _key: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "deleting issues")) })
    }

    /// Replace issue `key`'s assignees with `assignees`, each an [`IssueUser::id`]; returns it afterwards. Defaults to refusing.
    fn set_assignees<'a>(
        &'a self,
        _key: &'a str,
        _assignees: &'a [String],
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "assigning issues")) })
    }

    /// Replace issue `key`'s labels with `labels`, by name; returns it afterwards. Defaults to refusing.
    fn set_labels<'a>(
        &'a self,
        _key: &'a str,
        _labels: &'a [String],
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "setting labels")) })
    }

    /// Set issue `key`'s type (an [`IssueType::id`]), or clear it; returns it afterwards. Defaults to refusing.
    fn set_type<'a>(
        &'a self,
        _key: &'a str,
        _type_id: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "issue types")) })
    }

    /// The priorities the tracker offers, for the picker. Defaults to refusing.
    fn priorities<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<IssuePriority>, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "priorities")) })
    }

    /// Set issue `key`'s priority (an [`IssuePriority::id`] from [`Self::priorities`]), or clear
    /// it; returns it afterwards. Defaults to refusing.
    fn set_priority<'a>(
        &'a self,
        _key: &'a str,
        _priority_id: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "setting priorities")) })
    }

    /// How many issues each tab of the repository's list holds. A tracker answers the tabs it can
    /// and leaves the rest `None`; the default answers none.
    fn counts<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<IssueCounts, IssueError>> {
        Box::pin(async move { Ok(IssueCounts::default()) })
    }

    /// Set issue `key`'s milestone (an [`IssueMilestone::id`]), or clear it; returns it afterwards. Defaults to refusing.
    fn set_milestone<'a>(
        &'a self,
        _key: &'a str,
        _milestone_id: Option<&'a str>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Issue, IssueError>> {
        Box::pin(async move { Err(unsupported(self.kind(), "milestones")) })
    }
}

/// The refusal a tracker gives for something it cannot do: "Linear does not support pinning
/// issues".
#[must_use]
pub fn unsupported(kind: IssueTrackerKind, what: &str) -> IssueError {
    IssueError::Invalid(format!("{} does not support {what}", kind.display_name()))
}

/// The labels `tracker` offers, or `None` when it has no list of them to pick from (Azure DevOps).
///
/// # Errors
/// As [`IssueTracker::labels`], except its refusal to list any.
pub async fn labels_offered(
    tracker: &dyn IssueTracker,
    cancel: &CancellationToken,
) -> Result<Option<Vec<IssueLabel>>, IssueError> {
    match tracker.labels(cancel).await {
        Ok(labels) => Ok(Some(labels)),
        Err(IssueError::Invalid(_) | IssueError::Unsupported { .. }) => Ok(None),
        Err(err) => Err(err),
    }
}

/// `body` trimmed, or [`IssueError::Invalid`] when nothing is left.
///
/// # Errors
/// An empty or blank comment.
pub fn comment_body(body: &str) -> Result<&str, IssueError> {
    let body = body.trim();
    if body.is_empty() {
        return Err(IssueError::Invalid("a comment needs some text".to_owned()));
    }
    Ok(body)
}

/// `issue` with its title trimmed, or [`IssueError::Invalid`] when it has none.
///
/// # Errors
/// An empty or blank title.
pub fn checked_new_issue(issue: &NewIssue) -> Result<NewIssue, IssueError> {
    let title = issue.title.trim();
    if title.is_empty() {
        return Err(IssueError::Invalid("an issue needs a title".to_owned()));
    }
    Ok(NewIssue {
        title: title.to_owned(),
        body: issue.body.trim().to_owned(),
        labels: clean_list(&issue.labels),
        assignees: clean_list(&issue.assignees),
    })
}

/// An issue edit with its text trimmed: at least one of `title` and `body`, and none given blank.
///
/// # Errors
/// Neither given, or one that is blank.
pub fn checked_issue_update(
    title: Option<&str>,
    body: Option<&str>,
) -> Result<(Option<String>, Option<String>), IssueError> {
    if title.is_none() && body.is_none() {
        return Err(IssueError::Invalid(
            "an edit needs a new title or body".to_owned(),
        ));
    }
    let title = title
        .map(|title| {
            let title = title.trim();
            if title.is_empty() {
                Err(IssueError::Invalid("an issue needs a title".to_owned()))
            } else {
                Ok(title.to_owned())
            }
        })
        .transpose()?;
    let body = body
        .map(|body| {
            let body = body.trim();
            if body.is_empty() {
                Err(IssueError::Invalid("an issue needs some text".to_owned()))
            } else {
                Ok(body.to_owned())
            }
        })
        .transpose()?;
    Ok((title, body))
}

/// A comment's edited text, trimmed.
///
/// # Errors
/// An empty or blank body.
pub fn checked_comment_edit(body: &str) -> Result<&str, IssueError> {
    comment_body(body)
}

/// `ids` trimmed and de-duplicated, in order, for a tracker with `capabilities`.
///
/// # Errors
/// More than one assignee on a tracker that takes one.
pub fn checked_assignees(
    ids: &[String],
    capabilities: IssueCapabilities,
    kind: IssueTrackerKind,
) -> Result<Vec<String>, IssueError> {
    let ids = clean_list(ids);
    if ids.len() > 1 && !capabilities.multiple_assignees {
        return Err(IssueError::Invalid(format!(
            "{} takes one assignee",
            kind.display_name()
        )));
    }
    Ok(ids)
}

/// `names` trimmed and de-duplicated, in order.
#[must_use]
pub fn checked_labels(names: &[String]) -> Vec<String> {
    clean_list(names)
}

fn clean_list(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|seen| seen == item) {
            out.push(item.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_issue_is_trimmed_and_deduplicated() -> Result<(), IssueError> {
        let issue = checked_new_issue(&NewIssue {
            title: "  Crash  ".to_owned(),
            body: " body\n".to_owned(),
            labels: vec!["bug".to_owned(), " bug ".to_owned(), String::new()],
            assignees: vec![" me ".to_owned()],
        })?;
        assert_eq!(issue.title, "Crash");
        assert_eq!(issue.body, "body");
        assert_eq!(issue.labels, vec!["bug".to_owned()]);
        assert_eq!(issue.assignees, vec!["me".to_owned()]);
        assert!(matches!(
            checked_new_issue(&NewIssue::default()),
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[derive(Debug)]
    struct Bare;

    impl IssueTracker for Bare {
        fn kind(&self) -> IssueTrackerKind {
            IssueTrackerKind::Linear
        }
        fn list<'a>(
            &'a self,
            _: &'a IssueFilter,
            _: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Vec<IssueSummary>, IssueError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn get<'a>(
            &'a self,
            key: &'a str,
            _: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Issue, IssueError>> {
            Box::pin(async move { Err(IssueError::NotFound(key.to_owned())) })
        }
        fn comment<'a>(
            &'a self,
            key: &'a str,
            _: &'a str,
            _: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<IssueComment, IssueError>> {
            Box::pin(async move { Err(IssueError::NotFound(key.to_owned())) })
        }
        fn transitions<'a>(
            &'a self,
            _: &'a str,
            _: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Vec<IssueTransition>, IssueError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn transition<'a>(
            &'a self,
            key: &'a str,
            _: &'a str,
            _: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
            Box::pin(async move { Err(IssueError::NotFound(key.to_owned())) })
        }
        fn create<'a>(
            &'a self,
            _: &'a NewIssue,
            _: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<IssueSummary, IssueError>> {
            Box::pin(async { Err(IssueError::Failed("no".to_owned())) })
        }
    }

    fn refusal<T>(result: Result<T, IssueError>) -> String {
        match result {
            Err(IssueError::Invalid(message)) => message,
            _ => "not refused".to_owned(),
        }
    }

    #[tokio::test]
    async fn new_operations_default_to_refusing_by_tracker_name() {
        let cancel = CancellationToken::new();
        let t = Bare;
        assert_eq!(t.capabilities(), IssueCapabilities::default());
        assert_eq!(
            refusal(t.pin("1", &cancel).await),
            "Linear does not support pinning issues"
        );
        assert!(refusal(t.labels(&cancel).await).starts_with("Linear does not support"));
        assert!(refusal(t.assignable_users(&cancel).await).contains("Linear"));
        assert!(refusal(t.milestones(&cancel).await).contains("Linear"));
        assert!(refusal(t.types(&cancel).await).contains("Linear"));
        assert!(refusal(t.update("1", Some("t"), None, &cancel).await).contains("Linear"));
        assert!(refusal(t.update_comment("1", "c", "b", &cancel).await).contains("Linear"));
        assert!(refusal(t.delete_comment("1", "c", &cancel).await).contains("Linear"));
        assert!(
            refusal(t.hide_comment("1", "c", HideReason::Spam, &cancel).await).contains("Linear")
        );
        assert!(refusal(t.unhide_comment("1", "c", &cancel).await).contains("Linear"));
        assert!(refusal(t.unpin("1", &cancel).await).contains("Linear"));
        assert!(refusal(t.delete("1", &cancel).await).contains("Linear"));
        assert!(refusal(t.set_assignees("1", &[], &cancel).await).contains("Linear"));
        assert!(refusal(t.set_labels("1", &[], &cancel).await).contains("Linear"));
        assert!(refusal(t.set_type("1", None, &cancel).await).contains("Linear"));
        assert!(refusal(t.set_milestone("1", None, &cancel).await).contains("Linear"));
        assert_eq!(
            refusal(t.priorities(&cancel).await),
            "Linear does not support priorities"
        );
        assert_eq!(
            refusal(t.set_priority("1", Some("1"), &cancel).await),
            "Linear does not support setting priorities"
        );
        assert_eq!(t.counts(&cancel).await.ok(), Some(IssueCounts::default()));
        // Without a reason the old transition runs; with one it is refused.
        assert!(matches!(
            t.transition_with("1", "x", None, None, &cancel).await,
            Err(IssueError::NotFound(_))
        ));
        assert_eq!(
            refusal(
                t.transition_with("1", "x", Some(IssueStateReason::NotPlanned), None, &cancel)
                    .await
            ),
            "Linear does not support close reasons"
        );
    }

    #[test]
    fn edits_are_trimmed_and_refused_when_empty() -> Result<(), IssueError> {
        assert_eq!(
            checked_issue_update(Some(" T "), None)?,
            (Some("T".to_owned()), None)
        );
        assert_eq!(
            checked_issue_update(None, Some(" b\n"))?,
            (None, Some("b".to_owned()))
        );
        assert!(checked_issue_update(None, None).is_err());
        assert!(checked_issue_update(Some(" "), None).is_err());
        assert!(checked_issue_update(None, Some("\n")).is_err());
        assert_eq!(checked_comment_edit(" x ")?, "x");
        assert!(checked_comment_edit(" ").is_err());
        Ok(())
    }

    #[test]
    fn assignees_are_deduplicated_and_limited_by_capability() -> Result<(), IssueError> {
        let many = IssueCapabilities {
            multiple_assignees: true,
            ..IssueCapabilities::default()
        };
        let ids = vec![
            "a".to_owned(),
            " a ".to_owned(),
            "b".to_owned(),
            String::new(),
        ];
        let kind = IssueTrackerKind::GitHub;
        assert_eq!(checked_assignees(&ids, many, kind)?, ["a", "b"]);
        let one = IssueCapabilities::default();
        assert_eq!(
            refusal(checked_assignees(&ids, one, IssueTrackerKind::Jira)),
            "Jira takes one assignee"
        );
        assert_eq!(checked_assignees(&ids[..2], one, kind)?, ["a"]);
        assert!(checked_assignees(&[], one, kind)?.is_empty());
        assert_eq!(checked_labels(&[" x ".to_owned(), "x".to_owned()]), ["x"]);
        Ok(())
    }

    #[test]
    fn blank_comment_is_refused() {
        assert!(matches!(comment_body(" \n"), Err(IssueError::Invalid(_))));
        assert!(matches!(comment_body(" hi "), Ok("hi")));
    }
}
