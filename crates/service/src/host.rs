//! The machine's readings (`host.stats`, OT plan 01a2a1c2): a sampler task keeps the latest one.
//!
//! It samples every [`BUSY_EVERY`] while an agent run is active or a client asked within
//! [`DEMAND_FOR`], and never more often than once a minute ([`IDLE_EVERY`]) otherwise.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ot_api::{HostNotice, HostStats};
use ot_host::{RunToMeasure, Sampler};
use tokio::sync::watch;

use crate::Service;

/// How often to sample while a run is active or a client is watching.
pub(crate) const BUSY_EVERY: Duration = Duration::from_secs(10);
/// How often to sample when nothing is.
pub(crate) const IDLE_EVERY: Duration = Duration::from_secs(60);
/// A `host.stats` call counts as a subscriber for this long.
pub(crate) const DEMAND_FOR: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct HostState {
    sampler: Mutex<Sampler>,
    latest: Mutex<Option<(Instant, HostStats)>>,
    asked_at: Mutex<Option<Instant>>,
    /// The last day of readings (`diagnostics.history`).
    pub(crate) history: Mutex<crate::diagnostics::History>,
    /// For `diagnostics.processes`.
    pub(crate) processes: Mutex<ot_host::ProcessTable>,
    /// The host health conditions, and the notices they raised.
    pub(crate) board: Mutex<crate::host_notices::Board>,
    pub(crate) notices: watch::Sender<Vec<HostNotice>>,
}

impl std::fmt::Debug for HostState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostState")
    }
}

/// Whether the next sample is due: `busy` samples every [`BUSY_EVERY`], otherwise every
/// [`IDLE_EVERY`].
pub(crate) fn due(since_last: Duration, busy: bool) -> bool {
    since_last >= if busy { BUSY_EVERY } else { IDLE_EVERY }
}

impl HostState {
    fn demanded(&self) -> bool {
        self.asked_at
            .lock()
            .ok()
            .and_then(|at| *at)
            .is_some_and(|at| at.elapsed() < DEMAND_FOR)
    }

    fn watching(&self) -> bool {
        self.board.lock().is_ok_and(|board| board.watching())
    }

    fn age(&self) -> Option<Duration> {
        self.latest
            .lock()
            .ok()
            .and_then(|latest| latest.as_ref().map(|(at, _)| at.elapsed()))
    }

    fn take_sample(&self, data_dir: &Path, worktrees: &Path) -> Option<HostStats> {
        let runs: Vec<RunToMeasure> = ot_agents::process::live_runs()
            .into_iter()
            .map(|run| RunToMeasure {
                pid: run.pid,
                program: run.program,
                cwd: run.cwd,
            })
            .collect();
        let stats = self.sampler.lock().ok()?.sample(data_dir, worktrees, &runs);
        if let Ok(mut history) = self.history.lock() {
            history.push(&stats);
        }
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some((Instant::now(), stats.clone()));
        }
        Some(stats)
    }
}

impl Service {
    fn host_paths(&self) -> (PathBuf, PathBuf) {
        let data_dir = self
            .db_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        (data_dir, self.config.worktrees_root.clone())
    }

    pub(crate) async fn sample_host(&self) -> Option<HostStats> {
        let state = Arc::clone(&self.host_state);
        let (data_dir, worktrees) = self.host_paths();
        let stats = tokio::task::spawn_blocking(move || state.take_sample(&data_dir, &worktrees))
            .await
            .ok()
            .flatten()?;
        self.observe_host(&stats, &crate::host_notices::live_owners(), Instant::now())
            .await;
        Some(stats)
    }

    /// `host.stats`: the latest sample, taken now when there is none or it is older than a busy
    /// interval and a half. Counts the caller as a subscriber for a minute.
    pub(crate) async fn host_stats(&self) -> Result<HostStats, ot_api::ApiError> {
        if let Ok(mut asked) = self.host_state.asked_at.lock() {
            *asked = Some(Instant::now());
        }
        let fresh = self
            .host_state
            .age()
            .is_some_and(|age| age < BUSY_EVERY * 3 / 2);
        let cached = fresh
            .then(|| self.host_state.latest.lock().ok())
            .flatten()
            .and_then(|latest| latest.as_ref().map(|(_, stats)| stats.clone()));
        let mut stats = match cached {
            Some(stats) => stats,
            None => self
                .sample_host()
                .await
                .ok_or_else(|| ot_api::ApiError::Internal("could not read the host".to_owned()))?,
        };
        stats.gates = u32::try_from(ot_loop::gates_running()).unwrap_or(u32::MAX);
        Ok(stats)
    }

    /// Keep the latest sample current until `shutdown`.
    pub(crate) async fn host_sample_loop(&self, mut shutdown: watch::Receiver<bool>) {
        while !*shutdown.borrow() {
            let busy = !ot_agents::process::live_runs().is_empty()
                || self.host_state.demanded()
                || self.host_state.watching();
            let since = self.host_state.age().unwrap_or(IDLE_EVERY);
            if due(since, busy) {
                self.sample_host().await;
            }
            tokio::select! {
                () = tokio::time::sleep(BUSY_EVERY) => {}
                _ = shutdown.changed() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_never_samples_faster_than_a_minute() {
        assert!(!due(Duration::from_secs(30), false));
        assert!(due(Duration::from_secs(60), false));
    }

    #[test]
    fn busy_samples_every_ten_seconds() {
        assert!(!due(Duration::from_secs(9), true));
        assert!(due(Duration::from_secs(10), true));
    }
}
