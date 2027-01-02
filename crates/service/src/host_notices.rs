//! Host health notices (OT plan 01a2a1c2): critical memory, a nearly full data or worktree disk,
//! and a load far above the core count, judged from each reading the sampler takes.
//!
//! A notice is raised once its condition has held long enough, is not raised again within its
//! cooldown, and is gone as soon as the condition ends. The thresholds are the
//! `host.noticeThresholds` setting.

use std::time::{Duration, Instant};

use ot_agents::process::RunOwner;
use ot_api::domain::{ChatId, HostThresholds, RunId, SettingKey, SettingsScope, UnixMillis};
use ot_api::{
    ApiError, HostDisk, HostNotice, HostNoticeKind, HostNoticeRun, HostStats, MemoryPressure,
};

use crate::Service;

const GIB: u64 = 1024 * 1024 * 1024;

/// One condition: since when it holds, and the notice it raised.
#[derive(Debug, Default)]
struct Condition {
    since: Option<Instant>,
    last_raised: Option<Instant>,
    active: Option<UnixMillis>,
}

impl Condition {
    fn step(
        &mut self,
        holds: bool,
        hold_for: Duration,
        cooldown: Duration,
        now: Instant,
        at: UnixMillis,
    ) {
        if !holds {
            self.since = None;
            self.active = None;
            return;
        }
        let since = *self.since.get_or_insert(now);
        let cooled = self
            .last_raised
            .is_none_or(|last| now.saturating_duration_since(last) >= cooldown);
        if self.active.is_none() && cooled && now.saturating_duration_since(since) >= hold_for {
            self.active = Some(at);
            self.last_raised = Some(now);
        }
    }
}

/// The three conditions.
#[derive(Debug, Default)]
pub(crate) struct Board {
    memory: Condition,
    disk: Condition,
    load: Condition,
}

impl Board {
    /// Whether a condition holds now, so the sampler looks often enough to time it.
    pub(crate) fn watching(&self) -> bool {
        [&self.memory, &self.disk, &self.load]
            .iter()
            .any(|condition| condition.since.is_some())
    }

    /// Judge one reading taken at `now`, and give the notices that hold, the worst first.
    fn step(
        &mut self,
        stats: &HostStats,
        limits: &HostThresholds,
        now: Instant,
    ) -> Vec<HostNotice> {
        let cooldown = Duration::from_secs(limits.cooldown_minutes.saturating_mul(60));
        let at = stats.sampled_at;
        let critical = stats.memory.pressure == MemoryPressure::Critical;
        let low = shortage(&stats.disks, limits);
        let cores = f64::from(stats.cpu.cores);
        let loaded = cores > 0.0 && stats.cpu.load1 > limits.load_per_core * cores;
        self.memory.step(
            critical,
            Duration::from_secs(limits.memory_seconds),
            cooldown,
            now,
            at,
        );
        self.disk
            .step(low.is_some(), Duration::ZERO, cooldown, now, at);
        self.load.step(
            loaded,
            Duration::from_secs(limits.load_seconds),
            cooldown,
            now,
            at,
        );

        let notice =
            |kind: HostNoticeKind, raised: UnixMillis, title: &str, text: String| HostNotice {
                id: format!("{}-{}", slug(kind), raised.0),
                kind,
                title: title.to_owned(),
                text,
                raised_at: raised,
                run: None,
                chat_id: None,
                automation_id: None,
            };
        let mut notices = Vec::new();
        if let Some(raised) = self.memory.active {
            notices.push(notice(
                HostNoticeKind::Memory,
                raised,
                "Memory is critically low",
                format!(
                    "{} of {} is available.",
                    size(stats.memory.available_bytes),
                    size(stats.memory.total_bytes)
                ),
            ));
        }
        if let (Some(raised), Some(text)) = (self.disk.active, low) {
            notices.push(notice(
                HostNoticeKind::Disk,
                raised,
                "Disk space is low",
                text,
            ));
        }
        if let Some(raised) = self.load.active {
            notices.push(notice(
                HostNoticeKind::Load,
                raised,
                "This machine is overloaded",
                format!(
                    "About {:.0} threads are competing for {} {}, so builds and agents will run slower.",
                    stats.cpu.load1,
                    stats.cpu.cores,
                    if stats.cpu.cores == 1 { "core" } else { "cores" }
                ),
            ));
        }
        notices
    }
}

const fn slug(kind: HostNoticeKind) -> &'static str {
    match kind {
        HostNoticeKind::Memory => "memory",
        HostNoticeKind::Disk => "disk",
        HostNoticeKind::Load => "load",
        HostNoticeKind::SettleScript => "settle",
        HostNoticeKind::AutomationWatch => "watch",
    }
}

fn size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let gib = bytes as f64 / GIB as f64;
    format!("{gib:.1} GB")
}

/// Why the data folder's or worktree root's disk is under the threshold, the fullest first.
fn shortage(disks: &[HostDisk], limits: &HostThresholds) -> Option<String> {
    let low = |disk: &&HostDisk| {
        (disk.holds_data || disk.holds_worktrees)
            && disk.total_bytes > 0
            && (disk.free_bytes < limits.disk_free_gb.saturating_mul(GIB)
                || u128::from(disk.free_bytes) * 100
                    < u128::from(disk.total_bytes) * u128::from(limits.disk_free_percent))
    };
    let disk = disks
        .iter()
        .filter(low)
        .min_by_key(|disk| disk.free_bytes)?;
    Some(format!(
        "Only {} of {} is free on {}. New plan tasks wait until there is at least {} GB and {}% free.",
        size(disk.free_bytes),
        size(disk.total_bytes),
        disk.mount_point,
        limits.disk_free_gb,
        limits.disk_free_percent,
    ))
}

impl Service {
    async fn host_thresholds(&self) -> HostThresholds {
        self.store
            .get_setting(SettingsScope::Global, SettingKey::HostNoticeThresholds)
            .await
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default()
    }

    /// Judge `stats`, taken at `now`, and publish the notices when they changed. `owners` says
    /// what each agent CLI's pid works for.
    #[doc(hidden)]
    pub async fn observe_host(&self, stats: &HostStats, owners: &[(u32, RunOwner)], now: Instant) {
        let limits = self.host_thresholds().await;
        let mut notices = match self.host_state.board.lock() {
            Ok(mut board) => board.step(stats, &limits, now),
            Err(_) => return,
        };
        if let Some(memory) = notices
            .iter_mut()
            .find(|notice| notice.kind == HostNoticeKind::Memory)
        {
            memory.run = self.heaviest_run(stats, owners).await;
        }
        self.host_state.notices.send_if_modified(|held| {
            // These are not judged from a reading: `settle_actions` and `item_watch` end them.
            notices.extend(
                held.iter()
                    .filter(|notice| !notice.kind.is_health())
                    .cloned(),
            );
            let changed = *held != notices;
            if changed {
                *held = notices;
            }
            changed
        });
    }

    /// The notices that hold now.
    #[doc(hidden)]
    pub fn host_notices(&self) -> Vec<HostNotice> {
        self.host_state.notices.borrow().clone()
    }

    pub(crate) fn host_notices_changed(&self) -> tokio::sync::watch::Receiver<Vec<HostNotice>> {
        self.host_state.notices.subscribe()
    }

    /// The run using the most memory among those that can be stopped (`stats.runs` is ranked).
    async fn heaviest_run(
        &self,
        stats: &HostStats,
        owners: &[(u32, RunOwner)],
    ) -> Option<HostNoticeRun> {
        let (run, owner) = stats.runs.iter().find_map(|run| {
            owners
                .iter()
                .find(|(pid, _)| *pid == run.pid)
                .map(|(_, owner)| (run, owner))
        })?;
        let name = self.owner_title(owner).await;
        Some(HostNoticeRun {
            pid: run.pid,
            name: name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| run.program.clone()),
            memory_bytes: run.memory_bytes,
        })
    }

    /// The title of the thread or plan an agent run works for.
    pub(crate) async fn owner_title(&self, owner: &RunOwner) -> Option<String> {
        match owner {
            RunOwner::Chat(id) => match id.parse::<ChatId>() {
                Ok(id) => self
                    .store
                    .get_chat(id)
                    .await
                    .ok()
                    .flatten()
                    .map(|chat| chat.title),
                Err(_) => None,
            },
            RunOwner::PlanRun(id) => match id.parse::<RunId>() {
                Ok(id) => match self.store.get_run(id).await.ok().flatten() {
                    Some(plan_run) => self
                        .store
                        .get_plan(plan_run.plan_id)
                        .await
                        .ok()
                        .flatten()
                        .map(|plan| plan.title),
                    None => None,
                },
                Err(_) => None,
            },
        }
    }

    /// Cancel what the agent CLI `pid` works for, the way its own screen stops it.
    #[doc(hidden)]
    pub async fn stop_host_run(
        &self,
        pid: u32,
        owners: &[(u32, RunOwner)],
    ) -> Result<(), ApiError> {
        let gone = || ApiError::Invalid("that agent run is no longer running".to_owned());
        let owner = owners
            .iter()
            .find(|(owned, _)| *owned == pid)
            .map(|(_, owner)| owner)
            .ok_or_else(gone)?;
        let failed = |err: ot_store::StoreError| ApiError::Internal(err.to_string());
        match owner {
            RunOwner::Chat(id) => {
                let id = id.parse::<ChatId>().map_err(|_| gone())?;
                for child in self.store.running_descendants(id).await.map_err(failed)? {
                    self.store
                        .request_chat_cancel(child)
                        .await
                        .map_err(failed)?;
                }
                self.store.request_chat_cancel(id).await.map_err(failed)?;
            }
            RunOwner::PlanRun(id) => {
                let id = id.parse::<RunId>().map_err(|_| gone())?;
                self.store.request_run_cancel(id).await.map_err(failed)?;
            }
        }
        tracing::info!(pid, ?owner, "stopping the agent run a memory notice named");
        Ok(())
    }

    /// Why a plan run may not start a task: the disk notice's text, judged on a fresh reading
    /// whether or not a notice is up.
    pub(crate) async fn disk_refusal(&self) -> Option<String> {
        let stats = self.sample_host().await?;
        let limits = self.host_thresholds().await;
        shortage(&stats.disks, &limits).map(|why| format!("Disk space is low. {why}"))
    }
}

/// The agent CLIs running now that work for a thread or a plan run.
pub(crate) fn live_owners() -> Vec<(u32, RunOwner)> {
    ot_agents::process::live_runs()
        .into_iter()
        .filter_map(|run| Some((run.pid, run.owner?)))
        .collect()
}

/// The loop's disk check.
#[derive(Debug)]
pub(crate) struct DiskRoom(pub(crate) Service);

impl ot_loop::DiskCheck for DiskRoom {
    fn refusal(&self) -> std::pin::Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
        Box::pin(self.0.disk_refusal())
    }
}
