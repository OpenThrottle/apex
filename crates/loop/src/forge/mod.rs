//! Where a finished run's branch goes: a [`Forge`] pushes it and opens a draft pull request.
//!
//! One file per adapter, one adapter per forge kind: GitHub (`gh`), GitLab (`glab`), Forgejo and
//! Codeberg (`fj` or `tea`), Azure DevOps (`az`) and Bitbucket (its REST API). Each runs `git push` and then
//! its CLI or API, as typed argvs. [`GhForge`] (`forge/github.rs`) is the GitHub one. [`FakeForge`] records what it was asked and hands out
//! numbers, for tests and local checks: the real one must never run in a test.
//!
//! Which adapter a run gets is [`ForgeRegistry`]'s call, per repository, at run time.

mod azure;
mod bitbucket;
mod credentials;
mod fake;
mod forgejo;
mod github;
mod gitlab;
mod probe;
mod registry;
mod remote;

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use ot_store::domain::{ForgeKind, NewRemoteRepository, RemoteOwner, RemoteRepository};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub use azure::{AzureForge, AzureRepo};
pub use bitbucket::{BitbucketForge, DEFAULT_BASE_URL as BITBUCKET_API_URL};
pub use credentials::{
    ForgeCredential, credential_ref, read as read_credential, read_exact as read_exact_credential,
};
pub use fake::{FakeForge, FakeForgeCall, FakePullRequest};
pub use forgejo::ForgejoForge;
pub use github::GhForge;
pub use gitlab::GlabForge;
pub use probe::{Auth, CACHE_TTL, CliInfo, ForgeAvailability, Probe, probe};
pub use registry::{ForgeProbe, ForgeRegistry, ForgeUnavailable, ResolvedForge, SystemProbe};
pub use remote::MAX_LIMIT as REMOTE_REPOSITORY_LIMIT_MAX;

/// A boxed, sendable future, so [`Forge`] can be used as a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A branch to publish as a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRequest {
    /// The forge the pull request goes to.
    pub kind: ForgeKind,
    /// The run's worktree, where git and the forge CLI run.
    pub worktree: PathBuf,
    /// The remote to push to.
    pub remote: String,
    /// The run's branch (the pull request's head).
    pub branch: String,
    /// The branch the pull request targets.
    pub base: String,
    /// Whether the pull request opens as a draft.
    pub draft: bool,
    /// The commit the branch ends on.
    pub head_sha: String,
    pub title: String,
    pub body: String,
}

/// Why a pull request could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("{0}")]
    Failed(String),
    #[error("cancelled")]
    Cancelled,
}

/// Where a branch's pull request stands, as far as worktree cleanup (OT plan 4ae66d2c) cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

/// A pull request as the forge reports it by number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub state: PullRequestState,
    /// The commit it was merged as; `None` until it is merged.
    pub merge_sha: Option<String>,
    pub url: String,
}

/// The pull request for a branch: its state and the commit its head was on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStatus {
    pub state: PullRequestState,
    /// `headRefOid`: the head commit when the pull request last changed.
    pub head_ref_oid: String,
}

/// Publishes a run's branch. Idempotent per branch: asked again for a branch that already has an
/// open pull request (a run resumed after a crash), it returns that one's number.
pub trait Forge: Send + Sync + fmt::Debug {
    /// The kind of forge this adapter talks to.
    fn kind(&self) -> ForgeKind;

    /// Push the branch and open (or find) its draft pull request; returns its number.
    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>>;

    /// Pull request `number`, asked from the repository at `dir`.
    fn pull_request<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequest, ForgeError>>;

    /// Replace the body of pull request `number` with `body`, asked from the repository at `dir`
    /// (OT plan a2a61f62: a chat's pull requests link each other once all are open).
    fn update_pull_request_body<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>>;

    /// The pull request number this forge's squash-merge commit `subject` names (GitHub ends it
    /// `(#N)`, GitLab says `See merge request group/proj!N`, Azure `Merged PR N: ...`).
    fn squash_pr_number(&self, subject: &str) -> Option<i64>;

    /// The pull request whose head is `branch`, asked from the repository at `dir`. `Ok(None)`
    /// means the forge answered that there is none; `Err` means it could not be asked at all
    /// (no `gh`, offline, not logged in), which callers treat the same way: no proof either way.
    fn pull_request_status<'a>(
        &'a self,
        dir: &'a Path,
        branch: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>>;

    /// The signed-in account's repositories, or `owner`'s when given, whose `owner/name` holds
    /// every word of `query` (an empty query lists them all), at most `limit` of them (capped at
    /// [`REMOTE_REPOSITORY_LIMIT_MAX`]). Asks no checkout: the CLI runs in a scratch folder.
    fn list_repositories<'a>(
        &'a self,
        owner: Option<&'a str>,
        query: &'a str,
        limit: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteRepository>, ForgeError>>;

    /// Where the signed-in account can create repositories, its own namespace first. Azure DevOps
    /// has no personal namespace: it answers `organization/project` pairs, all of kind `org`.
    fn list_owners<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteOwner>, ForgeError>>;

    /// Create an empty repository under `request.owner` (the signed-in account when `None`) and
    /// return it as [`Self::list_repositories`] would.
    fn create_repository<'a>(
        &'a self,
        request: &'a NewRemoteRepository,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RemoteRepository, ForgeError>>;
}
