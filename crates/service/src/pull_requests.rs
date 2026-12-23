//! `pullRequests.*`: a repository's pull requests from its forge, kept briefly so typing in the
//! composer's `#` menu does not run the forge's CLI at every keystroke (plan 01a29437); a search
//! across every repository, one pull request in full and the writes to it (plan 01a2a1b0), and
//! what the Pull requests page keeps in the store: saved views, draft review comments and viewed
//! marks.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::{
    DraftReviewComment, DraftReviewCommentId, MergeMethod, MergeRequest, NewDraftReviewComment,
    PullRequestCapabilities, PullRequestDetail, PullRequestFilter, PullRequestMergeability,
    PullRequestSearch, PullRequestSearchFailure, PullRequestSort, PullRequestSortOrder,
    PullRequestStack, PullRequestViewId, PullRequestWrite, RepositoryId, RepositoryPullRequest,
    RepositoryPullRequestState, ReviewLineComment, ReviewSubmission, ReviewVerdict,
    SavedPullRequestView, StackActionResult, StackLayerResult, StackLayerStatus, UnixMillis,
    ViewedFile, apply_pull_request_filter, propose_merge_message,
};
use ot_issues::{IssueError, PullRequestForge};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

/// The listing of every pull request of a repository, whatever its state, under the listing
/// cache: a query no one can type.
const ALL_KEY: &str = "\0all";

/// How long a listing is kept.
const TTL_MS: i64 = 30_000;
/// The most listings kept at once.
const KEPT: usize = 200;

type Key = (RepositoryId, String);

/// Listings by repository and query. A failure is never kept: signing in shows at once.
#[derive(Debug, Default)]
pub(crate) struct PullRequestCache(Mutex<HashMap<Key, (UnixMillis, Vec<RepositoryPullRequest>)>>);

impl PullRequestCache {
    fn map(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<Key, (UnixMillis, Vec<RepositoryPullRequest>)>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fresh(&self, key: &Key, now: UnixMillis) -> Option<Vec<RepositoryPullRequest>> {
        let map = self.map();
        let (at, list) = map.get(key)?;
        (now.0.saturating_sub(at.0) < TTL_MS).then(|| list.clone())
    }

    fn keep(&self, key: Key, now: UnixMillis, list: &[RepositoryPullRequest]) {
        let mut map = self.map();
        map.retain(|_, (at, _)| now.0.saturating_sub(at.0) < TTL_MS);
        if map.len() >= KEPT {
            map.clear();
        }
        map.insert(key, (now, list.to_vec()));
    }
}

fn listing_error(err: IssueError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        IssueError::NotFound(what) => ApiError::Invalid(format!("Not found: {what}")).into(),
        other => crate::issues::issue_error(other),
    }
}

/// Pull requests read in full, by repository and number.
#[derive(Debug, Default)]
pub(crate) struct PullRequestDetailCache(
    Mutex<HashMap<(RepositoryId, u64), (UnixMillis, PullRequestDetail)>>,
);

impl PullRequestDetailCache {
    fn map(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<(RepositoryId, u64), (UnixMillis, PullRequestDetail)>>
    {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fresh(&self, key: (RepositoryId, u64), now: UnixMillis) -> Option<PullRequestDetail> {
        let map = self.map();
        let (at, detail) = map.get(&key)?;
        (now.0.saturating_sub(at.0) < TTL_MS).then(|| detail.clone())
    }

    fn keep(&self, key: (RepositoryId, u64), now: UnixMillis, detail: &PullRequestDetail) {
        let mut map = self.map();
        map.retain(|_, (at, _)| now.0.saturating_sub(at.0) < TTL_MS);
        if map.len() >= KEPT {
            map.clear();
        }
        map.insert(key, (now, detail.clone()));
    }

    fn drop_one(&self, key: (RepositoryId, u64)) {
        self.map().remove(&key);
    }
}

impl PullRequestCache {
    /// Forget what was listed for `repository`: a write changed what a listing would say.
    fn drop_repository(&self, repository: RepositoryId) {
        self.map().retain(|(id, _), _| *id != repository);
    }
}

fn detail_error(err: IssueError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        IssueError::NotFound(what) => ApiError::NotFound(what).into(),
        other => crate::issues::issue_error(other),
    }
}

/// The answer for a stack action: what was done, and every layer after a stop marked as left
/// alone.
fn finish_stack(
    stack: &PullRequestStack,
    mut layers: Vec<StackLayerResult>,
    stopped_at: Option<u64>,
) -> StackActionResult {
    for layer in stack.layers.iter().skip(layers.len()) {
        layers.push(StackLayerResult {
            number: layer.number,
            status: StackLayerStatus::NotAttempted,
            detail: Some("not touched: a layer under it stopped the action".to_owned()),
            files: Vec::new(),
        });
    }
    StackActionResult { layers, stopped_at }
}

impl Service {
    /// The adapter for `repository_id`'s forge, with the checkout it needs.
    async fn pull_request_forge(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<Arc<dyn PullRequestForge>> {
        self.pull_request_forge_raw(repository_id)
            .await?
            .map_err(listing_error)
    }

    /// The forge's adapter, or why it cannot be built (kept typed so a caller can tell "not
    /// signed in" from the rest).
    async fn pull_request_forge_raw(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<Result<Arc<dyn PullRequestForge>, IssueError>> {
        let Some(repository) = self
            .store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
        else {
            return Err(ApiError::NotFound(format!("repository {repository_id}")).into());
        };
        let dir = if self
            .issues
            .pull_requests_need_checkout(&repository)
            .await
            .map_err(listing_error)?
        {
            Some(Path::new(&self.primary_checkout(&repository).await?.path).to_path_buf())
        } else {
            None
        };
        Ok(self.issues.pull_requests(&repository, dir.as_deref()).await)
    }

    pub(crate) async fn pull_requests_list(
        &self,
        repository_id: RepositoryId,
        query: Option<String>,
    ) -> RpcResult<Vec<RepositoryPullRequest>> {
        let query = query.unwrap_or_default().trim().to_owned();
        let key = (repository_id, query);
        if let Some(kept) = self.pull_requests.fresh(&key, self.now()) {
            return Ok(kept);
        }
        let source = self.pull_request_forge(repository_id).await?;
        let found = source
            .pull_requests(&key.1, &CancellationToken::new())
            .await
            .map_err(listing_error)?;
        self.pull_requests.keep(key, self.now(), &found);
        Ok(found)
    }

    /// Every pull request of a repository, whatever its state, marked with the repository.
    async fn pull_requests_all(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<Vec<RepositoryPullRequest>> {
        let key = (repository_id, ALL_KEY.to_owned());
        let found = if let Some(kept) = self.pull_requests.fresh(&key, self.now()) {
            kept
        } else {
            let source = self.pull_request_forge(repository_id).await?;
            let found = source
                .all_pull_requests(&CancellationToken::new())
                .await
                .map_err(listing_error)?;
            self.pull_requests.keep(key, self.now(), &found);
            found
        };
        Ok(found
            .into_iter()
            .map(|pull| RepositoryPullRequest {
                repository_id: Some(repository_id),
                ..pull
            })
            .collect())
    }

    pub(crate) async fn pull_requests_search(
        &self,
        filter: Option<PullRequestFilter>,
        sort: Option<PullRequestSort>,
        order: Option<PullRequestSortOrder>,
    ) -> RpcResult<PullRequestSearch> {
        let filter = filter.unwrap_or_default();
        let repositories: Vec<_> = self
            .store
            .list_repositories(false)
            .await
            .map_err(store_error)?
            .into_iter()
            // A repository with no remote has no forge to ask.
            .filter(|repository| repository.remote_url.is_some())
            .filter(|repository| {
                filter.repository_ids.is_empty() || filter.repository_ids.contains(&repository.id)
            })
            .collect();
        let answers = futures_util::future::join_all(repositories.iter().map(|repository| async {
            (repository.id, self.pull_requests_all(repository.id).await)
        }))
        .await;
        let mut pulls = Vec::new();
        let mut failures = Vec::new();
        for (repository_id, answer) in answers {
            match answer {
                Ok(found) => pulls.extend(found),
                Err(err) => failures.push(PullRequestSearchFailure {
                    repository_id,
                    reason: err.message().to_owned(),
                }),
            }
        }
        Ok(PullRequestSearch {
            pull_requests: apply_pull_request_filter(
                pulls,
                &filter,
                sort.unwrap_or_default(),
                order.unwrap_or_default(),
            ),
            failures,
        })
    }

    pub(crate) async fn pull_requests_get(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<PullRequestDetail> {
        let key = (repository_id, number);
        if let Some(kept) = self.pull_request_details.fresh(key, self.now()) {
            return Ok(kept);
        }
        let source = self.pull_request_forge(repository_id).await?;
        let detail = source
            .pull_request_detail(number, &CancellationToken::new())
            .await
            .map_err(detail_error)?;
        let mut detail = detail;
        // A fork's pull request on GitHub may hold its first workflow runs until a maintainer
        // approves them; the forge's listing of runs says how many. Not being able to read it
        // leaves the count unknown, never an error on the page.
        if detail.awaiting_runs.is_none()
            && detail.state == RepositoryPullRequestState::Open
            && let Some(sha) = detail.head.as_ref().and_then(|head| head.sha.clone())
        {
            detail.awaiting_runs = source
                .awaiting_workflow_runs(&sha, &CancellationToken::new())
                .await
                .ok()
                .flatten();
        }
        self.pull_request_details.keep(key, self.now(), &detail);
        Ok(detail)
    }

    /// Open a pull request that reverts merged pull request `number`: its title and body are
    /// written by the text model (the original's title when none is set up). Only a local client
    /// may; the forge sign-in is this machine's.
    pub(crate) async fn pull_requests_revert(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<ot_api::domain::RevertedPullRequest> {
        self.local_only("revert a pull request")?;
        let source = self.pull_request_forge(repository_id).await?;
        if let ot_api::domain::Capability::Unsupported(reason) = &source.capabilities().revert {
            return Err(ApiError::Invalid(reason.clone()).into());
        }
        // Read fresh: a revert only makes sense of what is merged now.
        self.pull_request_details.drop_one((repository_id, number));
        let detail = self.pull_requests_get(repository_id, number).await?;
        if detail.state != RepositoryPullRequestState::Merged {
            return Err(
                ApiError::Invalid("only a merged pull request can be reverted".to_owned()).into(),
            );
        }
        let (title, body) = self.revert_text(&detail).await;
        let made = source
            .revert_pull_request(number, &title, &body, &CancellationToken::new())
            .await;
        self.pull_request_details.drop_one((repository_id, number));
        self.pull_requests.drop_repository(repository_id);
        made.map_err(detail_error)
    }

    /// A pull request's CI jobs: the newest pipeline by stage, the tail of one job's log, or a
    /// retry of one job (GitLab). A retry is the user's, with the sign-in this machine holds.
    pub(crate) async fn pull_requests_ci(
        &self,
        repository_id: RepositoryId,
        number: u64,
        action: ot_api::domain::CiAction,
    ) -> RpcResult<ot_api::domain::CiOutcome> {
        use ot_api::domain::{CiAction, CiOutcome};
        let cancel = CancellationToken::new();
        if matches!(action, CiAction::Retry { .. }) {
            self.local_only("retry a CI job")?;
        }
        let source = self.pull_request_forge(repository_id).await?;
        let outcome = match action {
            CiAction::Jobs => CiOutcome::Jobs {
                pipeline: source
                    .ci_pipeline(number, &cancel)
                    .await
                    .map_err(detail_error)?,
            },
            CiAction::Log { job_id } => CiOutcome::Log {
                log: source
                    .ci_job_log(&job_id, ot_issues::LOG_TAIL_BYTES, &cancel)
                    .await
                    .map_err(detail_error)?,
            },
            CiAction::Retry { job_id } => CiOutcome::Retried {
                job: source
                    .retry_ci_job(&job_id, &cancel)
                    .await
                    .map_err(detail_error)?,
            },
        };
        Ok(outcome)
    }

    /// The title and body of the revert of `detail`: the text model's when one is set up, else
    /// the forge's own wording of it.
    async fn revert_text(&self, detail: &PullRequestDetail) -> (String, String) {
        let fallback = (
            format!("Revert \"{}\"", detail.title),
            format!("Reverts #{}.", detail.number),
        );
        let textgen = &self.textgen_settings.textgen;
        if textgen.generator().is_none() {
            return fallback;
        }
        let files: Vec<&str> = detail.files.iter().map(|f| f.path.as_str()).collect();
        let summary = format!(
            "Revert pull request #{} \"{}\", which is already merged. The revert undoes these files: {}.\n\nThe original description:\n{}",
            detail.number,
            detail.title,
            files.join(", "),
            detail.description.as_deref().unwrap_or("(none)"),
        );
        let context = ot_textgen::TextContext::new(format!("Revert \"{}\"", detail.title))
            .with_details(summary);
        match textgen
            .generate(ot_textgen::TextKind::PullRequest, &context)
            .await
        {
            Some(text) => {
                let pr = ot_textgen::PullRequestText::split(&text);
                if pr.title.is_empty() {
                    fallback
                } else {
                    (pr.title, pr.body)
                }
            }
            None => fallback,
        }
    }

    /// Link each thread to the open pull requests of the branches its checkouts are on (plan
    /// 01a2a1b0): one listing per repository, then one link per thread, repository and branch.
    /// An address the user unlinked is never linked again. A repository whose forge cannot be
    /// read is skipped until the next cycle. Returns how many links it made.
    pub(crate) async fn link_branch_pull_requests(&self) -> usize {
        let branches = match self.store.chat_branches().await {
            Ok(branches) => branches,
            Err(err) => {
                tracing::warn!(%err, "could not list the threads' branches");
                return 0;
            }
        };
        let mut listings: HashMap<RepositoryId, Option<Vec<RepositoryPullRequest>>> =
            HashMap::new();
        let mut linked = 0;
        for entry in branches {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                listings.entry(entry.repository_id)
            {
                let listing = match self.pull_requests_all(entry.repository_id).await {
                    Ok(listing) => Some(listing),
                    Err(err) => {
                        tracing::debug!(repository = %entry.repository_id, reason = err.message(), "no pull requests to link");
                        None
                    }
                };
                slot.insert(listing);
            }
            let Some(Some(listing)) = listings.get(&entry.repository_id) else {
                continue;
            };
            let Some(found) = listing.iter().find(|pull| {
                pull.state == RepositoryPullRequestState::Open
                    && !pull.from_fork
                    && pull.branch == entry.branch
            }) else {
                continue;
            };
            match self
                .store
                .link_branch_pull_request(
                    entry.chat_id,
                    entry.repository_id,
                    &entry.branch,
                    &found.url,
                    i64::try_from(found.number).ok(),
                )
                .await
            {
                Ok(true) => linked += 1,
                Ok(false) => {}
                Err(err) => tracing::warn!(%err, "could not link a pull request to its thread"),
            }
        }
        linked
    }

    /// Link pull request `number` to a thread that started on its head ("Work on PR"). The
    /// thread is already made, so a forge that cannot be read is logged and the link left out.
    pub(crate) async fn link_worktree_pull_request(
        &self,
        chat_id: ot_api::domain::ChatId,
        repository_id: RepositoryId,
        number: u64,
    ) {
        let url = match self.pull_requests_get(repository_id, number).await {
            Ok(detail) if !detail.url.trim().is_empty() => detail.url,
            Ok(_) => return,
            Err(err) => {
                tracing::warn!(?err, number, "could not read the pull request to link it");
                return;
            }
        };
        if let Err(err) = self
            .store
            .upsert_chat_pull_request(chat_id, repository_id, &url, i64::try_from(number).ok())
            .await
        {
            tracing::warn!(%err, number, "could not link the pull request to its thread");
        }
    }

    pub(crate) async fn pull_requests_capabilities(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<PullRequestCapabilities> {
        Ok(self.pull_request_forge(repository_id).await?.capabilities())
    }

    /// Whether this machine holds a sign-in for the repository's forge: the forge is asked for
    /// its list, and only "cannot be asked at all" (no CLI, nobody signed in) counts as not.
    pub(crate) async fn pull_requests_access(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<ot_api::domain::ForgeAccess> {
        use ot_api::domain::ForgeAccess;
        let source = match self.pull_request_forge_raw(repository_id).await? {
            Ok(source) => source,
            Err(IssueError::Unavailable(hint)) => {
                return Ok(ForgeAccess {
                    signed_in: false,
                    hint: Some(hint),
                });
            }
            Err(other) => return Err(listing_error(other)),
        };
        match source.pull_requests("", &CancellationToken::new()).await {
            Err(IssueError::Unavailable(hint)) => Ok(ForgeAccess {
                signed_in: false,
                hint: Some(hint),
            }),
            _ => Ok(ForgeAccess {
                signed_in: true,
                hint: None,
            }),
        }
    }

    pub(crate) async fn pull_requests_write(
        &self,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> RpcResult<()> {
        // A paired phone reviews pull requests (plan 01a2a1b0): it may talk on one, answer a
        // thread and send a review, with the forge sign-in this machine holds. Merging, closing
        // and the rest stay with a local client.
        let talk = matches!(
            write,
            PullRequestWrite::Comment { .. }
                | PullRequestWrite::ReplyToThread { .. }
                | PullRequestWrite::ResolveThread { .. }
                | PullRequestWrite::UnresolveThread { .. }
                | PullRequestWrite::Review(_)
        );
        if !(talk && matches!(self.caller, crate::Caller::Device(_))) {
            self.local_only("write to a pull request")?;
        }
        self.pull_requests_write_as_user(repository_id, number, write)
            .await
    }

    /// The write itself, once whoever asked has been checked.
    pub(crate) async fn pull_requests_write_as_user(
        &self,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> RpcResult<()> {
        let source = self.pull_request_forge(repository_id).await?;
        let done = source
            .write_pull_request(number, &write, &CancellationToken::new())
            .await;
        // A write that failed half way may still have changed the pull request.
        self.pull_request_details.drop_one((repository_id, number));
        self.pull_requests.drop_repository(repository_id);
        done.map_err(detail_error)
    }

    /// The stack `number` belongs to, or none when it stands alone.
    pub(crate) async fn pull_requests_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Option<PullRequestStack>> {
        let all = self.pull_requests_all(repository_id).await?;
        Ok(PullRequestStack::build(&all, number))
    }

    /// The stack `number` belongs to, read fresh from the forge (a stack action never trusts the
    /// 30-second listing).
    async fn fresh_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<PullRequestStack> {
        self.pull_requests.drop_repository(repository_id);
        self.pull_requests_stack(repository_id, number)
            .await?
            .ok_or_else(|| {
                ApiError::Invalid(format!("#{number} is not part of a stack of pull requests"))
                    .into()
            })
    }

    /// Merge a whole stack, bottom layer first. Each layer after the first is pointed at the
    /// stack's base once the one under it has landed, then merged; the first layer that cannot
    /// be merged stops the rest, and the answer names it. `method` falls back to squash, then to
    /// what the forge and repository allow.
    pub(crate) async fn pull_requests_merge_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
        method: Option<MergeMethod>,
        strip_credits: bool,
    ) -> RpcResult<StackActionResult> {
        self.local_only("merge a stack")?;
        let stack = self.fresh_stack(repository_id, number).await?;
        let source = self.pull_request_forge(repository_id).await?;
        let capabilities = source.capabilities();
        if let ot_api::domain::Capability::Unsupported(reason) = &capabilities.merge {
            return Err(ApiError::Invalid(reason.clone()).into());
        }
        let repository = self
            .store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("repository {repository_id}")))?;
        let resolved = self
            .forges
            .resolve(&repository, None)
            .await
            .map_err(|err| ApiError::Invalid(err.to_string()))?;
        let base = stack.base().to_owned();
        let cancel = CancellationToken::new();
        let mut layers: Vec<StackLayerResult> = Vec::new();
        let mut stopped_at = None;
        for (index, layer) in stack.layers.iter().enumerate() {
            let stop = |status, why: String| StackLayerResult {
                number: layer.number,
                status,
                detail: Some(why),
                files: Vec::new(),
            };
            let key = (repository_id, layer.number);
            self.pull_request_details.drop_one(key);
            let detail = match self.pull_requests_get(repository_id, layer.number).await {
                Ok(detail) => detail,
                Err(err) => {
                    layers.push(stop(StackLayerStatus::Failed, err.message().to_owned()));
                    stopped_at = Some(layer.number);
                    break;
                }
            };
            let refusal = if detail.state != RepositoryPullRequestState::Open {
                Some("it is not open any more".to_owned())
            } else if detail.draft == Some(true) {
                Some("it is a draft".to_owned())
            } else if detail.mergeability == Some(PullRequestMergeability::Conflicting) {
                Some(format!(
                    "it conflicts with {}",
                    detail.base.as_ref().map_or("its base", |b| b.name.as_str())
                ))
            } else {
                None
            };
            if let Some(why) = refusal {
                layers.push(stop(
                    StackLayerStatus::Failed,
                    format!("#{} was not merged: {why}", layer.number),
                ));
                stopped_at = Some(layer.number);
                break;
            }
            // The layer under it has landed: it now merges into the stack's base.
            if index > 0 && detail.base.as_ref().is_some_and(|b| b.name != base) {
                let dir = match self.primary_checkout(&repository).await {
                    Ok(checkout) => Path::new(&checkout.path).to_path_buf(),
                    Err(err) => {
                        layers.push(stop(StackLayerStatus::Failed, err.message().to_owned()));
                        stopped_at = Some(layer.number);
                        break;
                    }
                };
                let moved = resolved
                    .forge
                    .update_pull_request_base(&dir, layer.number.cast_signed(), &base, &cancel)
                    .await;
                if let Err(err) = moved {
                    layers.push(stop(
                        StackLayerStatus::Failed,
                        format!("#{} could not be pointed at {base}: {err}", layer.number),
                    ));
                    stopped_at = Some(layer.number);
                    break;
                }
            }
            let allowed: Vec<MergeMethod> = capabilities
                .merge_methods
                .iter()
                .copied()
                .filter(|m| {
                    detail
                        .allowed_merge_methods
                        .as_ref()
                        .is_none_or(|allowed| allowed.contains(m))
                })
                .collect();
            let chosen = method.filter(|m| allowed.contains(m)).or_else(|| {
                [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase]
                    .into_iter()
                    .find(|m| allowed.contains(m))
            });
            let Some(chosen) = chosen else {
                layers.push(stop(
                    StackLayerStatus::Failed,
                    format!(
                        "#{} was not merged: no merge method is allowed here",
                        layer.number
                    ),
                ));
                stopped_at = Some(layer.number);
                break;
            };
            let head_sha = detail.head.as_ref().and_then(|h| h.sha.clone());
            let proposed = propose_merge_message(
                chosen,
                layer.number,
                &detail.title,
                detail.head.as_ref().map(|h| h.name.as_str()),
                &detail.commits,
                strip_credits,
            );
            let request = MergeRequest {
                method: chosen,
                title: proposed.title,
                body: proposed.body,
                head_sha,
            };
            let done = source
                .write_pull_request(layer.number, &PullRequestWrite::Merge(request), &cancel)
                .await;
            self.pull_request_details.drop_one(key);
            self.pull_requests.drop_repository(repository_id);
            match done {
                Ok(()) => layers.push(StackLayerResult {
                    number: layer.number,
                    status: StackLayerStatus::Merged,
                    detail: Some(format!("merged into {base}")),
                    files: Vec::new(),
                }),
                Err(err) => {
                    layers.push(stop(
                        StackLayerStatus::Failed,
                        format!("#{} was not merged: {err}", layer.number),
                    ));
                    stopped_at = Some(layer.number);
                    break;
                }
            }
        }
        Ok(finish_stack(&stack, layers, stopped_at))
    }

    /// Rebase every layer of the stack onto its base now, bottom first, pushing each with
    /// `--force-with-lease`. A conflicting layer is named with its files, and the layers above it
    /// are not touched.
    pub(crate) async fn pull_requests_rebase_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<StackActionResult> {
        self.local_only("rebase a stack")?;
        let stack = self.fresh_stack(repository_id, number).await?;
        let repository = self
            .store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("repository {repository_id}")))?;
        let resolved = self
            .forges
            .resolve(&repository, None)
            .await
            .map_err(|err| ApiError::Invalid(err.to_string()))?;
        let dir = Path::new(&self.primary_checkout(&repository).await?.path).to_path_buf();
        let layers: Vec<ot_loop::StackRebaseLayer> = stack
            .layers
            .iter()
            .map(|l| ot_loop::StackRebaseLayer {
                number: l.number,
                branch: l.branch.clone(),
                base: l.base.clone(),
            })
            .collect();
        let answers = ot_loop::rebase_stack(
            &ot_git::Git::new("git"),
            &dir,
            &resolved.remote,
            &layers,
            &CancellationToken::new(),
        )
        .await;
        // The branches moved, so what was read of them is stale.
        for layer in &stack.layers {
            self.pull_request_details
                .drop_one((repository_id, layer.number));
        }
        self.pull_requests.drop_repository(repository_id);
        let mut stopped_at = None;
        let results = stack
            .layers
            .iter()
            .zip(answers)
            .map(|(layer, answer)| {
                let (status, detail, files) = match answer {
                    ot_loop::LayerRebase::Rebased { old, new } => (
                        StackLayerStatus::Rebased,
                        Some(format!(
                            "{} rebased and pushed ({old} → {new})",
                            layer.branch
                        )),
                        Vec::new(),
                    ),
                    ot_loop::LayerRebase::UpToDate => (
                        StackLayerStatus::UpToDate,
                        Some(format!("{} is already on {}", layer.branch, layer.base)),
                        Vec::new(),
                    ),
                    ot_loop::LayerRebase::Conflict { files, output } => (
                        StackLayerStatus::Conflict,
                        Some(if files.is_empty() {
                            format!("{} conflicts with {}: {output}", layer.branch, layer.base)
                        } else {
                            format!(
                                "{} conflicts with {} in {}; it was left as it was",
                                layer.branch,
                                layer.base,
                                files.join(", ")
                            )
                        }),
                        files,
                    ),
                    ot_loop::LayerRebase::Failed(why) => {
                        (StackLayerStatus::Failed, Some(why), Vec::new())
                    }
                    ot_loop::LayerRebase::NotAttempted => (
                        StackLayerStatus::NotAttempted,
                        Some("not touched: a layer under it stopped the rebase".to_owned()),
                        Vec::new(),
                    ),
                };
                if stopped_at.is_none()
                    && matches!(
                        status,
                        StackLayerStatus::Conflict | StackLayerStatus::Failed
                    )
                {
                    stopped_at = Some(layer.number);
                }
                StackLayerResult {
                    number: layer.number,
                    status,
                    detail,
                    files,
                }
            })
            .collect();
        Ok(finish_stack(&stack, results, stopped_at))
    }

    pub(crate) async fn pull_requests_submit_review(
        &self,
        repository_id: RepositoryId,
        number: u64,
        verdict: ReviewVerdict,
        body: Option<String>,
    ) -> RpcResult<()> {
        self.local_only("submit a review")?;
        let all = self
            .store
            .list_draft_review_comments(repository_id, number)
            .await
            .map_err(store_error)?;
        // A draft written at an earlier head commit is outdated: it stays, unsent, for the user
        // to read and delete, since its line may have moved or changed.
        let head = self
            .pull_requests_get(repository_id, number)
            .await
            .ok()
            .and_then(|detail| detail.head.and_then(|head| head.sha));
        let drafts: Vec<_> = match &head {
            Some(head) => all
                .iter()
                .filter(|d| d.head_sha == *head)
                .cloned()
                .collect(),
            None => all.clone(),
        };
        let mut shas: Vec<&str> = drafts.iter().map(|d| d.head_sha.as_str()).collect();
        shas.dedup();
        if shas.len() > 1 {
            return Err(ApiError::Invalid(
                "These comments were written at different commits of the pull request: delete \
                 the old ones or write them again"
                    .to_owned(),
            )
            .into());
        }
        let review = ReviewSubmission {
            verdict,
            body: body.unwrap_or_default(),
            head_sha: shas.first().map(|sha| (*sha).to_owned()),
            comments: drafts
                .iter()
                .map(|d| ReviewLineComment {
                    path: d.path.clone(),
                    line: d.line,
                    side: d.side,
                    body: d.body.clone(),
                })
                .collect(),
        };
        self.pull_requests_write(repository_id, number, PullRequestWrite::Review(review))
            .await?;
        for draft in &drafts {
            self.store
                .delete_draft_review_comment(draft.id)
                .await
                .map_err(store_error)?;
        }
        Ok(())
    }

    pub(crate) async fn pull_requests_views(&self) -> RpcResult<Vec<SavedPullRequestView>> {
        self.store
            .list_pull_request_views()
            .await
            .map_err(store_error)
    }

    pub(crate) async fn pull_requests_save_view(
        &self,
        id: Option<PullRequestViewId>,
        name: String,
        filter: PullRequestFilter,
        sort: Option<PullRequestSort>,
        order: Option<PullRequestSortOrder>,
    ) -> RpcResult<SavedPullRequestView> {
        self.store
            .save_pull_request_view(
                id,
                &name,
                &filter,
                sort.unwrap_or_default(),
                order.unwrap_or_default(),
            )
            .await
            .map_err(store_error)
    }

    pub(crate) async fn pull_requests_delete_view(&self, id: PullRequestViewId) -> RpcResult<()> {
        self.store
            .delete_pull_request_view(id)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn pull_requests_reorder_views(
        &self,
        ids: Vec<PullRequestViewId>,
    ) -> RpcResult<Vec<SavedPullRequestView>> {
        self.store
            .reorder_pull_request_views(&ids)
            .await
            .map_err(store_error)?;
        self.pull_requests_views().await
    }

    pub(crate) async fn pull_requests_drafts(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Vec<DraftReviewComment>> {
        self.store
            .list_draft_review_comments(repository_id, number)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn pull_requests_add_draft(
        &self,
        draft: NewDraftReviewComment,
    ) -> RpcResult<DraftReviewComment> {
        self.store
            .add_draft_review_comment(draft)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn pull_requests_edit_draft(
        &self,
        id: DraftReviewCommentId,
        body: String,
    ) -> RpcResult<()> {
        self.store
            .edit_draft_review_comment(id, &body)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn pull_requests_delete_draft(
        &self,
        id: DraftReviewCommentId,
    ) -> RpcResult<()> {
        self.store
            .delete_draft_review_comment(id)
            .await
            .map_err(store_error)
    }

    /// The files marked viewed. A mark whose file a push changed since is dropped (the file
    /// reopens). On a forge that keeps the mark itself (GitHub) its state wins both ways: a file
    /// marked on github.com is viewed here, one unmarked there is not. If the forge or the pull
    /// request cannot be read, the local marks are returned as they are.
    pub(crate) async fn pull_requests_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Vec<ViewedFile>> {
        let local = self
            .store
            .list_pull_request_viewed_files(repository_id, number)
            .await
            .map_err(store_error)?;
        let Ok(detail) = self.pull_requests_get(repository_id, number).await else {
            return Ok(local);
        };
        let head = detail.head.as_ref().and_then(|head| head.sha.as_deref());
        let hashes: std::collections::BTreeMap<&str, String> = detail
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.viewed_hash(head)))
            .collect();
        let remote = match self.pull_request_forge(repository_id).await {
            Ok(source) => source
                .remote_viewed_files(number, &CancellationToken::new())
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        };
        let mut kept = Vec::new();
        for mark in local {
            let current = hashes.get(mark.path.as_str());
            let remote_says = remote
                .as_ref()
                .and_then(|files| files.iter().find(|f| f.path == mark.path))
                .map(|f| f.viewed);
            let holds = current.is_none_or(|hash| *hash == mark.hash) && remote_says != Some(false);
            if holds {
                kept.push(mark);
            } else {
                self.store
                    .unmark_pull_request_file_viewed(repository_id, number, &mark.path)
                    .await
                    .map_err(store_error)?;
            }
        }
        for file in remote.iter().flatten().filter(|f| f.viewed) {
            if kept.iter().any(|mark| mark.path == file.path) {
                continue;
            }
            let Some(hash) = hashes.get(file.path.as_str()) else {
                continue;
            };
            kept.push(
                self.store
                    .mark_pull_request_file_viewed(repository_id, number, &file.path, hash)
                    .await
                    .map_err(store_error)?,
            );
        }
        kept.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(kept)
    }

    /// Mark a file viewed, on the forge too when it keeps the mark. The forge is told first: a
    /// failure leaves nothing marked here that is not marked there.
    pub(crate) async fn pull_requests_mark_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
        hash: String,
    ) -> RpcResult<ViewedFile> {
        self.sync_viewed(repository_id, number, &path, true).await?;
        self.store
            .mark_pull_request_file_viewed(repository_id, number, &path, &hash)
            .await
            .map_err(store_error)
    }

    async fn sync_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: &str,
        viewed: bool,
    ) -> RpcResult<()> {
        let Ok(source) = self.pull_request_forge(repository_id).await else {
            return Ok(());
        };
        source
            .set_remote_viewed(number, path, viewed, &CancellationToken::new())
            .await
            .map(|_| ())
            .map_err(detail_error)
    }

    pub(crate) async fn pull_requests_unmark_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
    ) -> RpcResult<bool> {
        self.sync_viewed(repository_id, number, &path, false)
            .await?;
        self.store
            .unmark_pull_request_file_viewed(repository_id, number, &path)
            .await
            .map_err(store_error)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jsonrpsee::core::params::ObjectParams;
    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::OtApiServer as _;
    use serde_json::{Value, json};

    use super::*;
    use crate::Config;

    async fn call(
        module: &jsonrpsee::Methods,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = params {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(module.call(method, object).await?)
    }

    #[tokio::test]
    async fn pull_requests_are_listed_and_searched_on_the_fake() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..Config::default()
        };
        let module = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .into_rpc();
        let repo = call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "app" } }),
        )
        .await?;
        let id = repo["id"].clone();
        let numbers = |list: &Value| -> Vec<u64> {
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(|pull| pull["number"].as_u64())
                .collect()
        };
        let open = call(&module, "pullRequests.list", json!({ "repositoryId": id })).await?;
        assert_eq!(numbers(&open), [15, 14, 11]);
        assert_eq!(open[2]["fromFork"], json!(true));
        let merged = call(
            &module,
            "pullRequests.list",
            json!({ "repositoryId": id, "query": "file index" }),
        )
        .await?;
        assert_eq!(numbers(&merged), [12]);
        assert_eq!(merged[0]["state"], json!("merged"));
        assert_eq!(merged[0]["branch"], json!("perf/file-index"));
        let by_number = call(
            &module,
            "pullRequests.list",
            json!({ "repositoryId": id, "query": "#9" }),
        )
        .await?;
        assert_eq!(numbers(&by_number), [9]);
        Ok(())
    }

    async fn fake_module(
        dir: &tempfile::TempDir,
    ) -> anyhow::Result<(jsonrpsee::Methods, Value, Value)> {
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..Config::default()
        };
        let module = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .into_rpc();
        let methods: jsonrpsee::Methods = module.into();
        let mut ids = Vec::new();
        for name in ["app", "lib"] {
            let repo = call(
                &methods,
                "repository.register",
                json!({ "repository": {
                    "name": name,
                    "remoteUrl": format!("https://github.com/acme/{name}"),
                } }),
            )
            .await?;
            ids.push(repo["id"].clone());
        }
        let lib = ids.pop().unwrap_or_default();
        let app = ids.pop().unwrap_or_default();
        Ok((methods, app, lib))
    }

    /// A primary checkout for `app`, which a stack action points a layer's base from.
    async fn with_checkout(
        module: &jsonrpsee::Methods,
        dir: &tempfile::TempDir,
        app: &Value,
    ) -> anyhow::Result<()> {
        let path = dir.path().join("app-checkout");
        std::fs::create_dir_all(&path)?;
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&path)
            .status()?;
        anyhow::ensure!(init.success(), "git init failed");
        call(
            module,
            "checkout.register",
            json!({ "checkout": {
                "repositoryId": app, "kind": "primary", "path": path.to_string_lossy(),
            } }),
        )
        .await?;
        Ok(())
    }

    fn numbers(list: &Value) -> Vec<u64> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter_map(|pull| pull["number"].as_u64())
            .collect()
    }

    #[tokio::test]
    async fn a_threads_branch_links_its_open_pull_request_and_an_unlink_sticks()
    -> anyhow::Result<()> {
        use ot_api::domain::{ChatAccess, CheckoutKind, NewChat, NewCheckout, NewRepository};

        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            run_scheduler: false,
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let store = service.store().clone();
        let primary = dir.path().join("app");
        std::fs::create_dir_all(&primary)?;
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&primary)
            .status()?;
        anyhow::ensure!(init.success(), "git init failed");
        let repository = store
            .register_repository(NewRepository {
                name: "app".to_owned(),
                remote_url: Some("https://github.com/acme/app".to_owned()),
                ..NewRepository::default()
            })
            .await?;
        let checkout = |kind, path: &Path, branch: Option<&str>| NewCheckout {
            repository_id: repository.id,
            kind,
            path: path.to_string_lossy().into_owned(),
            branch: branch.map(str::to_owned),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        };
        store
            .register_checkout(checkout(CheckoutKind::Primary, &primary, None))
            .await?;
        let worktree = store
            .register_checkout(checkout(
                CheckoutKind::Worktree,
                &dir.path().join("app-fix"),
                Some("fix/launch-crash"),
            ))
            .await?;
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![worktree.id],
            })
            .await?;

        assert_eq!(service.link_branch_pull_requests().await, 1);
        let linked = store.chat_pull_requests(chat.id).await?;
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].number, Some(15));
        // The next cycle finds it held.
        assert_eq!(service.link_branch_pull_requests().await, 0);

        store
            .unlink_chat_pull_request(chat.id, &linked[0].url)
            .await?;
        assert_eq!(service.link_branch_pull_requests().await, 0);
        assert!(store.chat_pull_requests(chat.id).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn search_filters_pull_requests_across_every_repository() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (module, app, lib) = fake_module(&dir).await?;
        let search = |filter: Value| {
            let module = module.clone();
            async move { call(&module, "pullRequests.search", json!({ "filter": filter })).await }
        };
        // Open ones only by default, from both repositories.
        let open = search(json!({})).await?;
        let pulls = &open["pullRequests"];
        assert_eq!(pulls.as_array().map(Vec::len), Some(6), "{open}");
        assert!(open["failures"].as_array().is_some_and(Vec::is_empty));
        let in_app: Vec<_> = pulls
            .as_array()
            .into_iter()
            .flatten()
            .filter(|pull| pull["repositoryId"] == app)
            .collect();
        assert_eq!(in_app.len(), 3);

        let only_lib = search(json!({ "repositoryIds": [lib.clone()] })).await?;
        assert_eq!(numbers(&only_lib["pullRequests"]), [15, 14, 11]);
        assert!(
            only_lib["pullRequests"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|pull| pull["repositoryId"] == lib)
        );

        let merged = search(json!({ "state": "merged", "repositoryIds": [app.clone()] })).await?;
        assert_eq!(numbers(&merged["pullRequests"]), [12]);
        let all = search(json!({ "state": "all", "repositoryIds": [app.clone()] })).await?;
        assert_eq!(all["pullRequests"].as_array().map(Vec::len), Some(5));

        let bugs = search(json!({ "labels": ["BUG"] })).await?;
        assert_eq!(numbers(&bugs["pullRequests"]), [15, 15]);
        let by_bob = search(json!({ "author": "BOB" })).await?;
        assert_eq!(numbers(&by_bob["pullRequests"]), [11, 11]);
        let asked = search(json!({ "reviewRequested": "bob" })).await?;
        assert_eq!(numbers(&asked["pullRequests"]), [14, 14]);
        let words = search(json!({ "state": "all", "text": "dark mode" })).await?;
        assert_eq!(numbers(&words["pullRequests"]), [14, 14]);

        let by_number = call(
            &module,
            "pullRequests.search",
            json!({ "filter": { "repositoryIds": [app.clone()] }, "sort": "number", "order": "ascending" }),
        )
        .await?;
        assert_eq!(numbers(&by_number["pullRequests"]), [11, 14, 15]);
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_with_no_remote_or_no_record_is_left_out_of_a_search() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        // No remote: there is no forge to ask, so it is left out.
        call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "scratch" } }),
        )
        .await?;
        let gone = json!("00000000-0000-7000-8000-000000000000");
        let result = call(
            &module,
            "pullRequests.search",
            json!({ "filter": { "repositoryIds": [app.clone(), gone] } }),
        )
        .await?;
        assert_eq!(numbers(&result["pullRequests"]), [15, 14, 11]);
        assert!(
            result["failures"].as_array().is_none_or(Vec::is_empty),
            "an unknown id is skipped, as it is no repository: {result}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn detail_is_read_cached_and_dropped_by_every_write() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        let get = |number: u64| {
            let (module, app) = (module.clone(), app.clone());
            async move {
                call(
                    &module,
                    "pullRequests.get",
                    json!({ "repositoryId": app, "number": number }),
                )
                .await
            }
        };
        let write = |number: u64, write: Value| {
            let (module, app) = (module.clone(), app.clone());
            async move {
                call(
                    &module,
                    "pullRequests.write",
                    json!({ "repositoryId": app, "number": number, "write": write }),
                )
                .await
            }
        };
        let detail = get(15).await?;
        assert_eq!(detail["title"], json!("Fix the crash on launch"));
        assert_eq!(detail["state"], json!("open"));
        assert_eq!(detail["head"]["name"], json!("fix/launch-crash"));
        assert_eq!(detail["files"][0]["path"], json!("src/main.rs"));
        assert_eq!(detail["reviewThreads"][0]["resolved"], json!(false));
        assert!(detail["comments"].as_array().is_some_and(Vec::is_empty));

        // Every write is seen by the very next read, not 30 seconds on.
        write(15, json!({ "kind": "comment", "body": "Looks good" })).await?;
        assert_eq!(get(15).await?["comments"][0]["body"], json!("Looks good"));

        write(
            15,
            json!({ "kind": "review", "verdict": "approve", "body": "Ship it", "comments": [
                { "path": "src/main.rs", "line": 2, "side": "right", "body": "nit" }
            ], "headSha": null }),
        )
        .await?;
        let reviewed = get(15).await?;
        assert_eq!(reviewed["comments"][1]["body"], json!("Ship it"));
        assert_eq!(reviewed["reviewers"][0]["state"], json!("approved"));

        write(
            15,
            json!({ "kind": "replyToThread", "threadId": "thread-15", "body": "Done" }),
        )
        .await?;
        assert_eq!(get(15).await?["comments"][2]["body"], json!("Done"));
        write(
            15,
            json!({ "kind": "resolveThread", "threadId": "thread-15" }),
        )
        .await?;
        assert_eq!(get(15).await?["reviewThreads"][0]["resolved"], json!(true));
        write(
            15,
            json!({ "kind": "unresolveThread", "threadId": "thread-15" }),
        )
        .await?;
        assert_eq!(get(15).await?["reviewThreads"][0]["resolved"], json!(false));

        let merge = json!({ "method": "squash", "title": "Fix the crash (#15)", "body": "", "headSha": null });
        write(15, json!({ "kind": "enableAutoMerge", "method": "squash", "title": "Fix the crash (#15)", "body": "", "headSha": null })).await?;
        assert_eq!(get(15).await?["mergeStatus"], json!("auto-merge enabled"));
        write(15, json!({ "kind": "disableAutoMerge" })).await?;
        assert_eq!(get(15).await?["mergeStatus"], Value::Null);

        write(15, json!({ "kind": "close" })).await?;
        assert_eq!(get(15).await?["state"], json!("closed"));
        write(15, json!({ "kind": "reopen" })).await?;
        assert_eq!(get(15).await?["state"], json!("open"));
        let mut merge_write = merge;
        merge_write["kind"] = json!("merge");
        write(15, merge_write).await?;
        assert_eq!(get(15).await?["state"], json!("merged"));
        // The listing a write changed is not served from before it either.
        let listed = call(&module, "pullRequests.list", json!({ "repositoryId": app })).await?;
        assert_eq!(numbers(&listed), [14, 11]);

        let missing = get(999).await;
        assert!(format!("{missing:?}").contains("999"), "{missing:?}");
        Ok(())
    }

    #[tokio::test]
    async fn writes_are_checked_and_capabilities_name_what_the_forge_can_do() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        let caps = call(
            &module,
            "pullRequests.capabilities",
            json!({ "repositoryId": app }),
        )
        .await?;
        assert_eq!(caps["merge"]["state"], json!("supported"));
        assert_eq!(caps["mergeMethods"], json!(["merge", "squash", "rebase"]));

        let blank = call(
            &module,
            "pullRequests.write",
            json!({ "repositoryId": app, "number": 15, "write": { "kind": "comment", "body": "  " } }),
        )
        .await;
        assert!(blank.is_err(), "{blank:?}");
        let unknown = call(
            &module,
            "pullRequests.write",
            json!({ "repositoryId": app, "number": 999, "write": { "kind": "close" } }),
        )
        .await;
        assert!(unknown.is_err(), "{unknown:?}");
        Ok(())
    }

    #[tokio::test]
    async fn ci_jobs_are_listed_a_log_is_cut_to_its_tail_and_a_retry_restarts_the_job()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        let ask = |action: serde_json::Value| {
            call(
                &module,
                "pullRequests.ci",
                json!({ "repositoryId": app, "number": 15, "action": action }),
            )
        };
        let listed = ask(json!({ "kind": "jobs" })).await?;
        let stages = listed["pipeline"]["stages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let names: Vec<_> = stages.iter().map(|s| s["name"].clone()).collect();
        assert_eq!(names, [json!("build"), json!("test"), json!("deploy")]);
        assert_eq!(stages[1]["jobs"][0]["status"], json!("failed"));

        // The log is far longer than what is read, so only its end comes back.
        let log = ask(json!({ "kind": "log", "jobId": "901" })).await?;
        assert_eq!(log["log"]["truncated"], json!(true));
        let text = log["log"]["text"].as_str().unwrap_or_default();
        assert!(text.len() <= ot_issues::LOG_TAIL_BYTES, "{}", text.len());
        assert!(text.ends_with("ERROR: Job failed: exit code 1"));

        // A retry restarts the failed job; the next read shows the new one running.
        let retried = ask(json!({ "kind": "retry", "jobId": "901" })).await?;
        assert_eq!(retried["job"]["status"], json!("running"));
        let after = ask(json!({ "kind": "jobs" })).await?;
        assert_eq!(
            after["pipeline"]["stages"][1]["jobs"][0]["status"],
            json!("running")
        );
        // A job that passed is not retried.
        assert!(
            ask(json!({ "kind": "retry", "jobId": "900" }))
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_merged_pull_request_is_reverted_and_a_fork_runs_are_approved() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        // An open pull request cannot be reverted; a merged one opens a new pull request.
        let open = call(
            &module,
            "pullRequests.revert",
            json!({ "repositoryId": app, "number": 15 }),
        )
        .await;
        assert!(open.is_err(), "{open:?}");
        let made = call(
            &module,
            "pullRequests.revert",
            json!({ "repositoryId": app, "number": 12 }),
        )
        .await?;
        let number = made["number"].as_u64().unwrap_or_default();
        assert!(number > 15, "{made}");
        let reverted = call(
            &module,
            "pullRequests.get",
            json!({ "repositoryId": app, "number": number }),
        )
        .await?;
        assert_eq!(reverted["state"], json!("open"));
        assert_eq!(
            reverted["title"],
            json!("Revert \"Speed up the file index\"")
        );

        // The fork's runs wait; approving them clears the wait.
        let fork = call(
            &module,
            "pullRequests.get",
            json!({ "repositoryId": app, "number": 11 }),
        )
        .await?;
        assert_eq!(fork["awaitingRuns"], json!(2));
        let head = fork["head"]["sha"].clone();
        call(
            &module,
            "pullRequests.write",
            json!({ "repositoryId": app, "number": 11, "write": { "kind": "approveWorkflowRuns", "headSha": head } }),
        )
        .await?;
        let after = call(
            &module,
            "pullRequests.get",
            json!({ "repositoryId": app, "number": 11 }),
        )
        .await?;
        assert_eq!(after["awaitingRuns"], json!(0));
        Ok(())
    }

    #[tokio::test]
    async fn drafts_become_one_review_and_are_cleared() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        let draft = |sha: &str, body: &str| {
            json!({ "draft": {
                "repositoryId": app, "number": 14, "headSha": sha, "path": "src/main.rs",
                "line": 2, "side": "right", "body": body,
            } })
        };
        // The fake forge's head commit of pull request 14.
        let head = format!("{:040x}", 14);
        let first = call(&module, "pullRequests.addDraft", draft(&head, "first")).await?;
        call(&module, "pullRequests.addDraft", draft(&head, "second")).await?;
        call(
            &module,
            "pullRequests.editDraft",
            json!({ "id": first["id"], "body": "first, edited" }),
        )
        .await?;
        let drafts = call(
            &module,
            "pullRequests.drafts",
            json!({ "repositoryId": app, "number": 14 }),
        )
        .await?;
        assert_eq!(drafts[0]["body"], json!("first, edited"));
        assert_eq!(drafts.as_array().map(Vec::len), Some(2));

        // A draft from an earlier push is outdated: it is not sent, and it is not lost.
        let stale = call(&module, "pullRequests.addDraft", draft("bbb", "stale")).await?;

        call(
            &module,
            "pullRequests.submitReview",
            json!({ "repositoryId": app, "number": 14, "verdict": "requestChanges", "body": "Please fix" }),
        )
        .await?;
        let after = call(
            &module,
            "pullRequests.drafts",
            json!({ "repositoryId": app, "number": 14 }),
        )
        .await?;
        assert_eq!(after.as_array().map(Vec::len), Some(1));
        assert_eq!(after[0]["id"], stale["id"]);
        call(
            &module,
            "pullRequests.deleteDraft",
            json!({ "id": stale["id"] }),
        )
        .await?;
        let detail = call(
            &module,
            "pullRequests.get",
            json!({ "repositoryId": app, "number": 14 }),
        )
        .await?;
        assert_eq!(detail["comments"][0]["body"], json!("Please fix"));
        let states: Vec<_> = detail["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| r["state"].clone())
            .collect();
        assert!(states.contains(&json!("changesRequested")), "{states:?}");
        Ok(())
    }

    #[tokio::test]
    async fn a_stack_is_read_merged_bottom_up_and_stopped_at_the_first_refusal()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        with_checkout(&module, &dir, &app).await?;
        let stack = |number: u64| {
            let (module, app) = (module.clone(), app.clone());
            async move {
                call(
                    &module,
                    "pullRequests.stack",
                    json!({ "repositoryId": app, "number": number }),
                )
                .await
            }
        };
        // #15 is the crash fix on main; #14 is stacked on its branch; #12 stands alone.
        for from in [14, 15] {
            let found = stack(from).await?;
            let numbers: Vec<u64> = found["layers"]
                .as_array()
                .map(|l| l.iter().filter_map(|l| l["number"].as_u64()).collect())
                .unwrap_or_default();
            assert_eq!(numbers, [15, 14], "from #{from}");
            assert_eq!(found["layers"][1]["base"], "fix/launch-crash");
        }
        assert_eq!(stack(11).await?, Value::Null);

        // A conflicting top layer stops the merge there, naming it; the bottom one landed.
        call(
            &module,
            "pullRequests.write",
            json!({ "repositoryId": app, "number": 14,
                "write": { "kind": "comment", "body": "/fake-conflict" } }),
        )
        .await?;
        let first = call(
            &module,
            "pullRequests.mergeStack",
            json!({ "repositoryId": app, "number": 15 }),
        )
        .await?;
        assert_eq!(first["stoppedAt"], 14, "{first}");
        assert_eq!(first["layers"][0]["status"], "merged");
        assert_eq!(first["layers"][1]["status"], "failed");
        assert!(
            first["layers"][1]["detail"]
                .as_str()
                .is_some_and(|d| d.contains("#14") && d.contains("conflicts")),
            "{first}"
        );
        let state = |number: u64| {
            let (module, app) = (module.clone(), app.clone());
            async move {
                call(
                    &module,
                    "pullRequests.get",
                    json!({ "repositoryId": app, "number": number }),
                )
                .await
                .map(|d| d["state"].clone())
            }
        };
        assert_eq!(state(15).await?, "merged");
        assert_eq!(state(14).await?, "open");
        // The merged layer is no longer part of it: #14 stands alone now.
        assert_eq!(stack(14).await?, Value::Null);
        Ok(())
    }

    #[tokio::test]
    async fn a_whole_stack_merges_in_order() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        with_checkout(&module, &dir, &app).await?;
        let done = call(
            &module,
            "pullRequests.mergeStack",
            json!({ "repositoryId": app, "number": 14, "method": "squash" }),
        )
        .await?;
        assert_eq!(done["stoppedAt"], Value::Null, "{done}");
        let statuses: Vec<_> = done["layers"]
            .as_array()
            .map(|l| {
                l.iter()
                    .map(|l| (l["number"].clone(), l["status"].clone()))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            statuses,
            [(json!(15), json!("merged")), (json!(14), json!("merged"))]
        );
        // Nothing is left to merge.
        let again = call(
            &module,
            "pullRequests.mergeStack",
            json!({ "repositoryId": app, "number": 14 }),
        )
        .await;
        assert!(again.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn views_and_viewed_marks_are_saved_through_the_api() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (module, app, _) = fake_module(&dir).await?;
        let view = call(
            &module,
            "pullRequests.saveView",
            json!({ "name": "Mine", "filter": { "author": "alice", "state": "all" }, "sort": "title", "order": "ascending" }),
        )
        .await?;
        assert_eq!(view["filter"]["author"], json!("alice"));
        let taken = call(
            &module,
            "pullRequests.saveView",
            json!({ "name": "mine", "filter": {} }),
        )
        .await;
        assert!(taken.is_err());
        let views = call(&module, "pullRequests.views", json!({})).await?;
        assert_eq!(views[0]["sort"], json!("title"));
        call(
            &module,
            "pullRequests.deleteView",
            json!({ "id": view["id"] }),
        )
        .await?;
        assert!(
            call(&module, "pullRequests.views", json!({}))
                .await?
                .as_array()
                .is_some_and(Vec::is_empty)
        );

        let args = |path: &str| json!({ "repositoryId": app, "number": 15, "path": path });
        let mark = |hash: String| {
            let mut a = args("src/main.rs");
            a["hash"] = json!(hash);
            a
        };
        let viewed_now = || async {
            call(
                &module,
                "pullRequests.viewed",
                json!({ "repositoryId": app, "number": 15 }),
            )
            .await
        };
        // A mark made at a version the file no longer has does not hold: the file reopens.
        call(&module, "pullRequests.markViewed", mark("stale".into())).await?;
        assert!(viewed_now().await?.as_array().is_some_and(Vec::is_empty));
        let detail: PullRequestDetail = serde_json::from_value(
            call(
                &module,
                "pullRequests.get",
                json!({ "repositoryId": app, "number": 15 }),
            )
            .await?,
        )?;
        let file = detail
            .files
            .iter()
            .find(|f| f.path == "src/main.rs")
            .ok_or_else(|| anyhow::anyhow!("no file"))?;
        let hash = file.viewed_hash(detail.head.as_ref().and_then(|h| h.sha.as_deref()));
        call(&module, "pullRequests.markViewed", mark(hash.clone())).await?;
        let viewed = viewed_now().await?;
        assert_eq!(
            (viewed[0]["path"].clone(), viewed[0]["hash"].clone()),
            (json!("src/main.rs"), json!(hash))
        );
        let removed = call(&module, "pullRequests.unmarkViewed", args("src/main.rs")).await?;
        assert_eq!(removed, json!(true));
        Ok(())
    }
    #[tokio::test]
    async fn a_review_guide_is_written_kept_and_goes_stale_on_a_push() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let answer = r#"Here you go: {"summary":"Fixes the launch","steps":[
            {"path":"docs/guide.md","hunk":1,"why":"the docs","lookClosely":null},
            {"path":"src/main.rs","hunk":1,"why":"the fix","lookClosely":"the new comment"},
            {"path":"src/main.rs","hunk":9,"why":"not there"}]}"#;
        service
            .textgen()
            .set_generator(Some(Arc::new(ot_textgen::FakeGenerator::answering(answer))));
        let module = service.into_rpc();
        let repo = call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "app" } }),
        )
        .await?;
        let args = json!({ "repositoryId": repo["id"], "number": 15 });
        assert_eq!(
            call(&module, "pullRequests.guide", args.clone()).await?,
            Value::Null
        );
        let guide = call(&module, "pullRequests.generateGuide", args.clone()).await?;
        let steps = guide["steps"].as_array().cloned().unwrap_or_default();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["path"], json!("docs/guide.md"));
        assert_eq!(steps[1]["lookClosely"], json!("the new comment"));
        let detail: PullRequestDetail =
            serde_json::from_value(call(&module, "pullRequests.get", args.clone()).await?)?;
        assert_eq!(
            guide["headSha"].as_str(),
            detail.head.as_ref().and_then(|h| h.sha.as_deref())
        );
        let kept = call(&module, "pullRequests.guide", args).await?;
        assert_eq!(kept, guide);
        Ok(())
    }
}
