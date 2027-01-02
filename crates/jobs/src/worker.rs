//! The worker loop: claim, run, heartbeat, settle.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ot_trace::Ending;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;
use tracing::field::Empty;
use uuid::Uuid;

use crate::{Job, Jobs, JobsError, KindFilter, Lease};

/// Why a handler gave up on a job.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct HandlerError {
    pub message: String,
    /// Whether running it again could succeed.
    pub retryable: bool,
}

impl HandlerError {
    /// A failure worth retrying.
    pub fn retry(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
        }
    }

    /// A failure that will happen again.
    pub fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
        }
    }
}

/// Runs claimed jobs. Dispatches on [`Job::kind`] itself. Must be safe to re-run after a crash.
///
/// `cancel` fires when the worker loses the job's lease (another worker owns it now). The handler
/// must stop promptly, killing anything it spawned; whatever it returns is then discarded.
pub trait Handler: Send + Sync + 'static {
    fn handle(
        &self,
        job: Job,
        cancel: CancellationToken,
    ) -> impl Future<Output = Result<(), HandlerError>> + Send;
}

/// Worker timing.
#[derive(Clone, Copy, Debug)]
pub struct WorkerConfig {
    /// How long an idle worker waits for [`Jobs::wake`] before it looks again anyway. The
    /// daemon's [`Jobs::watch_due`] wakes workers sooner for anything due; this is the fallback.
    pub idle_poll: Duration,
    /// How long to wait before retrying a retryable failure.
    pub retry_after: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            idle_poll: Duration::from_secs(5),
            retry_after: Duration::from_secs(5),
        }
    }
}

/// One worker: runs a job at a time until `shutdown` flips to `true`.
#[derive(Debug)]
pub struct Worker<H> {
    jobs: Jobs,
    handler: Arc<H>,
    owner: String,
    config: WorkerConfig,
    kinds: KindFilter,
    slot: Option<Slot>,
}

/// A worker's place in a pool whose size can change while it runs: the worker claims only while
/// `index` is below `open`. One fewer open slot lets the job under way finish and claims nothing
/// more; one more wakes the worker.
#[derive(Debug)]
struct Slot {
    index: usize,
    open: watch::Receiver<usize>,
}

impl<H: Handler> Worker<H> {
    #[must_use]
    pub fn new(jobs: Jobs, handler: Arc<H>, config: WorkerConfig) -> Self {
        let owner = format!("otd-{}-{}", std::process::id(), Uuid::now_v7());
        Self {
            jobs,
            handler,
            owner,
            config,
            kinds: KindFilter::Any,
            slot: None,
        }
    }

    /// Make this worker slot `index` of a pool of which `open` says how many slots are open: it
    /// claims only while `index < *open.borrow()`. Lets a setting size the pool without a restart.
    #[must_use]
    pub fn with_slot(mut self, index: usize, open: watch::Receiver<usize>) -> Self {
        self.slot = Some(Slot { index, open });
        self
    }

    /// Claim only the kinds `kinds` admits.
    #[must_use]
    pub fn with_kinds(mut self, kinds: KindFilter) -> Self {
        self.kinds = kinds;
        self
    }

    /// The lease owner this worker writes.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Claim and run jobs until shutdown. A job already running when shutdown comes is finished
    /// first. After a job it claims again at once; with nothing to claim it waits for a
    /// [`Jobs::wake`] or the idle poll. Database errors are logged and retried the same way.
    ///
    /// A worker with a [`Worker::with_slot`] whose slot is closed claims nothing and waits for
    /// the pool to grow instead.
    pub async fn run(mut self, mut shutdown: watch::Receiver<bool>) {
        let mut due = self.jobs.due();
        while !*shutdown.borrow() {
            if let Some(slot) = &mut self.slot {
                let open = *slot.open.borrow_and_update();
                if slot.index >= open {
                    tokio::select! {
                        changed = slot.open.changed() => {
                            if changed.is_err() {
                                // Nobody can open the slot any more: wait for shutdown.
                                let _ = shutdown.wait_for(|stop| *stop).await;
                            }
                        }
                        _ = shutdown.changed() => {}
                    }
                    continue;
                }
            }
            // Mark the signal seen before claiming, so a wake during the claim is not lost.
            due.borrow_and_update();
            match self.jobs.claim_kinds(&self.owner, &self.kinds).await {
                Ok(Some(lease)) => {
                    self.run_one(lease).await;
                    continue;
                }
                Ok(None) => {}
                Err(err) => tracing::error!(%err, "claiming a job failed"),
            }
            tokio::select! {
                _ = due.changed() => {}
                () = tokio::time::sleep(self.config.idle_poll) => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    async fn run_one(&self, lease: Lease) {
        let job_id = lease.job.id;
        tracing::info!(%job_id, kind = %lease.job.kind, attempt = lease.job.attempts, "job claimed");
        let cancel = CancellationToken::new();
        let heartbeat = tokio::spawn(heartbeat(self.jobs.clone(), lease.clone(), cancel.clone()));
        let ending = Ending::new(tracing::info_span!(
            "job",
            job.kind = %lease.job.kind,
            job.attempt = lease.job.attempts,
            outcome = Empty,
            error_code = Empty,
        ));
        let outcome = self
            .handler
            .handle(lease.job.clone(), cancel.clone())
            .instrument(ending.span().clone())
            .await;
        heartbeat.abort();
        // A handler whose lease was lost stopped early, whatever it returned.
        match &outcome {
            _ if cancel.is_cancelled() => ending.cancelled(),
            Ok(()) => ending.ok(),
            Err(err) if err.retryable => ending.error("retryable"),
            Err(_) => ending.error("fatal"),
        }

        let settled: Result<bool, JobsError> = match &outcome {
            Ok(()) => self.jobs.complete(&lease).await,
            Err(err) => {
                let retry = err.retryable.then_some(self.config.retry_after);
                self.jobs.fail(&lease, &err.message, retry).await
            }
        };
        match settled {
            Ok(true) => tracing::info!(%job_id, ok = outcome.is_ok(), "job settled"),
            Ok(false) => {
                tracing::warn!(%job_id, "lease lost before settling; another worker owns it")
            }
            Err(err) => tracing::error!(%job_id, %err, "settling a job failed"),
        }
    }
}

/// Renew the lease at a third of its length until aborted or lost; losing it cancels `cancel`.
async fn heartbeat(jobs: Jobs, lease: Lease, cancel: CancellationToken) {
    let every = jobs.lease() / 3;
    loop {
        tokio::time::sleep(every).await;
        match jobs.heartbeat(&lease).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!(job_id = %lease.job.id, "lease lost");
                cancel.cancel();
                return;
            }
            Err(err) => tracing::error!(job_id = %lease.job.id, %err, "heartbeat failed"),
        }
    }
}
