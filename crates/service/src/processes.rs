//! `diagnostics.processes` and `diagnostics.stopProcess` (OT plan 01a2d21b): the processes under
//! `otd`, what each is for, and stopping one.
//!
//! A process is named by its executable and by a title `otd` gave it. Command lines are not read,
//! and neither is the title a terminal's program sets, which can repeat one.

use std::sync::Arc;

use ot_agents::process::RunOwner;
use ot_api::domain::UnixMillis;
use ot_api::{ApiError, ChildProcess, ProcessList, ProcessOwner, RpcResult, TerminalKind};
use ot_host::{Child, ProcessEntry};

use crate::Service;

impl Service {
    /// The process table as it is now, read on a blocking thread.
    async fn process_table(&self) -> Result<Vec<ProcessEntry>, ApiError> {
        let state = Arc::clone(&self.host_state);
        tokio::task::spawn_blocking(move || {
            state.processes.lock().ok().map(|mut table| table.read())
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| ApiError::Internal("could not read the processes".to_owned()))
    }

    pub(crate) async fn diagnostics_processes(&self) -> RpcResult<ProcessList> {
        let table = self.process_table().await?;
        let runs = ot_agents::process::live_runs();
        let browsers = self.browser_pids();
        let tools = ot_devices::tool_pids();
        let mut processes = Vec::new();
        for child in ot_host::children_of(&table, std::process::id()) {
            let Child {
                entry,
                descendants,
                memory_bytes,
                cpu_percent,
            } = child;
            let mut program = entry.program;
            let (owner, title) = if let Some(run) = runs.iter().find(|run| run.pid == entry.pid) {
                // A CLI installed by version has its version for an executable name.
                program.clone_from(&run.program);
                let title = match &run.owner {
                    Some(owner) => self.owner_title(owner).await,
                    None => None,
                };
                (ProcessOwner::Agent, title)
            } else if let Some((_, kind, title)) = self.terminals.by_pid(entry.pid) {
                let owner = match kind {
                    TerminalKind::Action => ProcessOwner::Action,
                    TerminalKind::Shell => ProcessOwner::Terminal,
                };
                (owner, title)
            } else if browsers.contains(&entry.pid) {
                (ProcessOwner::Browser, None)
            } else if tools.contains(&entry.pid) {
                (ProcessOwner::DeviceTool, None)
            } else if program == "caffeinate" {
                (ProcessOwner::KeepAwake, None)
            } else {
                (ProcessOwner::Other, None)
            };
            processes.push(ChildProcess {
                pid: entry.pid,
                program,
                owner,
                title,
                cpu_percent,
                memory_bytes,
                started_at_ms: u64::try_from(entry.started_at.0).unwrap_or_default(),
                descendants,
            });
        }
        Ok(ProcessList { processes })
    }

    /// Whether `pid` is still the process under `otd` that started at `started_at`.
    async fn still_ours(&self, pid: u32, started_at: UnixMillis) -> Result<bool, ApiError> {
        let table = self.process_table().await?;
        Ok(ot_host::is_descendant(
            &table,
            std::process::id(),
            pid,
            started_at,
        ))
    }

    pub(crate) async fn diagnostics_stop_process(
        &self,
        pid: u32,
        started_at_ms: u64,
    ) -> RpcResult<()> {
        let started_at = UnixMillis(i64::try_from(started_at_ms).unwrap_or_default());
        if !self.still_ours(pid, started_at).await? {
            return Err(gone().into());
        }
        let owners: Vec<(u32, RunOwner)> = crate::host_notices::live_owners();
        if owners.iter().any(|(owned, _)| *owned == pid) {
            return Ok(self.stop_host_run(pid, &owners).await?);
        }
        if let Some((terminal, ..)) = self.terminals.by_pid(pid) {
            terminal.request_stop();
            return Ok(());
        }
        Ok(self.signal_process(pid, started_at).await?)
    }

    /// SIGTERM to one process, then SIGKILL if it is still there after the grace an agent gets.
    /// Each signal only once it is seen again to be the same process under `otd`.
    #[cfg(unix)]
    async fn signal_process(&self, pid: u32, started_at: UnixMillis) -> Result<(), ApiError> {
        use nix::errno::Errno;
        use nix::sys::signal::{Signal, kill};

        const LOOK_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

        let target = i32::try_from(pid)
            .ok()
            .filter(|pid| *pid > 0)
            .map(nix::unistd::Pid::from_raw)
            .ok_or_else(gone)?;
        let send = |signal| match kill(target, signal) {
            // It ended on its own meanwhile.
            Ok(()) | Err(Errno::ESRCH) => Ok(()),
            Err(err) => Err(ApiError::Internal(format!("could not stop it: {err}"))),
        };
        if !self.still_ours(pid, started_at).await? {
            return Err(gone());
        }
        tracing::info!(pid, "stopping a process");
        send(Signal::SIGTERM)?;
        let deadline = tokio::time::Instant::now() + ot_agents::process::STOP_GRACE;
        while self.still_ours(pid, started_at).await? {
            if tokio::time::Instant::now() >= deadline {
                // Seen just now by the loop's own check.
                return send(Signal::SIGKILL);
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
        Ok(())
    }

    #[cfg(not(unix))]
    async fn signal_process(&self, _pid: u32, _started_at: UnixMillis) -> Result<(), ApiError> {
        Err(ApiError::Invalid(
            "stopping a process is not supported on this system".to_owned(),
        ))
    }
}

fn gone() -> ApiError {
    ApiError::Invalid("that process is no longer running under otd".to_owned())
}

#[cfg(all(test, unix))]
mod tests;
