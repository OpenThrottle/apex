//! Issue trackers: one [`IssueTracker`] trait, one adapter per tracker.
//!
//! An adapter is bound to one repository when it is built (its checkout for a forge's CLI, its
//! team or project for Linear and Jira), so the trait's methods name only issues. [`FakeTracker`]
//! keeps issues in memory, for tests and local checks: a real tracker must never run in a test.

mod credentials;
mod fake;
mod forge;
mod http;
mod jira;
mod linear;
mod registry;

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use ot_store::domain::{
    Issue, IssueComment, IssueFilter, IssueSummary, IssueTrackerKind, IssueTransition, NewIssue,
};
use tokio_util::sync::CancellationToken;

pub use credentials::{
    TrackerCredential, credential_ref, read as read_credential, read_exact as read_exact_credential,
};
pub use fake::{FAKE_TEAM, FakeTracker, FakeTrackerCall};
pub use forge::{AzureTracker, ForgejoTracker, GhTracker, GlabTracker};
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
    #[error("cancelled")]
    Cancelled,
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
        assert_eq!(issue.labels, vec!["bug"]);
        assert_eq!(issue.assignees, vec!["me"]);
        assert!(matches!(
            checked_new_issue(&NewIssue::default()),
            Err(IssueError::Invalid(_))
        ));
        Ok(())
    }

    #[test]
    fn blank_comment_is_refused() {
        assert!(matches!(comment_body(" \n"), Err(IssueError::Invalid(_))));
        assert!(matches!(comment_body(" hi "), Ok("hi")));
    }
}
