//! Filing apex's own feedback: one create, retried once without labels when GitHub refuses them.

use tokio_util::sync::CancellationToken;

use crate::{IssueError, IssueTracker};
use ot_store::domain::{IssueSummary, NewIssue};

/// What a signed-out `gh` is told: the tracker's own message.
const NOT_SIGNED_IN: &str = "Not signed in: run `gh auth login`";

/// File `issue` with `tracker`. When it fails over a label (one that does not exist, or that
/// the account may not set), nothing was filed, so it is retried once without labels. A `gh`
/// that is signed out reads as the tracker's `Unavailable` message.
///
/// # Errors
/// An empty title is [`IssueError::Invalid`]; `gh` missing or signed out is
/// [`IssueError::Unavailable`]; anything else the tracker's own error.
pub async fn file_feedback(
    tracker: &dyn IssueTracker,
    issue: &NewIssue,
    cancel: &CancellationToken,
) -> Result<IssueSummary, IssueError> {
    let result = match tracker.create(issue, cancel).await {
        Err(err) if !issue.labels.is_empty() && mentions_label(&err) => {
            let unlabelled = NewIssue {
                labels: Vec::new(),
                ..issue.clone()
            };
            tracker.create(&unlabelled, cancel).await
        }
        other => other,
    };
    result.map_err(signed_out)
}

fn mentions_label(err: &IssueError) -> bool {
    match err {
        IssueError::NotFound(why) | IssueError::Invalid(why) | IssueError::Failed(why) => {
            why.to_lowercase().contains("label")
        }
        IssueError::Unavailable(_) | IssueError::Unsupported { .. } | IssueError::Cancelled => {
            false
        }
    }
}

fn signed_out(err: IssueError) -> IssueError {
    match err {
        IssueError::Failed(why) | IssueError::NotFound(why)
            if {
                let lower = why.to_lowercase();
                lower.contains("gh auth login") || lower.contains("not logged in")
            } =>
        {
            IssueError::Unavailable(NOT_SIGNED_IN.to_owned())
        }
        other => other,
    }
}
