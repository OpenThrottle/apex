//! Fetching the embedding model (`model.status`, `model.fetch`, `model.subscribeFetch`).
//!
//! The download is the `model_fetch` daemon job, so it has a lease and a lane of its own and goes
//! on when the client that asked goes away. The `jobs` table has no progress column, so, as for
//! clones, the status and the event stream live in memory ([`ModelFetches`]); there is only ever
//! one fetch, so a second `model.fetch` while one is queued or running joins it. A fetch the
//! daemon's restart cut short is not resumed on its own (the model is never downloaded
//! unasked); fetch again and the `.part` files are picked up where they stopped.
//!
//! Each file is downloaded into a `<model folder>.fetching` folder beside the model's own, as
//! `<file>.part`, resuming with an HTTP `Range` request. A finished file is checked against its
//! compiled-in size and SHA-256 (a mismatch deletes it and downloads once more); only when
//! every file checks out are they renamed into the model's folder, so a failed or cancelled
//! fetch never leaves half a model there.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ot_api::{
    ApiError, ModelFetchEvent, ModelFetchOutcome, ModelFetchProgress, ModelFetchStart,
    ModelFetchState, ModelStatus, RpcResult,
};
use ot_jobs::{HandlerError, Job};
use ot_loop::{Search, SearchQueue};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::Service;

/// The job kind of a model fetch.
pub const MODEL_FETCH: &str = "model_fetch";

/// How many events a slow subscriber may lag behind before it is told to re-read the status.
const EVENT_BUFFER: usize = 256;

/// The least time between two progress events of a running download.
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One file of the model and what it must be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFileSpec {
    /// Relative to the model's folder and to the source's base URL.
    pub path: String,
    pub size: u64,
    /// Lower-case hex SHA-256.
    pub sha256: String,
}

/// Where the model comes from and what it must look like. Tests point it at a local server with
/// small files of their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSource {
    /// Files are requested at `<base_url>/<path>`.
    pub base_url: String,
    /// The pinned revision the checksums belong to, for `model.status`.
    pub revision: String,
    pub files: Vec<ModelFileSpec>,
}

impl ModelSource {
    /// The compiled-in Hugging Face revision and checksums, from `base_url` instead of Hugging
    /// Face when it is given (`OTD_MODEL_URL`).
    #[must_use]
    pub fn pinned(base_url: Option<&str>) -> Self {
        let base_url = base_url
            .map(|url| url.trim().trim_end_matches('/').to_owned())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(ot_search::default_model_url);
        Self {
            base_url,
            revision: ot_search::MODEL_REVISION.to_owned(),
            files: ot_search::MODEL_FILES
                .iter()
                .map(|file| ModelFileSpec {
                    path: file.path.to_owned(),
                    size: file.size,
                    sha256: file.sha256.to_owned(),
                })
                .collect(),
        }
    }

    fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    /// Whether every file is in `dir` at its exact size.
    fn installed(&self, dir: &Path) -> bool {
        self.files.iter().all(|file| {
            std::fs::metadata(dir.join(&file.path))
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size)
        })
    }
}

impl Default for ModelSource {
    fn default() -> Self {
        Self::pinned(None)
    }
}

/// The folder beside `dir` the downloads are kept in.
fn staging_dir(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(".fetching");
    dir.with_file_name(name)
}

#[derive(Debug)]
struct Current {
    state: ModelFetchState,
    progress: Option<ModelFetchProgress>,
    error: Option<String>,
}

#[derive(Debug)]
struct Inner {
    current: Mutex<Current>,
    events: broadcast::Sender<ModelFetchEvent>,
    cancel: Mutex<CancellationToken>,
}

/// The one model fetch this daemon runs: its state and the stream of changes to it. Cheap to
/// clone.
#[derive(Clone, Debug)]
pub(crate) struct ModelFetches {
    inner: Arc<Inner>,
}

impl Default for ModelFetches {
    fn default() -> Self {
        Self {
            inner: Arc::new(Inner {
                current: Mutex::new(Current {
                    state: ModelFetchState::Idle,
                    progress: None,
                    error: None,
                }),
                events: broadcast::channel(EVENT_BUFFER).0,
                cancel: Mutex::new(CancellationToken::new()),
            }),
        }
    }
}

impl ModelFetches {
    /// Take the fetch for a new run, or say one is going already.
    fn begin(&self) -> bool {
        let mut current = lock(&self.inner.current);
        if current.state.is_active() {
            return false;
        }
        current.state = ModelFetchState::Queued;
        current.progress = None;
        current.error = None;
        *lock(&self.inner.cancel) = CancellationToken::new();
        true
    }

    fn token(&self) -> CancellationToken {
        lock(&self.inner.cancel).clone()
    }

    fn current(&self) -> (ModelFetchState, Option<ModelFetchProgress>, Option<String>) {
        let current = lock(&self.inner.current);
        (
            current.state,
            current.progress.clone(),
            current.error.clone(),
        )
    }

    fn state(&self) -> ModelFetchState {
        lock(&self.inner.current).state
    }

    /// Fold `event` into the state and tell every subscriber, in one step, so a subscriber that
    /// joins at any moment sees each event either in its snapshot or on its stream.
    fn emit(&self, event: ModelFetchEvent) {
        let mut current = lock(&self.inner.current);
        match &event {
            ModelFetchEvent::Snapshot { .. } => return,
            ModelFetchEvent::Progress { progress } => {
                current.state = ModelFetchState::Running;
                current.progress = Some(progress.clone());
            }
            ModelFetchEvent::Finished => current.state = ModelFetchState::Completed,
            ModelFetchEvent::Failed { message } => {
                current.state = ModelFetchState::Failed;
                current.error = Some(message.clone());
            }
            ModelFetchEvent::Cancelled => current.state = ModelFetchState::Cancelled,
        }
        // No subscriber is not an error.
        let _ = self.inner.events.send(event);
    }

    /// Stop the fetch: a queued one is settled at once, a running one when its download stops.
    fn cancel(&self) {
        let queued = {
            let current = lock(&self.inner.current);
            if !current.state.is_active() {
                return;
            }
            current.state == ModelFetchState::Queued
        };
        self.token().cancel();
        if queued {
            self.emit(ModelFetchEvent::Cancelled);
        }
    }

    /// The state to start a stream with, and the stream when the fetch is still going.
    pub(crate) fn subscribe(
        &self,
    ) -> (
        ModelFetchState,
        Option<ModelFetchProgress>,
        Option<String>,
        Option<broadcast::Receiver<ModelFetchEvent>>,
    ) {
        let current = lock(&self.inner.current);
        let receiver = current
            .state
            .is_active()
            .then(|| self.inner.events.subscribe());
        (
            current.state,
            current.progress.clone(),
            current.error.clone(),
            receiver,
        )
    }
}

impl Service {
    /// `model.status`.
    pub(crate) fn model_status_now(&self) -> ModelStatus {
        let (state, progress, error) = self.model_fetches.current();
        self.model_status_with(state, progress, error)
    }

    pub(crate) fn model_status_with(
        &self,
        state: ModelFetchState,
        progress: Option<ModelFetchProgress>,
        error: Option<String>,
    ) -> ModelStatus {
        let model = self.search.model_status();
        ModelStatus {
            dir: model.dir.display().to_string(),
            present: model.present,
            size_bytes: model.size_bytes,
            loaded: model.loaded,
            revision: self.config.model_source.revision.clone(),
            source: self.config.model_source.base_url.clone(),
            fetching: state.is_active(),
            state,
            progress,
            error,
        }
    }

    /// `model.fetch`: queue the download, or join the one that is running.
    pub(crate) async fn model_fetch_start(&self) -> RpcResult<ModelFetchStart> {
        let source = &self.config.model_source;
        let outcome = if self.model_fetches.state().is_active() {
            ModelFetchOutcome::Joined
        } else if source.installed(&self.config.model_dir) {
            ModelFetchOutcome::AlreadyPresent
        } else if self.model_fetches.begin() {
            if let Err(err) = self.jobs.enqueue(MODEL_FETCH, &serde_json::json!({})).await {
                let message = format!("could not queue the model fetch: {err}");
                self.model_fetches.emit(ModelFetchEvent::Failed {
                    message: message.clone(),
                });
                return Err(ApiError::Internal(message).into());
            }
            ModelFetchOutcome::Started
        } else {
            ModelFetchOutcome::Joined
        };
        Ok(ModelFetchStart {
            outcome,
            status: self.model_status_now(),
        })
    }

    /// `model.fetchCancel`.
    pub(crate) fn model_fetch_stop(&self) -> ModelStatus {
        self.model_fetches.cancel();
        self.model_status_now()
    }
}

/// Why a fetch did not finish.
#[derive(Debug)]
enum Failure {
    Cancelled,
    Failed(String),
}

impl Failure {
    fn failed(why: impl std::fmt::Display) -> Self {
        Self::Failed(why.to_string())
    }
}

/// Runs the `model_fetch` job.
#[derive(Clone, Debug)]
pub(crate) struct ModelFetchRunner {
    pub(crate) fetches: ModelFetches,
    pub(crate) source: ModelSource,
    pub(crate) dir: PathBuf,
    pub(crate) search: Search,
    pub(crate) queue: SearchQueue,
}

/// What a download tells as it goes.
struct Reporter<'a> {
    fetches: &'a ModelFetches,
    total: u64,
    last: Instant,
}

impl Reporter<'_> {
    fn report(&mut self, phase: &str, file: &str, downloaded: u64, force: bool) {
        if !force && self.last.elapsed() < PROGRESS_EVERY {
            return;
        }
        self.last = Instant::now();
        self.fetches.emit(ModelFetchEvent::Progress {
            progress: ModelFetchProgress {
                phase: phase.to_owned(),
                file: Some(file.to_owned()),
                downloaded_bytes: downloaded,
                total_bytes: self.total,
            },
        });
    }
}

impl ModelFetchRunner {
    pub(crate) async fn handle(
        &self,
        job: Job,
        lease_lost: CancellationToken,
    ) -> Result<(), HandlerError> {
        // Cancelled while it waited, or taken by an earlier job of the same lane.
        if self.fetches.state() != ModelFetchState::Queued {
            return Ok(());
        }
        if job.attempts > 1 {
            let message = "the daemon restarted while the model downloaded; fetch again".to_owned();
            self.fetches.emit(ModelFetchEvent::Failed {
                message: message.clone(),
            });
            return Err(HandlerError::fatal(message));
        }
        let cancel = self.fetches.token();
        // Losing the lease cancels the download like a cancel request does.
        let forward = {
            let token = cancel.clone();
            tokio::spawn(async move {
                lease_lost.cancelled().await;
                token.cancel();
            })
        };
        self.fetches.emit(ModelFetchEvent::Progress {
            progress: ModelFetchProgress {
                phase: "downloading".to_owned(),
                file: None,
                downloaded_bytes: 0,
                total_bytes: self.source.total_bytes(),
            },
        });
        let outcome = self.run(&cancel).await;
        forward.abort();
        match outcome {
            Ok(()) => {
                // The model is on disk: the embedder finds it on its next call, so only the
                // items indexed without vectors need queueing.
                match self.search.backfill().await {
                    Ok(marked) => tracing::info!(marked, "marked items for vector indexing"),
                    Err(err) => tracing::warn!(%err, "could not backfill the search index"),
                }
                if let Err(err) = self.queue.enqueue_if_dirty().await {
                    tracing::warn!(%err, "could not queue search indexing after the model fetch");
                }
                self.fetches.emit(ModelFetchEvent::Finished);
                Ok(())
            }
            Err(Failure::Cancelled) => {
                self.fetches.emit(ModelFetchEvent::Cancelled);
                Ok(())
            }
            Err(Failure::Failed(message)) => {
                tracing::warn!(%message, "model fetch failed");
                self.fetches.emit(ModelFetchEvent::Failed {
                    message: message.clone(),
                });
                Err(HandlerError::fatal(message))
            }
        }
    }

    async fn run(&self, cancel: &CancellationToken) -> Result<(), Failure> {
        let client = ot_oauth::download_client(Duration::from_secs(30), Duration::from_secs(60))
            .map_err(Failure::failed)?;
        let staging = staging_dir(&self.dir);
        let mut reporter = Reporter {
            fetches: &self.fetches,
            total: self.source.total_bytes(),
            last: Instant::now(),
        };
        let mut done = 0;
        for file in &self.source.files {
            let part = staging.join(format!("{}.part", file.path));
            if let Some(parent) = part.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|err| Failure::failed(format!("{}: {err}", parent.display())))?;
            }
            self.file(&client, file, &part, done, &mut reporter, cancel)
                .await?;
            done += file.size;
        }
        reporter.report("installing", "", done, true);
        // Every file checked out: move them in together.
        for file in &self.source.files {
            let part = staging.join(format!("{}.part", file.path));
            let target = self.dir.join(&file.path);
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|err| Failure::failed(format!("{}: {err}", parent.display())))?;
            }
            tokio::fs::rename(&part, &target)
                .await
                .map_err(|err| Failure::failed(format!("{}: {err}", target.display())))?;
        }
        let _ = tokio::fs::remove_dir_all(&staging).await;
        Ok(())
    }

    /// One file, downloaded and verified; a mismatch downloads it once more.
    async fn file(
        &self,
        client: &reqwest::Client,
        file: &ModelFileSpec,
        part: &Path,
        done: u64,
        reporter: &mut Reporter<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), Failure> {
        for attempt in 1..=2 {
            let url = format!("{}/{}", self.source.base_url, file.path);
            download(client, &url, file, part, done, reporter, cancel).await?;
            reporter.report("verifying", &file.path, done + file.size, true);
            if verify(part, file, cancel).await? {
                return Ok(());
            }
            let _ = tokio::fs::remove_file(part).await;
            if attempt == 2 {
                return Err(Failure::failed(format!(
                    "{} does not match its checksum; the source may have changed",
                    file.path
                )));
            }
            tracing::warn!(file = %file.path, "checksum mismatch, downloading it again");
        }
        Err(Failure::failed("unreachable"))
    }
}

/// Download `url` into `part`, resuming what is there. Does not verify.
async fn download(
    client: &reqwest::Client,
    url: &str,
    file: &ModelFileSpec,
    part: &Path,
    done: u64,
    reporter: &mut Reporter<'_>,
    cancel: &CancellationToken,
) -> Result<(), Failure> {
    let io = |err: std::io::Error| Failure::failed(format!("{}: {err}", part.display()));
    let mut have = tokio::fs::metadata(part).await.map_or(0, |meta| meta.len());
    if have > file.size {
        tokio::fs::remove_file(part).await.map_err(io)?;
        have = 0;
    }
    if have == file.size {
        return Ok(());
    }
    // A server that answers 416 has nothing at that offset: start over once.
    let mut response = loop {
        let mut request = client.get(url);
        if have > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let response = tokio::select! {
            () = cancel.cancelled() => return Err(Failure::Cancelled),
            response = request.send() => response.map_err(|err| Failure::failed(format!("{}: {}", file.path, strip_url(err))))?,
        };
        if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && have > 0 {
            tokio::fs::remove_file(part).await.map_err(io)?;
            have = 0;
            continue;
        }
        break response;
    };
    let append = match response.status() {
        reqwest::StatusCode::PARTIAL_CONTENT => true,
        reqwest::StatusCode::OK => false,
        status => {
            return Err(Failure::failed(format!(
                "{}: the server answered {status}",
                file.path
            )));
        }
    };
    if !append {
        have = 0;
    }
    let mut out = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(part)
        .await
        .map_err(io)?;
    reporter.report("downloading", &file.path, done + have, true);
    loop {
        let chunk = tokio::select! {
            () = cancel.cancelled() => {
                let _ = out.flush().await;
                return Err(Failure::Cancelled);
            }
            chunk = response.chunk() => chunk
                .map_err(|err| Failure::failed(format!("{}: {}", file.path, strip_url(err))))?,
        };
        let Some(chunk) = chunk else { break };
        out.write_all(&chunk).await.map_err(io)?;
        have += chunk.len() as u64;
        reporter.report("downloading", &file.path, done + have.min(file.size), false);
        if have > file.size {
            // More than the pinned size: the check below fails it.
            break;
        }
    }
    out.flush().await.map_err(io)?;
    out.sync_all().await.map_err(io)?;
    if have < file.size {
        // The server ended the body early: keep the part, so the next fetch resumes it.
        return Err(Failure::failed(format!(
            "{}: the download stopped at {have} of {} bytes; fetch again to resume",
            file.path, file.size
        )));
    }
    Ok(())
}

/// A request error's text without its URL (it may carry a mirror's credentials).
fn strip_url(err: reqwest::Error) -> String {
    err.without_url().to_string()
}

/// Whether `part` has the file's exact size and SHA-256.
/// Hashing 137 MB takes a while on a slow disk, so a cancel stops it between reads.
async fn verify(
    part: &Path,
    file: &ModelFileSpec,
    cancel: &CancellationToken,
) -> Result<bool, Failure> {
    use sha2::{Digest as _, Sha256};
    use std::io::Read as _;
    let (part, size, want) = (part.to_owned(), file.size, file.sha256.clone());
    let cancel = cancel.clone();
    let checked = tokio::task::spawn_blocking(move || -> std::io::Result<Option<bool>> {
        let mut input = std::fs::File::open(&part)?;
        if input.metadata()?.len() != size {
            return Ok(Some(false));
        }
        let mut hasher = Sha256::new();
        let mut buffer = vec![0_u8; 1 << 20];
        loop {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        let hex: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Some(hex.eq_ignore_ascii_case(&want)))
    })
    .await
    .map_err(Failure::failed)?
    .map_err(Failure::failed)?;
    checked.ok_or(Failure::Cancelled)
}
