//! The fake forge: opens nothing anywhere, for tests and local checks.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use ot_store::domain::{ForgeKind, NewRemoteRepository, OwnerKind, RemoteOwner, RemoteRepository};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::remote;
use super::{
    BoxFuture, Forge, ForgeError, PullRequest, PullRequestActivity, PullRequestRequest,
    PullRequestState, PullRequestStatus,
};

/// With this set, a created repository's SSH clone URL is `<value>/<owner>/<name>.git`, so a test
/// can point it at a local bare repository (`file:///...`) that a push lands in.
const SSH_BASE_ENV: &str = "OT_FAKE_FORGE_SSH_BASE";
/// As `OT_FAKE_FORGE_SSH_BASE`, for the HTTPS clone URL.
const HTTPS_BASE_ENV: &str = "OT_FAKE_FORGE_HTTPS_BASE";

fn clone_url(base_env: &str, owner: &str, name: &str) -> Option<String> {
    let base = std::env::var(base_env)
        .ok()
        .filter(|base| !base.is_empty())?;
    Some(format!("{}/{owner}/{name}.git", base.trim_end_matches('/')))
}

/// A pull request the fake opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FakePullRequest {
    pub number: i64,
    #[serde(flatten)]
    pub request: PullRequestRequest,
}

/// A repository listing, owner listing or repository creation the fake was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FakeForgeCall {
    ListRepositories {
        owner: Option<String>,
        query: String,
        limit: usize,
    },
    ListOwners,
    CreateRepository(NewRemoteRepository),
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
    /// What `pull_request` answers, by number; a number not here is an open pull request.
    numbered: Mutex<BTreeMap<i64, PullRequest>>,
    /// What `pull_request_activity` answers, by number; a number not here has none.
    activity: Mutex<BTreeMap<i64, PullRequestActivity>>,
    /// Every number `pull_request` was asked about, in order.
    asked: Mutex<Vec<i64>>,
    /// The error `pull_request` fails with, by number; checked before `numbered`.
    failures: Mutex<BTreeMap<i64, String>>,
    /// Whether the forge cannot be asked at all, as with no `gh` installed.
    unreachable: bool,
    /// Every body edit, in order: the number and the new body.
    edits: Mutex<Vec<(i64, String)>>,
    /// What `pull_request_body` answers, by number; edits replace it.
    bodies: Mutex<BTreeMap<i64, String>>,
    /// Every base change, in order: the number and the new base.
    bases: Mutex<Vec<(i64, String)>>,
    /// Every comment, in order: the number and the text.
    comments: Mutex<Vec<(i64, String)>>,
    /// The error `open_pull_request` fails with, while set.
    refuse_open: Mutex<Option<String>>,
    /// Whether `update_pull_request_body` fails.
    refuse_edits: AtomicBool,
    /// The repositories `list_repositories` answers from, and `create_repository` adds to.
    repositories: Mutex<Vec<RemoteRepository>>,
    /// What `list_owners` answers; empty means one personal owner, `fake-user`.
    owners: Mutex<Vec<RemoteOwner>>,
    /// Every repository call, in order.
    calls: Mutex<Vec<FakeForgeCall>>,
}

impl FakeForge {
    #[must_use]
    pub fn new(log: Option<PathBuf>) -> Self {
        Self {
            log,
            opened: Mutex::default(),
            statuses: Mutex::default(),
            numbered: Mutex::default(),
            activity: Mutex::default(),
            asked: Mutex::default(),
            failures: Mutex::default(),
            unreachable: false,
            edits: Mutex::default(),
            bodies: Mutex::default(),
            bases: Mutex::default(),
            comments: Mutex::default(),
            refuse_open: Mutex::default(),
            refuse_edits: AtomicBool::new(false),
            repositories: Mutex::default(),
            owners: Mutex::default(),
            calls: Mutex::default(),
        }
    }

    /// A fake whose `pull_request_status` and `pull_request` always fail, as with no `gh`
    /// installed.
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

    /// Make pull request `number` answer `state` at `url` when asked by number.
    pub fn set_numbered_pull_request(
        &self,
        number: i64,
        state: PullRequestState,
        url: impl Into<String>,
    ) {
        if let Ok(mut numbered) = self.numbered.lock() {
            let merge_sha = (state == PullRequestState::Merged).then(|| format!("{number:040x}"));
            numbered.insert(
                number,
                PullRequest {
                    state,
                    merge_sha,
                    url: url.into(),
                },
            );
        }
    }

    /// Make `pull_request_activity` answer `activity` for pull request `number`.
    pub fn set_activity(&self, number: i64, activity: PullRequestActivity) {
        if let Ok(mut all) = self.activity.lock() {
            all.insert(number, activity);
        }
    }

    /// Every number `pull_request` was asked about so far, in order.
    #[must_use]
    pub fn asked(&self) -> Vec<i64> {
        self.asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default()
    }

    /// Make `pull_request` answer pull request `number` in `state`, at the fake's own address.
    pub fn set_pull_request_state(&self, number: i64, state: PullRequestState) {
        self.set_numbered_pull_request(
            number,
            state,
            format!("https://fake.invalid/pull/{number}"),
        );
    }

    /// Make `pull_request` fail for pull request `number` with `message`.
    pub fn fail_pull_request(&self, number: i64, message: &str) {
        if let Ok(mut failures) = self.failures.lock() {
            failures.insert(number, message.to_owned());
        }
    }

    /// Make `open_pull_request` fail with `message`, as a refused push does; `None` lets it
    /// open again.
    pub fn refuse_open(&self, message: Option<&str>) {
        if let Ok(mut refusal) = self.refuse_open.lock() {
            *refusal = message.map(str::to_owned);
        }
    }

    /// Every pull request body edit so far, in order: the number and the new body.
    #[must_use]
    pub fn edits(&self) -> Vec<(i64, String)> {
        self.edits
            .lock()
            .map(|edits| edits.clone())
            .unwrap_or_default()
    }

    /// Make `pull_request_body` answer `body` for pull request `number`.
    pub fn set_pull_request_body(&self, number: i64, body: &str) {
        if let Ok(mut bodies) = self.bodies.lock() {
            bodies.insert(number, body.to_owned());
        }
    }

    /// Every pull request base change so far, in order: the number and the new base.
    #[must_use]
    pub fn bases(&self) -> Vec<(i64, String)> {
        self.bases
            .lock()
            .map(|bases| bases.clone())
            .unwrap_or_default()
    }

    /// Every pull request comment so far, in order: the number and the text.
    #[must_use]
    pub fn comments(&self) -> Vec<(i64, String)> {
        self.comments
            .lock()
            .map(|comments| comments.clone())
            .unwrap_or_default()
    }

    /// Make `update_pull_request_body` fail (or work again).
    pub fn refuse_edits(&self, refuse: bool) {
        self.refuse_edits.store(refuse, Ordering::SeqCst);
    }

    /// Make `list_repositories` answer from `repositories`.
    pub fn set_repositories(&self, repositories: Vec<RemoteRepository>) {
        if let Ok(mut held) = self.repositories.lock() {
            *held = repositories;
        }
    }

    /// Make `list_owners` answer `owners`.
    pub fn set_owners(&self, owners: Vec<RemoteOwner>) {
        if let Ok(mut held) = self.owners.lock() {
            *held = owners;
        }
    }

    /// Every repository, owner and creation call made so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<FakeForgeCall> {
        self.calls
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }

    fn record(&self, call: FakeForgeCall) -> Result<(), ForgeError> {
        if self.unreachable {
            return Err(ForgeError::Failed("gh is not available".to_owned()));
        }
        self.calls
            .lock()
            .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?
            .push(call);
        Ok(())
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
        Box::pin(async move {
            let refusal = self.refuse_open.lock().ok().and_then(|r| r.clone());
            match refusal {
                Some(message) => Err(ForgeError::Failed(message)),
                None => self.open(request),
            }
        })
    }

    fn pull_request<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequest, ForgeError>> {
        Box::pin(async move {
            if let Ok(mut asked) = self.asked.lock() {
                asked.push(number);
            }
            if self.unreachable {
                return Err(ForgeError::Failed(
                    "the fake forge is unreachable".to_owned(),
                ));
            }
            let failure = self
                .failures
                .lock()
                .ok()
                .and_then(|failures| failures.get(&number).cloned());
            if let Some(message) = failure {
                return Err(ForgeError::Failed(message));
            }
            let scripted = self
                .numbered
                .lock()
                .ok()
                .and_then(|numbered| numbered.get(&number).cloned());
            Ok(scripted.unwrap_or_else(|| PullRequest {
                state: PullRequestState::Open,
                merge_sha: None,
                url: format!("https://fake.invalid/pull/{number}"),
            }))
        })
    }

    fn pull_request_activity<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestActivity, ForgeError>> {
        Box::pin(async move {
            if self.unreachable {
                return Err(ForgeError::Failed(
                    "the fake forge is unreachable".to_owned(),
                ));
            }
            Ok(self
                .activity
                .lock()
                .ok()
                .and_then(|all| all.get(&number).cloned())
                .unwrap_or_default())
        })
    }

    fn update_pull_request_body<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        body: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async move {
            if self.unreachable || self.refuse_edits.load(Ordering::SeqCst) {
                return Err(ForgeError::Failed(
                    "the fake forge refuses edits".to_owned(),
                ));
            }
            self.edits
                .lock()
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?
                .push((number, body.to_owned()));
            if let Ok(mut bodies) = self.bodies.lock() {
                bodies.insert(number, body.to_owned());
            }
            Ok(())
        })
    }

    fn pull_request_body<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, ForgeError>> {
        Box::pin(async move {
            Ok(self
                .bodies
                .lock()
                .ok()
                .and_then(|bodies| bodies.get(&number).cloned())
                .unwrap_or_default())
        })
    }

    fn update_pull_request_base<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        base: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async move {
            if self.unreachable || self.refuse_edits.load(Ordering::SeqCst) {
                return Err(ForgeError::Failed(
                    "the fake forge refuses edits".to_owned(),
                ));
            }
            self.bases
                .lock()
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?
                .push((number, base.to_owned()));
            Ok(())
        })
    }

    fn comment_on_pull_request<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        body: &'a str,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async move {
            if self.unreachable {
                return Err(ForgeError::Failed(
                    "the fake forge is unreachable".to_owned(),
                ));
            }
            self.comments
                .lock()
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?
                .push((number, body.to_owned()));
            Ok(())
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

    fn list_repositories<'a>(
        &'a self,
        owner: Option<&'a str>,
        query: &'a str,
        limit: usize,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteRepository>, ForgeError>> {
        Box::pin(async move {
            self.record(FakeForgeCall::ListRepositories {
                owner: owner.map(str::to_owned),
                query: query.to_owned(),
                limit,
            })?;
            let held = self
                .repositories
                .lock()
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?
                .clone();
            let in_owner = held
                .into_iter()
                .filter(|repo| owner.is_none_or(|owner| repo.owner == owner))
                .collect();
            Ok(remote::narrow(in_owner, query, limit))
        })
    }

    fn list_owners<'a>(
        &'a self,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteOwner>, ForgeError>> {
        Box::pin(async move {
            self.record(FakeForgeCall::ListOwners)?;
            let held = self
                .owners
                .lock()
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?
                .clone();
            if held.is_empty() {
                return Ok(vec![RemoteOwner {
                    id: "fake-user".to_owned(),
                    display: "fake-user".to_owned(),
                    kind: OwnerKind::Personal,
                }]);
            }
            Ok(held)
        })
    }

    fn create_repository<'a>(
        &'a self,
        request: &'a NewRemoteRepository,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RemoteRepository, ForgeError>> {
        Box::pin(async move {
            self.record(FakeForgeCall::CreateRepository(request.clone()))?;
            let owner = request
                .owner
                .clone()
                .unwrap_or_else(|| "fake-user".to_owned());
            let web_url = format!("https://fake.invalid/{owner}/{}", request.name);
            let created = RemoteRepository {
                clone_url_ssh: clone_url(SSH_BASE_ENV, &owner, &request.name)
                    .unwrap_or_else(|| format!("git@fake.invalid:{owner}/{}.git", request.name)),
                clone_url_https: clone_url(HTTPS_BASE_ENV, &owner, &request.name)
                    .unwrap_or_else(|| format!("{web_url}.git")),
                web_url,
                owner,
                name: request.name.clone(),
                private: request.private,
                default_branch: "main".to_owned(),
            };
            self.repositories
                .lock()
                .map_err(|_| ForgeError::Failed("fake forge poisoned".to_owned()))?
                .push(created.clone());
            Ok(created)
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
            own_history: "0".repeat(40),
            recorded_heads: Vec::new(),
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

    #[tokio::test]
    async fn a_body_edit_is_recorded_until_edits_are_refused() {
        let fake = FakeForge::default();
        let cancel = CancellationToken::new();
        fake.update_pull_request_body(Path::new("/nowhere"), 3, "body", &cancel)
            .await
            .expect("edit");
        assert_eq!(fake.edits(), [(3, "body".to_owned())]);
        fake.refuse_edits(true);
        assert!(
            fake.update_pull_request_body(Path::new("/nowhere"), 3, "more", &cancel)
                .await
                .is_err()
        );
        assert_eq!(fake.edits().len(), 1);
    }
}
