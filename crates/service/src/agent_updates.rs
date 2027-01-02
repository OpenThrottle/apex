//! Updating the agent CLIs from apex (`agents.update`) and the newest version each has
//! (`agents.list`'s `latestVersion`), plan 01a2a1c2.
//!
//! The command comes from how the CLI was installed ([`ot_agents::install_method`]): its own
//! updater for a vendor install, `brew upgrade` for Homebrew, `npm install -g` only for a CLI that
//! npm already installed. A CLI whose method is unknown gets no command and is never touched.
//! The newest version is read from the npm registry (one small request, cached for hours); when it
//! cannot be read it is unknown and the update is still offered.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ot_agents::install_method::{self, UpdatePlan};
use ot_api::ApiError;
use ot_api::domain::{AgentInstallKind, AgentStatus, AgentUpdateResult};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::Service;

/// How long a version read from the registry is reused.
const LATEST_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// How long a failed read is not repeated.
const FAILURE_TTL: Duration = Duration::from_secs(10 * 60);
/// How long one read from the registry may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// How long `agents.list` waits for the registry, in all.
const LOOKUP_BUDGET: Duration = Duration::from_millis(2500);
/// An update that takes longer than this is stopped.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The lines of output `agents.update` returns.
const OUTPUT_LINES: usize = 40;

/// What the service keeps for agent updates.
#[derive(Debug, Default)]
pub(crate) struct AgentUpdates {
    http: OnceLock<Option<reqwest::Client>>,
    latest: Mutex<HashMap<String, (Instant, Option<String>)>>,
    running: Mutex<HashSet<String>>,
}

impl AgentUpdates {
    fn http(&self) -> Option<&reqwest::Client> {
        self.http
            // Never a bare `reqwest::Client::builder()`: with no process-wide TLS provider it
            // panics, and `agents.list` then never answers.
            .get_or_init(|| {
                ot_oauth::https_client(REQUEST_TIMEOUT)
                    .inspect_err(|err| tracing::warn!(%err, "cannot read newest agent versions"))
                    .ok()
            })
            .as_ref()
    }

    fn cached(&self, package: &str) -> Option<Option<String>> {
        let latest = self.latest.lock().ok()?;
        let (at, version) = latest.get(package)?;
        let ttl = if version.is_some() {
            LATEST_TTL
        } else {
            FAILURE_TTL
        };
        (at.elapsed() < ttl).then(|| version.clone())
    }

    /// The newest version of npm package `package`, `None` when it cannot be read.
    async fn latest(&self, package: &str) -> Option<String> {
        if let Some(hit) = self.cached(package) {
            return hit;
        }
        let version = self.fetch(package).await;
        if let Ok(mut latest) = self.latest.lock() {
            latest.insert(package.to_owned(), (Instant::now(), version.clone()));
        }
        version
    }

    async fn fetch(&self, package: &str) -> Option<String> {
        let url = format!(
            "https://registry.npmjs.org/{}/latest",
            package.replace('/', "%2F")
        );
        let body: serde_json::Value = self
            .http()?
            .get(url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json()
            .await
            .ok()?;
        body.get("version")?.as_str().map(str::to_owned)
    }
}

/// The npm package whose version is the CLI's newest, for a status.
fn package_of(status: &AgentStatus) -> Option<String> {
    let method = status.install_method.as_ref()?;
    match method.kind {
        AgentInstallKind::Npm | AgentInstallKind::Pnpm | AgentInstallKind::Bun => {
            method.package.clone()
        }
        _ => install_method::npm_package(&status.id).map(str::to_owned),
    }
}

impl Service {
    /// Fill in `latest_version` on the installed agents, reading the registry for the ones not
    /// cached, for at most [`LOOKUP_BUDGET`] in all. Off unless the updater is enabled (`otd`
    /// turns it on), so a test never reaches the network.
    pub(crate) async fn add_latest_versions(&self, statuses: &mut [AgentStatus]) {
        if !self.config.updates.enabled {
            return;
        }
        let lookups = statuses
            .iter()
            .enumerate()
            .filter(|(_, status)| status.installed)
            .filter_map(|(i, status)| package_of(status).map(|package| (i, package)));
        let lookups: Vec<_> = lookups.collect();
        let reads = lookups
            .iter()
            .map(|(i, package)| async move { (*i, self.agent_updates.latest(package).await) });
        let Ok(found) =
            tokio::time::timeout(LOOKUP_BUDGET, futures_util::future::join_all(reads)).await
        else {
            // Whatever finished is cached for the next list.
            for (i, package) in &lookups {
                if let Some(Some(version)) = self.agent_updates.cached(package) {
                    statuses[*i].latest_version = Some(version);
                }
            }
            return;
        };
        for (i, version) in found {
            statuses[i].latest_version = version;
        }
    }

    /// `agents.update`: run the update command for one agent.
    pub(crate) async fn agents_update(
        &self,
        driver: String,
    ) -> Result<AgentUpdateResult, ApiError> {
        let Some(before) = self.drivers.status(&driver).await else {
            return Err(ApiError::Invalid(format!("unknown agent {driver:?}")));
        };
        let (Some(path), Some(method)) = (before.path.as_deref(), before.install_method.as_ref())
        else {
            return Err(ApiError::Invalid(format!(
                "{} is not installed, so there is nothing to update",
                before.name
            )));
        };
        let binary = self
            .drivers
            .get(&driver)
            .and_then(|d| d.binary())
            .map_or_else(|| driver.clone(), |b| b.name.to_owned());
        let Some(plan) =
            install_method::update_plan(method, &driver, &binary, &PathBuf::from(path))
        else {
            return Err(ApiError::Invalid(format!(
                "apex does not know how to update {}: update it the way you installed it",
                before.name
            )));
        };
        if self
            .store
            .has_active_work_for_driver(&driver)
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?
        {
            return Err(ApiError::Invalid(format!(
                "{} has a turn or run in progress: update it when that is done",
                before.name
            )));
        }
        let claimed = self
            .agent_updates
            .running
            .lock()
            .is_ok_and(|mut running| running.insert(driver.clone()));
        if !claimed {
            return Err(ApiError::Invalid(format!(
                "{} is already being updated",
                before.name
            )));
        }
        let ran = run_plan(&plan).await;
        if let Ok(mut running) = self.agent_updates.running.lock() {
            running.remove(&driver);
        }
        let (ok, output) = ran;
        // The CLI changed on disk: look again, with nothing cached.
        self.drivers.forget();
        let after = self.drivers.status(&driver).await;
        Ok(AgentUpdateResult {
            id: driver,
            ok,
            command: plan.display,
            output,
            version_before: before.version,
            version_after: after.and_then(|status| status.version),
        })
    }
}

/// Run `plan` with the daemon's environment; its last lines and whether it exited 0.
async fn run_plan(plan: &UpdatePlan) -> (bool, String) {
    let path = ot_agents::search_path::current();
    let program = ot_platform::program::command(&plan.program, path.as_deref());
    let mut command = tokio::process::Command::from(program);
    command
        .args(&plan.args)
        .env_clear()
        .envs(ot_agents::search_path::host_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return (false, format!("could not start {}: {error}", plan.program)),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    if let Some(out) = child.stdout.take() {
        pump(out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, tx.clone());
    }
    drop(tx);
    let mut tail: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    let work = async {
        while let Some(line) = rx.recv().await {
            if tail.len() == OUTPUT_LINES {
                tail.pop_front();
            }
            tail.push_back(line);
        }
        child.wait().await
    };
    let status = tokio::time::timeout(UPDATE_TIMEOUT, work).await;
    let ok = matches!(&status, Ok(Ok(code)) if code.success());
    if status.is_err() {
        tail.push_back("stopped: it took more than 10 minutes".to_owned());
    }
    (ok, tail.into_iter().collect::<Vec<_>>().join("\n"))
}

/// Send each line `reader` prints to `tx`.
fn pump<R>(reader: R, tx: tokio::sync::mpsc::UnboundedSender<String>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(%line, "agent update");
            if tx.send(line).is_err() {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `otd` installs no process-wide TLS provider, and a client that needs one panics when it is
    /// built. Nothing here may install one, or this proves nothing.
    #[test]
    fn the_registry_client_builds_without_a_process_wide_tls_provider() {
        assert!(rustls::crypto::CryptoProvider::get_default().is_none());
        assert!(AgentUpdates::default().http().is_some());
    }
}
