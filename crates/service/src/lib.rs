//! Service layer that implements the api traits for the daemon.
//!
//! [`Service`] implements [`OtApiServer`] over the store and the loop; [`serve`] puts it on a Unix
//! socket and a TCP port, both speaking JSON-RPC over WebSocket so subscriptions work on each.

mod dispatch;
mod rpc;
mod serve;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ot_jobs::KindFilter;
use ot_jobs::{Jobs, JobsError, Worker, WorkerConfig};
use ot_loop::{
    Drivers, FakeForge, Forge, GhForge, HarvestRunner, LedgerHarvests, PlanRunner, PlanRuns,
    RunnerConfig, SEARCH_INDEX, Search, SearchError, SearchQueue,
};
use ot_store::{EVENT_RETENTION_DAYS, Store, StoreError};
use tokio::sync::watch;

use crate::dispatch::Dispatch;

pub use ot_loop::HookConfig;
pub use serve::{Listeners, ServeError, Serving, serve};

/// Where finished runs' branches go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ForgeChoice {
    /// GitHub, through `git push` and `gh pr create --draft`.
    #[default]
    Gh,
    /// Pushes nothing and opens nothing; numbers pull requests from 1. With a path, each one is
    /// appended there as a JSON line. For tests and local checks.
    Fake(Option<PathBuf>),
}

/// Why the daemon's state could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Search(#[from] SearchError),
}

/// How the daemon's parts are tuned. The defaults are for real use; tests shorten them.
#[derive(Clone, Debug)]
pub struct Config {
    /// How long a job lease lasts without a heartbeat, so how soon a crashed run is resumed.
    pub lease: Duration,
    /// The stub run's pause per task.
    pub stub_step: Duration,
    pub worker: WorkerConfig,
    /// How long an interactive run may go without a heartbeat before the sweep settles it `STALE`.
    pub stale_run_after: Duration,
    /// How often the stale-run sweep runs, besides once at startup.
    pub sweep_every: Duration,
    /// Where plan runs create their worktrees.
    pub worktrees_root: PathBuf,
    /// The `ot` binary and daemon socket the agent hooks use; `None` registers no hooks.
    pub hooks: Option<HookConfig>,
    pub forge: ForgeChoice,
    /// The embedding model's folder (nomic-embed-text-v1.5). Need not exist: search is then
    /// full-text only.
    pub model_dir: PathBuf,
    /// How long the embedding model stays in memory without being used.
    pub embedder_idle: Duration,
}

/// `~/.openthrottle/models/nomic-ai/nomic-embed-text-v1.5`, v1's shared model cache (ADR-13).
fn default_model_dir() -> PathBuf {
    std::env::var_os("HOME").map_or_else(
        || PathBuf::from("models/nomic-embed-text-v1.5"),
        |home| ot_loop::default_model_dir(Path::new(&home)),
    )
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lease: Duration::from_secs(30),
            stub_step: Duration::from_secs(1),
            worker: WorkerConfig::default(),
            stale_run_after: Duration::from_secs(15 * 60),
            sweep_every: Duration::from_secs(60),
            worktrees_root: std::env::temp_dir().join("ot-worktrees"),
            hooks: None,
            forge: ForgeChoice::default(),
            model_dir: default_model_dir(),
            embedder_idle: Duration::from_secs(10 * 60),
        }
    }
}

/// The daemon's state. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Service {
    store: Store,
    runs: PlanRuns,
    harvests: LedgerHarvests,
    jobs: Jobs,
    search: Search,
    search_queue: SearchQueue,
    config: Config,
}

impl Service {
    /// Open the database at `path` and wire everything over it.
    pub async fn open(path: &Path, config: Config) -> Result<Self, OpenError> {
        let store = Store::open(path).await?;
        let pruned = store.prune_events(EVENT_RETENTION_DAYS).await?;
        if pruned > 0 {
            tracing::info!(pruned, "pruned events past retention");
        }
        let jobs = Jobs::new(store.pool().clone(), config.lease);
        let runs = PlanRuns::new(store.clone(), jobs.clone());
        let harvests = LedgerHarvests::new(store.clone(), jobs.clone());
        let search = Search::open(store.clone(), &config.model_dir, config.embedder_idle).await?;
        let search_queue = SearchQueue::new(store.clone(), jobs.clone());
        Ok(Self {
            store,
            runs,
            harvests,
            jobs,
            search,
            search_queue,
            config,
        })
    }

    /// Settle `STALE` the open runs nothing will finish: see [`Store::sweep_stale_runs`]. Returns
    /// how many it settled.
    pub async fn sweep_stale_runs(&self) -> Result<usize, StoreError> {
        let settled = self
            .store
            .sweep_stale_runs(self.config.stale_run_after)
            .await?;
        for run in &settled {
            tracing::warn!(
                run_id = %run.id,
                reason = run.settled_reason.as_deref().unwrap_or(""),
                "settled a stale run"
            );
        }
        Ok(settled.len())
    }

    /// Start the job worker and the stale-run sweep. Both stop, the worker after finishing any
    /// job in hand, once `shutdown` is `true`.
    ///
    /// First releases every run another (dead) worker left `RUNNING`, so a crash is recovered at
    /// once rather than after its lease. The caller must hold the data-folder lock: that is what
    /// proves no other daemon is alive to own those runs.
    pub async fn spawn_worker(
        &self,
        shutdown: watch::Receiver<bool>,
    ) -> Result<tokio::task::JoinHandle<()>, JobsError> {
        let forge: Arc<dyn Forge> = match &self.config.forge {
            ForgeChoice::Gh => Arc::new(GhForge::default()),
            ForgeChoice::Fake(log) => Arc::new(FakeForge::new(log.clone())),
        };
        let runner_config = RunnerConfig {
            hooks: self.config.hooks.clone(),
            stub_step: self.config.stub_step,
            ..RunnerConfig::new(self.config.worktrees_root.clone())
        };
        let handler = Arc::new(Dispatch {
            plan_runs: PlanRunner::new(
                self.store.clone(),
                runner_config,
                Drivers::standard(),
                forge,
            ),
            harvests: HarvestRunner::new(self.store.clone()),
            search: self.search.clone(),
        });
        // Two lanes over the one queue: a plan run can take hours, and indexing must not wait
        // behind it, so search jobs have a worker of their own.
        let worker = Worker::new(self.jobs.clone(), Arc::clone(&handler), self.config.worker)
            .with_kinds(KindFilter::Except(vec![SEARCH_INDEX.to_owned()]));
        let search_worker = Worker::new(self.jobs.clone(), handler, self.config.worker)
            .with_kinds(KindFilter::Only(vec![SEARCH_INDEX.to_owned()]));
        // Neither has claimed anything yet, so this releases only what a dead daemon left.
        let released = self.jobs.release_orphans(worker.owner()).await?;
        if released > 0 {
            tracing::warn!(released, "reclaimed runs a crashed daemon left behind");
        }
        // Catch the ledger up with whatever landed while the daemon was down.
        match self.harvests.enqueue_all().await {
            Ok(queued) => tracing::info!(queued, "queued a footer harvest per repository"),
            Err(err) => tracing::warn!(%err, "could not queue the startup footer harvests"),
        }
        // Index whatever the index lacks (a database from before indexing, a lost index), then
        // whatever was marked and not yet indexed when the last daemon stopped.
        match self.search.backfill().await {
            Ok(marked) => tracing::info!(marked, "marked entities missing from the search index"),
            Err(err) => tracing::warn!(%err, "could not backfill the search index"),
        }
        if let Err(err) = self.search_queue.enqueue_if_dirty().await {
            tracing::warn!(%err, "could not queue the startup search indexing");
        }
        // After the orphan release, so a run whose job that release is about to resume is not
        // judged on a half-recovered queue.
        if let Err(err) = self.sweep_stale_runs().await {
            tracing::warn!(%err, "the startup stale-run sweep failed");
        }
        tracing::info!(owner = worker.owner(), "job worker started");
        let service = self.clone();
        let sweep_shutdown = shutdown.clone();
        let wake_shutdown = shutdown.clone();
        let search_shutdown = shutdown.clone();
        let wake_service = self.clone();
        Ok(tokio::spawn(async move {
            tokio::join!(
                worker.run(shutdown),
                search_worker.run(search_shutdown),
                service.sweep_loop(sweep_shutdown),
                wake_service.search_wake_loop(wake_shutdown),
            );
        }))
    }

    /// Queue the indexing job after each write that changed indexed text.
    async fn search_wake_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let wake = self.store.search_wake();
        while !*shutdown.borrow() {
            tokio::select! {
                () = wake.notified() => {
                    if let Err(err) = self.search_queue.enqueue_if_dirty().await {
                        tracing::warn!(%err, "could not queue search indexing");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }

    async fn sweep_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(self.config.sweep_every.max(Duration::from_millis(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await; // the first tick is immediate; startup already swept
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => {
                    if let Err(err) = self.sweep_stale_runs().await {
                        tracing::warn!(%err, "the stale-run sweep failed");
                    }
                    // A mark no wake-up announced (a missed one, a write from before a restart).
                    if let Err(err) = self.search_queue.enqueue_if_dirty().await {
                        tracing::warn!(%err, "could not queue search indexing");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }
}
