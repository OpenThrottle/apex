//! `files.search`: the `@` file-mention picker's fuzzy search over registered checkouts, served from
//! the daemon's [`IndexRegistry`] (one lazily built, idle-evicted index per folder). And
//! `checkout.listFiles`: one checkout's whole file list, straight from git.

use std::path::PathBuf;
use std::time::Duration;

use ot_api::domain::CheckoutId;
use ot_api::{
    ApiError, CHECKOUT_FILES_MAX, CheckoutFiles, FileKind, FileMatch, FileSearchParams,
    FileSearchResult, RpcResult,
};
use ot_file_index::{FileKind as IndexKind, RegistryError, SearchOutcome};
use ot_git::{Git, GitError};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

/// The most entries one `files.search` returns, whatever the caller asked for.
pub(crate) const MAX_LIMIT: usize = 200;

/// How often idle indexes are looked for, so one nobody asks about again is still released.
const SWEEP_EVERY: Duration = Duration::from_secs(60);

impl Service {
    /// The files of one checkout: tracked plus untracked-but-not-ignored, sorted, capped at
    /// [`CHECKOUT_FILES_MAX`]. An unknown checkout or a missing folder is `NOT_FOUND`; a folder git
    /// cannot list is `INVALID`.
    pub(crate) async fn list_checkout_files(
        &self,
        checkout_id: CheckoutId,
    ) -> RpcResult<CheckoutFiles> {
        let checkout = self
            .store
            .get_checkout(checkout_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("checkout {checkout_id}")))?;
        let root = PathBuf::from(&checkout.path);
        if !tokio::fs::metadata(&root).await.is_ok_and(|m| m.is_dir()) {
            return Err(ApiError::NotFound(format!("folder of {checkout_id}")).into());
        }
        let list = ot_git::list_files(
            &Git::new("git"),
            &root,
            CHECKOUT_FILES_MAX,
            &CancellationToken::new(),
        )
        .await
        .map_err(|err| match err {
            GitError::Failed(message) => ApiError::Invalid(format!(
                "cannot list the files of {}: {message}",
                checkout.path
            )),
            other => ApiError::Internal(other.to_string()),
        })?;
        Ok(CheckoutFiles {
            paths: list.paths,
            truncated: list.truncated,
        })
    }

    /// Searches the files of `params.checkout_ids`, best first across all of them; the first id (the
    /// working directory) wins ties. An unknown or deregistered checkout id is `NOT_FOUND`. A checkout
    /// whose folder is gone or unreadable is skipped (and logged), so the others still answer; only when
    /// every named checkout is skipped is the result `NOT_FOUND`.
    pub(crate) async fn search_files(
        &self,
        params: FileSearchParams,
    ) -> RpcResult<FileSearchResult> {
        let limit = usize::try_from(params.limit).map_or(MAX_LIMIT, |n| n.min(MAX_LIMIT));

        let mut targets: Vec<(CheckoutId, PathBuf)> = Vec::new();
        for id in params.checkout_ids {
            if targets.iter().any(|(seen, _)| *seen == id) {
                continue;
            }
            let checkout = self
                .store
                .get_checkout(id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::NotFound(format!("checkout {id}")))?;
            targets.push((id, PathBuf::from(checkout.path)));
        }

        let registry = self.file_index.clone();
        let query = params.query;
        let outcomes = tokio::task::spawn_blocking(move || {
            // Each folder's first query may wait on its scan, so ask them side by side.
            std::thread::scope(|scope| {
                let asked: Vec<_> = targets
                    .iter()
                    .map(|(id, root)| {
                        let (registry, query) = (&registry, &query);
                        let task = scope.spawn(move || registry.search(root, query, limit));
                        (*id, task)
                    })
                    .collect();
                asked
                    .into_iter()
                    .map(|(id, task)| {
                        let outcome = task.join().unwrap_or_else(|_| {
                            Err(RegistryError::Watch {
                                path: PathBuf::new(),
                                message: "the search panicked".to_owned(),
                            })
                        });
                        (id, outcome)
                    })
                    .collect::<Vec<_>>()
            })
        })
        .await
        .map_err(|err| ApiError::Internal(format!("the file search did not finish: {err}")))?;

        let mut ranked: Vec<(u32, FileMatch)> = Vec::new();
        let (mut truncated, mut indexing) = (false, false);
        let (asked, mut skipped) = (outcomes.len(), 0_usize);
        let mut first_gone = None;
        for (checkout_id, outcome) in outcomes {
            let SearchOutcome {
                matches,
                truncated: cut,
                indexing: building,
            } = match outcome {
                Ok(outcome) => outcome,
                Err(RegistryError::Root { path, source }) => {
                    tracing::warn!(
                        %checkout_id,
                        path = %path.display(),
                        error = %source,
                        "skipping a checkout whose folder cannot be read"
                    );
                    skipped += 1;
                    first_gone.get_or_insert(checkout_id);
                    continue;
                }
                Err(err @ RegistryError::Watch { .. }) => {
                    return Err(ApiError::Internal(err.to_string()).into());
                }
            };
            truncated |= cut;
            indexing |= building;
            ranked.extend(matches.into_iter().map(|found| {
                let kind = match found.kind {
                    IndexKind::File => FileKind::File,
                    IndexKind::Dir => FileKind::Dir,
                };
                (
                    found.score,
                    FileMatch {
                        checkout_id,
                        path: found.path,
                        kind,
                        match_indices: found.indices,
                    },
                )
            }));
        }
        if let Some(gone) = first_gone.filter(|_| skipped == asked) {
            return Err(ApiError::NotFound(format!("folder of {gone}")).into());
        }
        // Stable, and pushed in checkout order, so equal scores keep the first checkout ahead.
        ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        truncated |= ranked.len() > limit;
        ranked.truncate(limit);
        Ok(FileSearchResult {
            entries: ranked.into_iter().map(|(_, found)| found).collect(),
            truncated,
            indexing,
        })
    }

    /// Evicts idle file indexes on a timer until `shutdown` is set. (Each search also evicts, so this
    /// is only for an index nobody searches again.)
    pub fn spawn_file_index_sweep(
        &self,
        mut shutdown: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let registry = self.file_index.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SWEEP_EVERY);
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        let registry = registry.clone();
                        // Dropping an evicted index stops its watcher, which joins the watcher's thread; keep that off
                        // the runtime.
                        let _ = tokio::task::spawn_blocking(move || registry.sweep()).await;
                    }
                    _ = shutdown.changed() => return,
                }
            }
        })
    }
}
