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
//! On top of that, `automations.maxConcurrent` bounds the runs of all automations together (plan
//! 01a2cfe3, B1 to B3). It counts the runs that are queued to start or running, not those waiting for
//! a person, so an answered run may take it over the limit. A run it holds back waits whatever its
//! automation's overlap, and "Run now" ignores it. A place that came free belongs to the runs already
//! waiting for one, so a new fire never passes them. The continuation of a usage-limited run is
//! started by its chat's job rather than here, so that job asks first ([`Service::admit_resume`]).
//!
//! Whoever decides holds [`Service::start_lock`] until the run is written.

use std::collections::{HashMap, HashSet};

use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::{
    Automation, AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus,
    AutomationRunTrigger, ChatAttention, Overlap, SettingKey, UnixMillis, Workspace,
    automation_slots,
};
use ot_chat::ChatTurnPayload;
use ot_jobs::Job;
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

/// What a claimed `chat_turn` job is to the overall limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resume {
    /// Not the start of a usage-limited run's continuation.
    NotOne,
    /// One that has its place. Tell [`Service::forget_admitted`] once the job is handled.
    Goes(AutomationRunId),
    /// One that waits its turn: the job is done with, and it gets another.
    Held,
}

/// Why a run waits for the overall limit.
fn limit_reason(limit: u32) -> String {
    if limit == 1 {
        "waiting for the automation run before it: only one goes at once on this Mac".to_owned()
    } else {
        format!("waiting for one of {limit} automation runs to end, the most at once on this Mac")
    }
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
        Ok(match self.own_admission(automation).await? {
            Admission::Start => match self.wait_for_limit().await? {
                Some(why) => Admission::Wait(why),
                None => Admission::Start,
            },
            other => other,
        })
    }

    /// [`Service::admission`] without the overall limit.
    async fn own_admission(&self, automation: &Automation) -> Result<Admission, StoreError> {
        if automation.draft.overlap == Overlap::Skip {
            if self
                .store
                .open_automation_run(automation.id)
                .await?
                .is_some()
            {
                let load = self.store.automation_load(automation.id).await?;
                let reason = if load.going == 0 && load.waiting > 0 {
                    "the previous run was still waiting its turn"
                } else {
                    "the previous run was still running"
                };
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
    /// automation that queues holds it back, never the overall limit, and only a full queue refuses it.
    pub(crate) async fn wait_by_hand(&self, automation: &Automation) -> RpcResult<Option<String>> {
        if automation.draft.overlap == Overlap::Skip {
            return Ok(self.held_for_update(automation));
        }
        match self.own_admission(automation).await.map_err(store_error)? {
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

    /// The most automation runs at once on this machine, if the user set one.
    pub(crate) async fn automation_limit(&self) -> Result<Option<u32>, StoreError> {
        let resolved = self
            .store
            .resolve_setting(SettingKey::AutomationsMaxConcurrent, None)
            .await?;
        Ok(automation_slots(&resolved.value))
    }

    /// How many runs count against the overall limit: queued to start or running, and not waiting
    /// for a person.
    async fn runs_going(&self) -> Result<u32, StoreError> {
        let mut runs = self.store.going_automation_runs().await?;
        {
            let mut state = self.scheduler_state();
            state
                .admitted_resumes
                .retain(|id| runs.iter().any(|run| run.run_id == *id));
            runs.retain(|run| !run.resumes_later || state.admitted_resumes.contains(&run.run_id));
        }
        let chats: Vec<_> = runs.iter().filter_map(|run| run.chat_id).collect();
        let attentions = self.store.chat_attentions(&chats).await?;
        let going = runs.iter().filter(|run| {
            !run.chat_id
                .and_then(|chat| attentions.get(&chat))
                .is_some_and(|attention: &ChatAttention| attention.is_waiting())
        });
        Ok(u32::try_from(going.count()).unwrap_or(u32::MAX))
    }

    /// Why a new start waits for the overall limit, if it does: every place is taken, or is for a
    /// run that was there first.
    async fn wait_for_limit(&self) -> Result<Option<String>, StoreError> {
        let Some(limit) = self.automation_limit().await? else {
            return Ok(None);
        };
        let free = limit.saturating_sub(self.runs_going().await?);
        let full = free == 0 || self.waiting_for_a_place(free).await? >= free;
        Ok(full.then(|| limit_reason(limit)))
    }

    /// How many of the waiting runs only the overall limit still holds back, counted up to `enough`.
    async fn waiting_for_a_place(&self, enough: u32) -> Result<u32, StoreError> {
        let mut found = 0;
        // How many more runs each automation has room for itself.
        let mut room = HashMap::<AutomationId, u32>::new();
        for run in self.store.waiting_automation_runs().await? {
            let left = match room.get(&run.automation_id) {
                Some(left) => *left,
                None => match self.store.get_automation(run.automation_id).await? {
                    Some(automation) if self.must_wait(&automation).await?.is_none() => {
                        let load = self.store.automation_load(automation.id).await?;
                        limit(automation.draft.overlap).saturating_sub(load.going)
                    }
                    _ => 0,
                },
            };
            let starts = left > 0 && self.folder_in_use(&run).await?.is_none();
            // One that cannot start holds back the later ones of its automation.
            room.insert(run.automation_id, if starts { left - 1 } else { 0 });
            if starts && run.trigger != AutomationRunTrigger::RunNow {
                found += 1;
                if found >= enough {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// Why a waiting run that goes back to a folder cannot yet.
    async fn folder_in_use(&self, run: &AutomationRun) -> Result<Option<String>, StoreError> {
        Ok(match run.checkout_id {
            Some(folder) if self.store.checkout_worked_in(folder, None).await? => {
                Some("waiting for the run that works in its folder".to_owned())
            }
            _ => None,
        })
    }

    /// The overall limit was changed: start what has room now.
    pub(crate) async fn automation_limit_changed(&self) {
        let mut report = TickReport::default();
        if let Err(err) = self.start_waiting_runs(self.now(), &mut report).await {
            tracing::warn!(%err, "could not start the runs that wait their turn");
        }
        // The scheduler keeps the Mac awake while they run, and tries again what failed.
        self.automation_changed().notify_one();
    }

    /// Whether the turn a claimed `chat_turn` job starts may start now. Only the continuation of a
    /// usage-limited run may not: it waits for the overall limit like any other start.
    pub(crate) async fn admit_resume(&self, job: &Job) -> Result<Resume, StoreError> {
        // A payload that cannot be read is the runner's to refuse.
        let Ok(payload) = serde_json::from_value::<ChatTurnPayload>(job.payload.clone()) else {
            return Ok(Resume::NotOne);
        };
        if self.store.queued_resume(payload.turn_id).await?.is_none() {
            return Ok(Resume::NotOne);
        }
        let _starting = self.start_lock().await;
        // As it is now: it may have been held or cancelled since.
        let Some(resume) = self.store.queued_resume(payload.turn_id).await? else {
            return Ok(Resume::NotOne);
        };
        if resume.held {
            return Ok(Resume::Held);
        }
        let admitted = self
            .scheduler_state()
            .admitted_resumes
            .contains(&resume.run_id);
        if !admitted && let Some(why) = self.wait_for_limit().await? {
            self.store
                .hold_resume_run(resume.run_id, &why, self.now())
                .await?;
            tracing::info!(run = %resume.run_id, "a usage-limited run waits its turn to resume");
            return Ok(Resume::Held);
        }
        self.scheduler_state()
            .admitted_resumes
            .insert(resume.run_id);
        Ok(Resume::Goes(resume.run_id))
    }

    /// The job of a run that [`Service::admit_resume`] let go was handled.
    pub(crate) fn forget_admitted(&self, run: AutomationRunId) {
        self.scheduler_state().admitted_resumes.remove(&run);
    }

    fn scheduler_state(&self) -> std::sync::MutexGuard<'_, crate::scheduler::SchedulerState> {
        self.scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    /// back the later ones of its automation only, and one that the overall limit holds back every
    /// later one but a "Run now". A run that is refused settles `FAILED` with the reason.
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
        let overall = self.automation_limit().await?;
        let mut going = match overall {
            Some(_) => self.runs_going().await?,
            None => 0,
        };
        let mut held = HashSet::<AutomationId>::new();
        for run in self.store.waiting_automation_runs().await? {
            if held.contains(&run.automation_id) {
                continue;
            }
            let Some(automation) = self.store.get_automation(run.automation_id).await? else {
                continue;
            };
            let mut why = self.must_wait(&automation).await?;
            if why.is_none() {
                why = self.folder_in_use(&run).await?;
            }
            if why.is_none() && run.trigger != AutomationRunTrigger::RunNow {
                why = overall.filter(|limit| going >= *limit).map(limit_reason);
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
                    going += 1;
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
        if run.turn_id.is_some() {
            // The continuation of a usage-limited run: its turn is there, and its job starts it.
            let released = self.store.release_resume_run(run.id, now).await?;
            if released.is_some() {
                self.scheduler_state().admitted_resumes.insert(run.id);
            }
            return Ok(released);
        }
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
