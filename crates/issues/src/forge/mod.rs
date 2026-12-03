//! The trackers built into a forge, one adapter per forge, each through that forge's CLI with a
//! typed argv: GitHub (`gh`), GitLab (`glab`), Azure DevOps (`az boards`) and Forgejo or Gitea
//! (`tea`). Each is bound to one checkout, and the CLI runs there so it reads the repository from
//! the checkout's remote.

mod azure;
mod cli;
mod forgejo;
mod github;
mod gitlab;

pub use azure::AzureTracker;
pub use forgejo::ForgejoTracker;
pub use github::GhTracker;
pub use gitlab::GlabTracker;
