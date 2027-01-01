//! Issues linked to a chat, sent to the agent ahead of the next turn's prompt (plan 01a2344c).
//!
//! The runner reads a chat's unsent links from the store, reads each issue afresh through an
//! [`IssueReader`] (the daemon's trackers; a stub in tests) and puts them before the prompt the
//! driver receives. The prompt stored on the turn, and shown in the timeline, stays as typed.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ot_api::domain::with_preamble;
use ot_store::domain::{ChatIssueLink, Issue, RepositoryId};

type Read = dyn Fn(RepositoryId, String) -> Pin<Box<dyn Future<Output = Result<Issue, String>> + Send>>
    + Send
    + Sync;

/// Reads an issue from a repository's tracker, failing with a reason a person reads.
#[derive(Clone)]
pub struct IssueReader {
    read: Arc<Read>,
}

impl fmt::Debug for IssueReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("IssueReader")
    }
}

impl Default for IssueReader {
    /// No trackers: every read fails, so a linked issue goes as its stored title and URL.
    fn default() -> Self {
        Self::new(|_, _| async { Err("no issue tracker is available here".to_owned()) })
    }
}

impl IssueReader {
    /// A reader that asks `read` with the repository and the issue's key.
    pub fn new<F, Fut>(read: F) -> Self
    where
        F: Fn(RepositoryId, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Issue, String>> + Send + 'static,
    {
        Self {
            read: Arc::new(move |repository, key| Box::pin(read(repository, key))),
        }
    }

    /// Read one issue.
    pub async fn read(&self, repository_id: RepositoryId, key: &str) -> Result<Issue, String> {
        (self.read)(repository_id, key.to_owned()).await
    }
}

/// One linked issue as the agent reads it: the issue read now, or the stored title and URL with
/// why it could not be read.
#[must_use]
pub fn linked_issue_block(link: &ChatIssueLink, read: &Result<Issue, String>) -> String {
    match read {
        Ok(issue) => format!(
            "Linked issue {}:\n{}",
            link.display_key,
            issue.as_context().trim_end()
        ),
        Err(reason) => format!(
            "Linked issue {}:\n{}\n{}\n(could not read it from the tracker: {reason})",
            link.display_key, link.title, link.url
        ),
    }
}

/// The prompt the driver receives: the linked issues' blocks in a `<linked-issues>` element, a
/// blank line, then the user's prompt. The prompt alone when there are no blocks.
#[must_use]
pub fn with_linked_issues(blocks: &[String], prompt: &str) -> String {
    if blocks.is_empty() {
        return prompt.to_owned();
    }
    with_preamble(
        &format!("<linked-issues>\n{}\n</linked-issues>", blocks.join("\n\n")),
        prompt,
    )
}

#[cfg(test)]
mod tests {
    use ot_store::domain::{IssueState, IssueSummary, IssueTrackerKind, UnixMillis};

    use super::*;

    fn link() -> ChatIssueLink {
        ChatIssueLink {
            repository_id: RepositoryId::new_v7(),
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Crash".to_owned(),
            url: "https://github.com/o/r/issues/42".to_owned(),
            tracker: IssueTrackerKind::GitHub,
            linked_at: UnixMillis(1),
            sent: false,
        }
    }

    #[test]
    fn blocks_wrap_the_prompt() {
        let summary = IssueSummary {
            tracker: IssueTrackerKind::GitHub,
            key: "42".to_owned(),
            title: "Crash on launch".to_owned(),
            state: IssueState::open(),
            assignees: Vec::new(),
            labels: Vec::new(),
            url: "https://github.com/o/r/issues/42".to_owned(),
            updated_at: None,
            created_at: None,
            opened_by: None,
            priority: None,
            project: None,
            cycle: None,
            estimate: None,
            parent: None,
        };
        let issue = Issue {
            body: "It crashes.".to_owned(),
            ..Issue::new(summary)
        };
        let read = linked_issue_block(&link(), &Ok(issue));
        assert!(read.starts_with("Linked issue #42:\nGitHub #42 (Open, "));
        assert!(read.ends_with("It crashes."));
        let failed = linked_issue_block(&link(), &Err("signed out".to_owned()));
        assert_eq!(
            failed,
            "Linked issue #42:\nCrash\nhttps://github.com/o/r/issues/42\n\
             (could not read it from the tracker: signed out)"
        );
        let prompt = with_linked_issues(&[read, failed], "Fix it");
        assert!(prompt.starts_with("<linked-issues>\nLinked issue #42:"));
        assert!(prompt.ends_with("signed out)\n</linked-issues>\n\nFix it"));
        assert_eq!(with_linked_issues(&[], "Fix it"), "Fix it");
    }
}
