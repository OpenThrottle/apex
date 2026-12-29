//! "Update everything" on one linked machine (plan 01a2a1c2): its agent CLIs, then its otd, over
//! that machine's own `agents.update` and `updates.*`, with the track this device follows sent
//! first. The sequence is written against [`Daemon`], so it is tested without a second otd.

use std::future::Future;
use std::time::Duration;

use ot_client::domain::{AgentStatus, AgentUpdateResult, SettingKey, SettingsScope};
use ot_client::version::InstallMethod;
use ot_client::{UpdateState, UpdateStatus};

use crate::client::{AppClient, ClientFailure, FailureKind, Fallible};

/// Said for a machine whose otd has no updater to call.
pub const TOO_OLD: &str = "Update it on that machine once";
/// Said for a link that does not hold `admin`, which installing needs.
pub const NOT_ADMIN: &str =
    "This link cannot install updates: link the machine again with full access.";

/// How often the other machine is asked where it stands.
const POLL: Duration = Duration::from_secs(2);
/// How many times it is asked before giving up: 15 minutes, for a slow download or `brew`.
const POLLS: u32 = 450;

/// Where one machine is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineProgress {
    /// Still going: what it is doing, and the download's percentage.
    Working {
        detail: String,
        percent: Option<u8>,
    },
    /// Done, and what to say: "Updated to 1.3.0", "Up to date".
    Done(String),
    /// Nothing answered.
    Unreachable(String),
    Failed(String),
}

/// What the sequence calls on a machine's daemon.
pub(crate) trait Daemon: Send + Sync {
    fn status(&self) -> impl Future<Output = Fallible<UpdateStatus>> + Send;
    fn set_track(&self, track: &str) -> impl Future<Output = Fallible<()>> + Send;
    fn agents(&self) -> impl Future<Output = Fallible<Vec<AgentStatus>>> + Send;
    fn update_agent(&self, id: &str) -> impl Future<Output = Fallible<AgentUpdateResult>> + Send;
    fn check(&self) -> impl Future<Output = Fallible<UpdateStatus>> + Send;
    fn apply(&self) -> impl Future<Output = Fallible<UpdateStatus>> + Send;
}

impl<T: AppClient> Daemon for T {
    async fn status(&self) -> Fallible<UpdateStatus> {
        self.updates_status().await
    }

    async fn set_track(&self, track: &str) -> Fallible<()> {
        self.set_setting(
            SettingsScope::Global,
            SettingKey::UpdatesTrack,
            serde_json::Value::String(track.to_owned()),
        )
        .await
        .map(drop)
    }

    async fn agents(&self) -> Fallible<Vec<AgentStatus>> {
        self.agents_list().await
    }

    async fn update_agent(&self, id: &str) -> Fallible<AgentUpdateResult> {
        self.agents_update(id.to_owned()).await
    }

    async fn check(&self) -> Fallible<UpdateStatus> {
        self.updates_check(None).await
    }

    async fn apply(&self) -> Fallible<UpdateStatus> {
        self.updates_apply(false).await
    }
}

/// An otd that predates the method: it says so, or (with a local-only method) refuses it.
fn too_old(failure: &ClientFailure) -> bool {
    failure.kind == FailureKind::Forbidden || failure.message.contains("Method not found")
}

/// Whether `agent` has a newer version apex can install. An unknown newest version is worth
/// running the updater for: it does nothing when there is nothing newer.
pub(crate) fn agent_needs_update(agent: &AgentStatus) -> bool {
    agent.installed
        && agent.update_command.is_some()
        && !matches!(
            (
                crate::agents::version_number(agent.version.as_deref()),
                &agent.latest_version,
            ),
            (Some(have), Some(latest)) if have == *latest
        )
}

/// Why an `agents.update` that ran did not work: its last line.
pub(crate) fn agent_failure(result: &AgentUpdateResult) -> String {
    result
        .output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map_or_else(
            || format!("`{}` failed", result.command),
            |line| line.trim().to_owned(),
        )
}

/// Why a state the updater will not move past on its own cannot be installed, if so.
pub(crate) fn cannot_install(status: &UpdateStatus) -> Option<String> {
    match &status.install_method {
        InstallMethod::PackageManager { name } => Some(format!(
            "Updated by {name}: run {}",
            status
                .command
                .as_deref()
                .unwrap_or("its update command there")
        )),
        InstallMethod::Source | InstallMethod::Unknown => {
            Some("This copy was not installed by a release: reinstall it to update it.".to_owned())
        }
        InstallMethod::Dmg | InstallMethod::Homebrew | InstallMethod::Script => None,
    }
}

fn working(detail: impl Into<String>, percent: Option<u8>) -> MachineProgress {
    MachineProgress::Working {
        detail: detail.into(),
        percent,
    }
}

/// Update the machine `connect` reaches, reporting each step; the last report is the outcome.
pub(crate) async fn run<D, C, F>(
    connect: C,
    admin: bool,
    track: &str,
    report: &(dyn Fn(MachineProgress) + Send + Sync),
) where
    D: Daemon,
    C: Fn() -> F + Send + Sync,
    F: Future<Output = Fallible<D>> + Send,
{
    let outcome = sequence(&connect, admin, track, report).await;
    report(outcome);
}

async fn sequence<D, C, F>(
    connect: &C,
    admin: bool,
    track: &str,
    report: &(dyn Fn(MachineProgress) + Send + Sync),
) -> MachineProgress
where
    D: Daemon,
    C: Fn() -> F + Send + Sync,
    F: Future<Output = Fallible<D>> + Send,
{
    use MachineProgress::{Done, Failed, Unreachable};
    let failed = |failure: ClientFailure| {
        if too_old(&failure) {
            Failed(TOO_OLD.to_owned())
        } else if failure.is_unanswered() {
            Unreachable(failure.message)
        } else {
            Failed(failure.message)
        }
    };
    report(working("Connecting", None));
    let daemon = match connect().await {
        Ok(daemon) => daemon,
        Err(failure) => return Unreachable(failure.message),
    };
    // A read every link may make, so "not found" here means the machine has no updater.
    let before = match daemon.status().await {
        Ok(status) => status,
        Err(failure) => return failed(failure),
    };
    if !admin {
        return Failed(NOT_ADMIN.to_owned());
    }
    if let Err(failure) = daemon.set_track(track).await {
        // It has an updater (`updates.status` answered), so a method it does not offer this link
        // is one the link's access leaves out.
        return if failure.message.contains("Method not found") {
            Failed(NOT_ADMIN.to_owned())
        } else {
            failed(failure)
        };
    }

    // The agent CLIs first: a failure is kept and does not stop otd's update.
    let mut agent_failures = Vec::new();
    match daemon.agents().await {
        Ok(agents) => {
            for agent in agents.iter().filter(|agent| agent_needs_update(agent)) {
                report(working(format!("Updating {}", agent.name), None));
                match daemon.update_agent(&agent.id).await {
                    Ok(result) if result.ok => {}
                    Ok(result) => {
                        agent_failures.push(format!("{}: {}", agent.name, agent_failure(&result)));
                    }
                    Err(failure) => {
                        agent_failures.push(format!("{}: {}", agent.name, failure.message));
                    }
                }
            }
        }
        Err(failure) => agent_failures.push(format!("its agents: {}", failure.message)),
    }

    let outcome = update_otd(connect, daemon, before.current_version, report).await;
    match outcome {
        Ok(done) if agent_failures.is_empty() => Done(done),
        Ok(done) => Failed(format!("{done}, but {}", agent_failures.join("; "))),
        Err(failure) => {
            let reason = match failed(failure) {
                Failed(reason) | Unreachable(reason) | Done(reason) => reason,
                MachineProgress::Working { detail, .. } => detail,
            };
            agent_failures.insert(0, reason);
            Failed(agent_failures.join("; "))
        }
    }
}

fn refused(reason: impl Into<String>) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, reason)
}

/// Check, download, install and wait for the new otd to answer. The `Ok` is the outcome's words.
async fn update_otd<D, C, F>(
    connect: &C,
    daemon: D,
    before: String,
    report: &(dyn Fn(MachineProgress) + Send + Sync),
) -> Fallible<String>
where
    D: Daemon,
    C: Fn() -> F + Send + Sync,
    F: Future<Output = Fallible<D>> + Send,
{
    report(working("Checking", None));
    let mut status = daemon.check().await?;
    let mut polls = 0;
    // Until there is something to install.
    let target = loop {
        match &status.state {
            UpdateState::UpToDate => return Ok("Up to date".to_owned()),
            UpdateState::Failed { reason } => return Err(refused(reason.clone())),
            UpdateState::Installing { version, .. } => break version.clone(),
            UpdateState::Ready { version } | UpdateState::Available { version, .. } => {
                if let Some(reason) = cannot_install(&status) {
                    return Err(refused(reason));
                }
                // Homebrew downloads as it installs; the others say Ready once they have.
                if matches!(status.state, UpdateState::Ready { .. })
                    || status.install_method == InstallMethod::Homebrew
                {
                    let version = version.clone();
                    report(working(format!("Installing {version}"), None));
                    match daemon.apply().await {
                        Ok(applied) => {
                            if let UpdateState::Failed { reason } = applied.state {
                                return Err(refused(reason));
                            }
                        }
                        // A long `brew upgrade` or a restart can cut the answer off: ask again.
                        Err(failure) if failure.is_unanswered() => {}
                        Err(failure) => return Err(failure),
                    }
                    break version;
                }
                report(working(format!("Downloading {version}"), None));
            }
            UpdateState::Downloading {
                version,
                received_bytes,
                total_bytes,
            } => report(working(
                format!("Downloading {version}"),
                Some(crate::updates::percent(*received_bytes, *total_bytes)),
            )),
        }
        polls += 1;
        if polls > POLLS {
            return Err(refused("The download did not finish"));
        }
        tokio::time::sleep(POLL).await;
        status = daemon.status().await?;
    };

    // otd stops and starts again: ask until the new one answers.
    let mut restarted = false;
    let mut current = Some(daemon);
    for _ in 0..POLLS {
        tokio::time::sleep(POLL).await;
        if current.is_none() {
            current = connect().await.ok();
        }
        let Some(daemon) = &current else {
            restarted = true;
            continue;
        };
        match daemon.status().await {
            Ok(status) if status.current_version == target => {
                return Ok(format!("Updated to {target}"));
            }
            // That may take hours; it goes on without anyone asking.
            Ok(status) if !status.waiting_for.is_empty() => {
                return Ok(format!(
                    "Installs {target} by itself when these commands finish: {}",
                    status.waiting_for.join(", ")
                ));
            }
            Ok(status) => match status.state {
                UpdateState::Failed { reason } => return Err(refused(reason)),
                UpdateState::Installing { message, .. } => {
                    let detail = if message.is_empty() {
                        format!("Installing {target}")
                    } else {
                        message
                    };
                    report(working(detail, None));
                }
                // It came back as it was: the helper put the old files back.
                _ if restarted => {
                    return Err(refused(format!(
                        "The update to {target} did not take; it is still on {before}"
                    )));
                }
                _ => {}
            },
            Err(_) => {
                restarted = true;
                current = None;
                report(working("Restarting", None));
            }
        }
    }
    Err(refused("It did not come back after the update"))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A machine whose status answers are scripted; `None` is a dropped connection.
    #[derive(Clone, Default)]
    struct Fake {
        statuses: Arc<Mutex<VecDeque<Option<UpdateStatus>>>>,
        calls: Arc<Mutex<Vec<String>>>,
        old: bool,
    }

    impl Fake {
        fn next(&self) -> Fallible<UpdateStatus> {
            self.statuses
                .lock()
                .expect("lock")
                .pop_front()
                .flatten()
                .ok_or_else(|| ClientFailure::unreachable("gone"))
        }

        fn call(&self, what: &str) {
            self.calls.lock().expect("lock").push(what.to_owned());
        }
    }

    impl Daemon for Fake {
        async fn status(&self) -> Fallible<UpdateStatus> {
            if self.old {
                return Err(ClientFailure::new(FailureKind::Other, "Method not found"));
            }
            self.next()
        }
        async fn set_track(&self, track: &str) -> Fallible<()> {
            self.call(&format!("track {track}"));
            Ok(())
        }
        async fn agents(&self) -> Fallible<Vec<AgentStatus>> {
            Ok(Vec::new())
        }
        async fn update_agent(&self, _id: &str) -> Fallible<AgentUpdateResult> {
            Err(ClientFailure::unreachable("unused"))
        }
        async fn check(&self) -> Fallible<UpdateStatus> {
            self.call("check");
            self.next()
        }
        async fn apply(&self) -> Fallible<UpdateStatus> {
            self.call("apply");
            self.next()
        }
    }

    fn status(state: UpdateState, current: &str) -> Option<UpdateStatus> {
        Some(UpdateStatus {
            state,
            current_version: current.to_owned(),
            track: "stable".to_owned(),
            install_method: InstallMethod::Dmg,
            check_automatically: true,
            checked_at: None,
            command: None,
            waiting_for: Vec::new(),
        })
    }

    async fn reports(fake: Fake, admin: bool) -> Vec<MachineProgress> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&seen);
        run(
            || std::future::ready(Ok(fake.clone())),
            admin,
            "nightly",
            &move |progress| into.lock().expect("lock").push(progress),
        )
        .await;
        seen.lock().expect("lock").clone()
    }

    #[tokio::test(start_paused = true)]
    async fn a_machine_downloads_installs_and_comes_back() {
        let version = "1.3.0".to_owned();
        let ready = UpdateState::Ready {
            version: version.clone(),
        };
        let fake = Fake::default();
        fake.statuses.lock().expect("lock").extend([
            status(UpdateState::UpToDate, "1.2.0"),
            status(
                UpdateState::Downloading {
                    version,
                    received_bytes: 1,
                    total_bytes: 4,
                },
                "1.2.0",
            ),
            status(ready.clone(), "1.2.0"),
            status(ready, "1.2.0"),
            None,
            status(UpdateState::UpToDate, "1.3.0"),
        ]);
        let calls = Arc::clone(&fake.calls);
        let seen = reports(fake, true).await;
        assert_eq!(
            seen.last(),
            Some(&MachineProgress::Done("Updated to 1.3.0".to_owned()))
        );
        assert!(seen.contains(&working("Downloading 1.3.0", Some(25))));
        assert!(seen.contains(&working("Restarting", None)));
        assert_eq!(
            *calls.lock().expect("lock"),
            ["track nightly", "check", "apply"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_machine_that_waits_for_its_commands_is_left_to_it() {
        let state = |state| status(state, "1.2.0");
        let version = "1.3.0".to_owned();
        let mut waits = state(UpdateState::Installing {
            version: version.clone(),
            message: "Waiting for Build to finish".to_owned(),
        });
        if let Some(waits) = &mut waits {
            waits.waiting_for = vec!["Build".to_owned()];
        }
        let fake = Fake::default();
        fake.statuses.lock().expect("lock").extend([
            state(UpdateState::UpToDate),
            state(UpdateState::Ready { version }),
            waits.clone(),
            waits,
        ]);
        assert_eq!(
            reports(fake, true).await.last(),
            Some(&MachineProgress::Done(
                "Installs 1.3.0 by itself when these commands finish: Build".to_owned()
            ))
        );
    }

    #[tokio::test]
    async fn an_old_machine_and_a_link_without_admin_say_why() {
        let old = Fake {
            old: true,
            ..Fake::default()
        };
        assert_eq!(
            reports(old, true).await.last(),
            Some(&MachineProgress::Failed(TOO_OLD.to_owned()))
        );
        let limited = Fake::default();
        limited
            .statuses
            .lock()
            .expect("lock")
            .push_back(status(UpdateState::UpToDate, "1.2.0"));
        assert_eq!(
            reports(limited, false).await.last(),
            Some(&MachineProgress::Failed(NOT_ADMIN.to_owned()))
        );
    }

    #[tokio::test]
    async fn a_machine_nothing_answers_on_is_unreachable() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&seen);
        run(
            || std::future::ready(Err::<Fake, _>(ClientFailure::unreachable("no answer"))),
            true,
            "stable",
            &move |progress| into.lock().expect("lock").push(progress),
        )
        .await;
        assert_eq!(
            seen.lock().expect("lock").last(),
            Some(&MachineProgress::Unreachable("no answer".to_owned()))
        );
    }
}
