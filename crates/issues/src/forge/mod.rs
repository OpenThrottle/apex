//! The trackers built into a forge, one adapter per forge, each through that forge's CLI with a
//! typed argv: GitHub (`gh`), GitLab (`glab`), Azure DevOps (`az boards`) and Forgejo or Gitea
//! (`tea`). Each is bound to one checkout, and the CLI runs there so it reads the repository from
//! the checkout's remote.
//!
//! Each also lists the repository's pull requests ([`PullRequestSource`]).

mod azure;
mod cli;
mod forgejo;
mod github;
mod gitlab;
mod pull_changes;
mod pull_ci;
mod pull_detail;
mod pull_files;
mod pull_page;
mod pull_search;
mod pull_write;
mod pulls;

use ot_store::domain::IssueTrackerKind;

use crate::IssueTracker;

pub use azure::AzureTracker;
pub use forgejo::ForgejoTracker;
pub use github::GhTracker;
pub use gitlab::GlabTracker;
pub(crate) use pull_changes::Changes;
pub use pull_ci::LOG_TAIL_BYTES;
pub(crate) use pull_detail::plain_reason;
pub use pull_detail::{PullRequestDetailSource, unsupported_pull_request_detail};
pub use pull_files::PULL_REQUEST_FILES_PAGE_SIZE;
pub use pull_page::{
    PULL_REQUEST_PAGE_SIZE, PullRequestAskPart, PullRequestPage, PullRequestPageAsk,
    PullRequestPageFailure, PullRequestPageRow, PullRequestScope,
};
pub(crate) use pull_write::check_write;
pub use pull_write::{PullRequestWriter, RemoteViewedFile, pull_request_capabilities};
pub(crate) use pulls::listed;
pub use pulls::{PullRequestSource, forge_remedy};

/// Everything a forge does with a pull request: list, read in full, write.
pub trait PullRequestForge:
    PullRequestSource + PullRequestDetailSource + PullRequestWriter
{
    /// Which service it is.
    fn service(&self) -> IssueTrackerKind;
}

impl<T: PullRequestSource + PullRequestDetailSource + PullRequestWriter + IssueTracker>
    PullRequestForge for T
{
    fn service(&self) -> IssueTrackerKind {
        self.kind()
    }
}
