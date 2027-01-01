//! What a fire does while its automation is already running (plan 735b50a9, C9): start, wait its turn
//! or be skipped, as the automation's [`Overlap`] says.
//!
//! - **Skip** is the rule every automation had before the setting: skipped while an earlier run is
//!   open, or while another automation's run works in its checkout.
//! - **Queue** runs one at a time, in the order they fired, and waits for the checkout too.
//! - **Parallel** runs up to its limit at once, then queues.
//!
//! A run that waits is a row in the store ([`ot_store::WaitingFire`]) and nothing else, so it
//! outlives `otd`. Every scheduler tick starts those whose turn has come
//! ([`Service::start_waiting_runs`]); a run that settles wakes the scheduler. "Run now" and a local
//! fire ignore Skip, as they always have, but wait their turn on an automation that queues.
//!
//! Whoever decides holds [`Service::start_lock`] until the run is written.

use std::collections::HashSet;

use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::{
    Automation, AutomationId, AutomationRun, AutomationRunStatus, Overlap, UnixMillis, Workspace,
};
use ot_store::{StoreError, WaitingFire};
use tokio::sync::MutexGuard;

use crate::Service;
use crate::rpc::store_error;
use crate::scheduler::TickReport;

/// The most runs that wait on one automation. The next fire is skipped.
pub(crate) const MAX_WAITING: u32 = 100;

/// What becomes of a fire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    Start,
    /// It waits its turn, for this reason.
    Wait(String),
    /// It never runs, for this reason.
    Skip(String),
}

/// How many runs of the automation may go at once.
fn limit(overlap: Overlap) -> u32 {
    overlap.limit().unwrap_or(1)
}

impl Service {
    pub(crate) async fn start_lock(&self) -> MutexGuard<'_, ()> {
        self.automation_starts.lock().await
    }

    /// What a fire of `automation` does now. Call it, and act on it, under [`Service::start_lock`].
    pub(crate) async fn admission(&self, automation: &Automation) -> Result<Admission, StoreError> {
        if automation.draft.overlap == Overlap::Skip {
            if self
                .store
                .open_automation_run(automation.id)
                .await?
                .is_some()
            {
                let reason = "the previous run was still running";
                return Ok(Admission::Skip(reason.to_owned()));
            }
            return Ok(match self.checkout_in_use(automation).await? {
                Some(name) => Admission::Skip(format!(
                    "the checkout {name} is in use by another automation's run"
                )),
                None => match self.held_for_update(automation) {
                    Some(why) => Admission::Wait(why),
                    None => Admission::Start,
                },
            });
        }
        let waiting = self.store.automation_load(automation.id).await?.waiting;
        let why = match self.must_wait(automation).await? {
            Some(why) => why,
            // Never past the ones that were there first.
            None if waiting > 0 => "waiting for the runs before it".to_owned(),
            None => return Ok(Admission::Start),
        };
        Ok(if waiting >= MAX_WAITING {
            Admission::Skip(format!(
                "{MAX_WAITING} runs were already waiting, the most an automation queues"
            ))
        } else {
            Admission::Wait(why)
        })
    }

    /// For a fire a person asked for: why it waits its turn, or none when it starts now. Only an
    /// automation that queues holds it back, and only a full queue refuses it.
    pub(crate) async fn wait_by_hand(&self, automation: &Automation) -> RpcResult<Option<String>> {
        if automation.draft.overlap == Overlap::Skip {
            return Ok(self.held_for_update(automation));
        }
        match self.admission(automation).await.map_err(store_error)? {
            Admission::Start => Ok(None),
            Admission::Wait(why) => Ok(Some(why)),
            Admission::Skip(why) => Err(ApiError::Invalid(why).into()),
        }
    }

    /// Why a command does not start while an update waits to be installed.
    fn held_for_update(&self, automation: &Automation) -> Option<String> {
        (automation.draft.command().is_some() && self.update_holds_commands())
            .then(|| "waiting for OpenThrottle to install an update".to_owned())
    }

    /// Refuse to put another run in line when the most are waiting already.
    pub(crate) async fn check_room(&self, automation: AutomationId) -> Result<(), StoreError> {
        if self.store.automation_load(automation).await?.waiting >= MAX_WAITING {
            return Err(StoreError::Invalid(format!(
                "{MAX_WAITING} runs are already waiting, the most an automation queues"
            )));
        }
        Ok(())
    }

    /// Why the automation's next run cannot start yet, if it cannot.
    async fn must_wait(&self, automation: &Automation) -> Result<Option<String>, StoreError> {
        if let Some(why) = self.held_for_update(automation) {
            return Ok(Some(why));
        }
        let limit = limit(automation.draft.overlap);
        if self.store.automation_load(automation.id).await?.going >= limit {
            return Ok(Some(if limit == 1 {
                "waiting for the previous run to end".to_owned()
            } else {
                format!("waiting for one of {limit} runs to end, the most at once")
            }));
        }
        Ok(self.checkout_in_use(automation).await?.map(|name| {
            format!("waiting for the checkout {name}, in use by another automation's run")
        }))
    }

    /// The name of the automation's checkout when another automation's open run works in it: two
    /// unattended runs never share a working tree (D9).
    async fn checkout_in_use(&self, automation: &Automation) -> Result<Option<String>, StoreError> {
        let Workspace::Checkout { checkout_id, .. } = &automation.draft.workspace else {
            return Ok(None);
        };
        let worked_in = self
            .store
            .checkout_worked_in(*checkout_id, Some(automation.id))
            .await?;
        if !worked_in {
            return Ok(None);
        }
        Ok(Some(match self.store.get_checkout(*checkout_id).await? {
            Some(checkout) if !checkout.display_name.is_empty() => checkout.display_name,
            Some(checkout) => checkout.path,
            None => checkout_id.to_string(),
        }))
    }

    /// Start every waiting run whose turn has come, oldest first; one that cannot start yet holds
    /// back the later ones of its automation. A run that is refused settles `FAILED` with the reason.
    pub(crate) async fn start_waiting_runs(
        &self,
        now: UnixMillis,
        report: &mut TickReport,
    ) -> Result<(), StoreError> {
        if self.commands.is_closed() {
            return Ok(());
        }
        let _starting = self.start_lock().await;
        // A command an earlier otd recorded and never started: nothing of it has run, so it is
        // still only waiting.
        for run in self.store.open_automation_runs().await? {
            if run.status == AutomationRunStatus::Queued
                && run.command.is_some()
                && !self.commands.is_live(run.id)
            {
                self.store.requeue_command_run(run.id, now).await?;
            }
        }
        let mut held = HashSet::<AutomationId>::new();
        for run in self.store.waiting_automation_runs().await? {
            if held.contains(&run.automation_id) {
                continue;
            }
            let Some(automation) = self.store.get_automation(run.automation_id).await? else {
                continue;
            };
            let mut why = self.must_wait(&automation).await?;
            if why.is_none()
                && let Some(folder) = run.checkout_id
                && self.store.checkout_worked_in(folder, None).await?
            {
                why = Some("waiting for the run that works in its folder".to_owned());
            }
            if let Some(why) = why {
                held.insert(automation.id);
                if run.queued_reason.as_deref() != Some(why.as_str()) {
                    self.store.set_run_queued_reason(run.id, &why).await?;
                }
                continue;
            }
            match self.start_waiting(&automation, &run, now).await {
                Ok(Some(started)) => {
                    tracing::info!(run = %run.id, automation = %automation.id, "a run that waited its turn started");
                    report.fired.push(started);
                }
                // Cancelled in the meantime.
                Ok(None) => {}
                // The database, not the run: try again on the next tick.
                Err(err @ (StoreError::Database(_) | StoreError::Io(..))) => return Err(err),
                Err(StoreError::CheckOutRefused(why)) => {
                    self.store
                        .settle_waiting_run(run.id, AutomationRunStatus::Skipped, Some(&why), now)
                        .await?;
                }
                Err(err) => {
                    tracing::warn!(%err, run = %run.id, "could not start a run that waited its turn");
                    let reason = format!("could not start: {err}");
                    self.store
                        .settle_waiting_run(run.id, AutomationRunStatus::Failed, Some(&reason), now)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn start_waiting(
        &self,
        automation: &Automation,
        run: &AutomationRun,
        now: UnixMillis,
    ) -> Result<Option<AutomationRun>, StoreError> {
        if run.command.is_some() {
            // Resumed or started over: back to its folder.
            let fired = if run.checkout_path.is_some() {
                self.store.start_kept_command(run.id, now).await?
            } else {
                self.store.start_waiting_command(run.id, now).await?
            };
            return Ok(fired.map(|fired| self.spawn_command(fired)));
        }
        let Some(fired) = self.store.start_waiting_run(run.id, now).await? else {
            return Ok(None);
        };
        self.steer_fired_run(automation, &fired).await;
        Ok(Some(fired.run))
    }

    /// Record a fire that waits. `event` is a command's: its file is written first, as when a
    /// command starts at once.
    pub(crate) async fn queue_run(
        &self,
        automation: &Automation,
        fire: WaitingFire<'_>,
        event: Option<&crate::command_events::Event<'_>>,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let queued = self.store.queue_automation_run(automation.id, fire, now);
        match event {
            Some(event) => self.with_event(event, queued).await,
            None => queued.await,
        }
    }
}
