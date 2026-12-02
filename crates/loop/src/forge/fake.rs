//! The fake forge: opens nothing anywhere, for tests and local checks.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ot_store::domain::ForgeKind;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{
    BoxFuture, Forge, ForgeError, PullRequest, PullRequestRequest, PullRequestState,
    PullRequestStatus,
};

/// A pull request the fake opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FakePullRequest {
    pub number: i64,
    #[serde(flatten)]
    pub request: PullRequestRequest,
}

/// Opens nothing anywhere: numbers pull requests from 1, one per branch, and remembers them. With
/// a log file it also appends each one there as a JSON line, so a test can see what a daemon's
/// fake opened.
#[derive(Debug, Default)]
pub struct FakeForge {
    log: Option<PathBuf>,
    opened: Mutex<BTreeMap<(PathBuf, String), FakePullRequest>>,
    /// What `pull_request_status` answers, by branch; a branch not here has no pull request.
    statuses: Mutex<BTreeMap<String, PullRequestStatus>>,
    /// Whether the forge cannot be asked at all, as with no `gh` installed.
    unreachable: bool,
}

impl FakeForge {
    #[must_use]
    pub fn new(log: Option<PathBuf>) -> Self {
        Self {
            log,
            opened: Mutex::default(),
            statuses: Mutex::default(),
            unreachable: false,
        }
    }

    /// A fake whose `pull_request_status` always fails, as with no `gh` installed.
    #[must_use]
    pub fn unreachable() -> Self {
        Self {
            unreachable: true,
            ..Self::default()
        }
    }

    /// Make `branch` have a pull request in `state` whose head was `head_ref_oid`.
    pub fn set_pull_request(
        &self,
        branch: &str,
        state: PullRequestState,
        head_ref_oid: impl Into<String>,
    ) {
        if let Ok(mut statuses) = self.statuses.lock() {
            statuses.insert(
                branch.to_owned(),
                PullRequestStatus {
                    state,
                    head_ref_oid: head_ref_oid.into(),
                },
            );
        }
    }

    /// Every pull request opened so far, by worktree and branch (two repositories can use one
    /// branch name).
    #[must_use]
    pub fn opened(&self) -> Vec<FakePullRequest> {
        self.opened
            .lock()
            .map(|opened| opened.values().cloned().collect())
            .unwrap_or_default()
    }

    fn open(&self, request: &PullRequestRequest) -> Result<i64, ForgeError> {
        let mut opened = self
            .opened
            .lock()
            .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?;
        let key = (request.worktree.clone(), request.branch.clone());
        if let Some(existing) = opened.get(&key) {
            return Ok(existing.number);
        }
        let number = i64::try_from(opened.len()).unwrap_or(i64::MAX - 1) + 1;
        let pr = FakePullRequest {
            number,
            request: request.clone(),
        };
        if let Some(log) = &self.log {
            let line = serde_json::to_string(&pr)
                .map_err(|err| ForgeError::Failed(format!("fake forge log: {err}")))?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .and_then(|mut file| writeln!(file, "{line}"))
                .map_err(|err| ForgeError::Failed(format!("fake forge log: {err}")))?;
        }
        opened.insert(key, pr);
        Ok(number)
    }
}

impl Forge for FakeForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitHub
    }

    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>> {
        Box::pin(async move { self.open(request) })
    }

    fn pull_request<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequest, ForgeError>> {
        Box::pin(async move {
            Ok(PullRequest {
                state: PullRequestState::Open,
                merge_sha: None,
                url: format!("https://fake.invalid/pull/{number}"),
            })
        })
    }

    fn squash_pr_number(&self, subject: &str) -> Option<i64> {
        super::GhForge::parse_squash_subject(subject)
    }

    fn pull_request_status<'a>(
        &'a self,
        _dir: &'a Path,
        branch: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>> {
        Box::pin(async move {
            if self.unreachable {
                return Err(ForgeError::Failed("gh is not available".to_owned()));
            }
            self.statuses
                .lock()
                .map(|statuses| statuses.get(branch).cloned())
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(branch: &str) -> PullRequestRequest {
        PullRequestRequest {
            kind: ForgeKind::GitHub,
            worktree: PathBuf::from("/nowhere"),
            remote: "origin".to_owned(),
            branch: branch.to_owned(),
            base: "main".to_owned(),
            draft: true,
            head_sha: "0".repeat(40),
            title: "feat: x".to_owned(),
            body: String::new(),
        }
    }

    #[tokio::test]
    async fn the_fake_numbers_one_pull_request_per_branch() -> Result<(), ForgeError> {
        let forge = FakeForge::default();
        let cancel = CancellationToken::new();
        assert_eq!(forge.open_pull_request(&request("a"), &cancel).await?, 1);
        assert_eq!(forge.open_pull_request(&request("b"), &cancel).await?, 2);
        assert_eq!(forge.open_pull_request(&request("a"), &cancel).await?, 1);
        assert_eq!(forge.opened().len(), 2);
        Ok(())
    }
}
