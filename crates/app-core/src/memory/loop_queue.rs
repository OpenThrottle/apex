//! The demo daemon's loop queue: the `loopQueue.*` methods with the same refusals the real daemon
//! makes (a plan queued twice, a started plan moved, a reorder that does not name every queued
//! entry once, a start with nothing queued). There is no runner: `start` marks the first queued
//! entry running, and a test plays the runner with [`MemoryDaemon::settle_loop_entry`].

use ot_client::domain::{
    LoopQueueRefusal, LoopQueueSettings, LoopQueueState, Patch, PlanId, QueueCommand, QueueEntry,
    QueueEntryState, RepositoryId, StackSlot, UnixMillis, WorkStatus, stack_base,
};
use ot_client::{Change, Conflict, LoopQueue, LoopQueueItem, LoopQueueSettingsPatch};

use super::{MemoryDaemon, State, conflict, not_found};
use crate::client::{ClientFailure, FailureKind, Fallible};

/// What the demo daemon holds of the loop queue.
#[derive(Debug)]
pub(super) struct LoopQueueFake {
    state: LoopQueueState,
    settings: LoopQueueSettings,
    entries: Vec<QueueEntry>,
    updated_at: UnixMillis,
}

impl Default for LoopQueueFake {
    fn default() -> Self {
        Self {
            state: LoopQueueState::Idle,
            settings: LoopQueueSettings::default(),
            entries: Vec::new(),
            updated_at: UnixMillis(0),
        }
    }
}

fn refuse(refusal: LoopQueueRefusal) -> ClientFailure {
    conflict(&Conflict::LoopQueue(refusal))
}

impl LoopQueueFake {
    fn entry_mut(&mut self, plan_id: PlanId) -> Fallible<&mut QueueEntry> {
        self.entries
            .iter_mut()
            .find(|e| e.plan_id == plan_id)
            .ok_or_else(|| not_found("That plan is not in the loop queue; it"))
    }

    fn next_position(&self) -> i64 {
        self.entries.iter().map(|e| e.position).max().unwrap_or(0) + 1
    }

    fn touch(&mut self) {
        self.updated_at = UnixMillis::now();
        self.entries.sort_by_key(|e| e.position);
    }

    /// Start the first queued entry, as the runner does when the queue runs.
    fn start_next(&mut self) {
        let now = UnixMillis::now();
        if self
            .entries
            .iter()
            .any(|e| e.state == QueueEntryState::Running)
        {
            return;
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.state == QueueEntryState::Queued)
        {
            entry.state = QueueEntryState::Running;
            entry.started_at = Some(now);
            entry.updated_at = now;
        }
    }
}

fn new_entry(plan_id: PlanId, position: i64) -> QueueEntry {
    let now = UnixMillis::now();
    QueueEntry {
        plan_id,
        position,
        state: QueueEntryState::Queued,
        run_id: None,
        branch: None,
        base_branch: None,
        base_plan_id: None,
        pr_number: None,
        pr_url: None,
        failure_reason: None,
        interrupted_at: None,
        created_at: now,
        updated_at: now,
        started_at: None,
        finished_at: None,
    }
}

/// The queue as `loopQueue.get` answers it, joined with the plans.
fn snapshot(state: &State) -> LoopQueue {
    let queue = &state.loop_queue;
    let mut slots: Vec<StackSlot> = Vec::new();
    let mut entries = Vec::new();
    for entry in &queue.entries {
        let plan = state.plans.iter().find(|p| p.id == entry.plan_id);
        let tasks: Vec<_> = state
            .tasks
            .iter()
            .filter(|t| t.plan_id == entry.plan_id)
            .collect();
        let repository_id: Option<RepositoryId> = plan
            .and_then(|p| p.repository_id.as_deref())
            .and_then(|id| id.parse().ok());
        let predicted = stack_base(queue.settings.stack, repository_id, &slots);
        let stacks_on = if entry.state == QueueEntryState::Queued {
            predicted
        } else {
            entry.base_plan_id.or(predicted)
        };
        slots.push(StackSlot {
            plan_id: entry.plan_id,
            state: entry.state,
            repository_id,
        });
        entries.push(LoopQueueItem {
            entry: entry.clone(),
            title: plan.map_or_else(String::new, |p| p.title.clone()),
            category: plan.map_or_else(String::new, |p| p.category.clone()),
            plan_status: plan.map_or(WorkStatus::Pending, |p| p.status),
            tasks_done: tasks
                .iter()
                .filter(|t| t.status == WorkStatus::Completed)
                .count() as u32,
            tasks_total: tasks.len() as u32,
            repository_id,
            run_status: None,
            stacks_on,
        });
    }
    LoopQueue {
        state: queue.state,
        settings: queue.settings.clone(),
        stop_requested_at: None,
        updated_at: queue.updated_at,
        entries,
    }
}

impl MemoryDaemon {
    /// Run `change` on the queue, then publish `loop.queueChanged` and answer with the queue.
    fn loop_queue_write(
        &self,
        change: impl FnOnce(&mut State) -> Fallible<()>,
    ) -> Fallible<LoopQueue> {
        self.reach()?;
        let mut state = self.state();
        change(&mut state)?;
        state.loop_queue.touch();
        Self::publish(&mut state, Change::LoopQueueChanged);
        Ok(snapshot(&state))
    }

    pub(super) fn loop_queue_get_now(&self) -> Fallible<LoopQueue> {
        self.reach()?;
        Ok(snapshot(&self.state()))
    }

    pub(super) fn loop_queue_add_now(&self, plan_ids: Vec<PlanId>) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            for (i, id) in plan_ids.iter().enumerate() {
                if state.plans.iter().all(|p| p.id != *id) {
                    return Err(not_found("Plan"));
                }
                if state.loop_queue.entries.iter().any(|e| e.plan_id == *id)
                    || plan_ids[..i].contains(id)
                {
                    return Err(refuse(LoopQueueRefusal::AlreadyQueued { plan_id: *id }));
                }
            }
            for id in plan_ids {
                let position = state.loop_queue.next_position();
                state.loop_queue.entries.push(new_entry(id, position));
            }
            Ok(())
        })
    }

    pub(super) fn loop_queue_remove_now(&self, plan_id: PlanId) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            let entry = state.loop_queue.entry_mut(plan_id)?;
            if entry.state != QueueEntryState::Queued {
                return Err(refuse(LoopQueueRefusal::NotQueued {
                    plan_id,
                    state: entry.state,
                }));
            }
            state.loop_queue.entries.retain(|e| e.plan_id != plan_id);
            Ok(())
        })
    }

    pub(super) fn loop_queue_reorder_now(&self, plan_ids: Vec<PlanId>) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            let queue = &mut state.loop_queue;
            let mut places: Vec<i64> = queue
                .entries
                .iter()
                .filter(|e| e.state == QueueEntryState::Queued)
                .map(|e| e.position)
                .collect();
            let mut named = plan_ids.clone();
            named.sort();
            named.dedup();
            let mut queued: Vec<PlanId> = queue
                .entries
                .iter()
                .filter(|e| e.state == QueueEntryState::Queued)
                .map(|e| e.plan_id)
                .collect();
            queued.sort();
            if named.len() != plan_ids.len() || named != queued {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    "The order must name every queued plan exactly once",
                ));
            }
            places.sort_unstable();
            for (id, place) in plan_ids.iter().zip(places) {
                queue.entry_mut(*id)?.position = place;
            }
            Ok(())
        })
    }

    pub(super) fn loop_queue_retry_now(&self, plan_id: PlanId) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            let position = state.loop_queue.next_position();
            let entry = state.loop_queue.entry_mut(plan_id)?;
            entry
                .state
                .check(plan_id, QueueEntryState::Queued)
                .map_err(refuse)?;
            *entry = new_entry(plan_id, position);
            Ok(())
        })
    }

    pub(super) fn loop_queue_clear_finished_now(&self) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            state.loop_queue.entries.retain(|e| !e.state.is_finished());
            Ok(())
        })
    }

    pub(super) fn loop_queue_settings_now(
        &self,
        patch: LoopQueueSettingsPatch,
    ) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            let settings = &mut state.loop_queue.settings;
            if let Some(stack) = patch.stack {
                settings.stack = stack;
            }
            if let Some(on_failure) = patch.on_failure {
                settings.on_failure = on_failure;
            }
            for (field, patch) in [
                (&mut settings.driver, patch.driver),
                (&mut settings.model, patch.model),
                (&mut settings.effort, patch.effort),
            ] {
                match patch {
                    Patch::Keep => {}
                    Patch::Clear => *field = None,
                    Patch::Set(value) => *field = Some(value),
                }
            }
            Ok(())
        })
    }

    pub(super) fn loop_queue_command_now(&self, command: QueueCommand) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            let queue = &mut state.loop_queue;
            if command == QueueCommand::Start
                && queue.state != LoopQueueState::Running
                && queue
                    .entries
                    .iter()
                    .all(|e| e.state != QueueEntryState::Queued)
            {
                return Err(refuse(LoopQueueRefusal::NothingQueued));
            }
            queue.state = queue.state.apply(command).map_err(refuse)?;
            match command {
                QueueCommand::Start => queue.start_next(),
                QueueCommand::Stop => {
                    let now = UnixMillis::now();
                    for entry in queue
                        .entries
                        .iter_mut()
                        .filter(|e| e.state == QueueEntryState::Running)
                    {
                        entry.state = QueueEntryState::Failed;
                        entry.failure_reason = Some("Stopped".to_owned());
                        entry.finished_at = Some(now);
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }

    /// Play the runner for a test: settle the running entry of `plan_id` (done, failed or
    /// skipped), as another client's loop would, then start the next queued one or, with none
    /// left, drain the queue. Publishes `loop.queueChanged`.
    ///
    /// # Errors
    ///
    /// The refusal when `plan_id` is not running.
    pub fn settle_loop_entry(
        &self,
        plan_id: PlanId,
        to: QueueEntryState,
        pr: Option<(i64, &str)>,
    ) -> Fallible<LoopQueue> {
        self.loop_queue_write(|state| {
            let queue = &mut state.loop_queue;
            let entry = queue.entry_mut(plan_id)?;
            entry.state.check(plan_id, to).map_err(refuse)?;
            entry.state = to;
            entry.finished_at = Some(UnixMillis::now());
            if let Some((number, url)) = pr {
                entry.pr_number = Some(number);
                entry.pr_url = Some(url.to_owned());
            }
            if to == QueueEntryState::Failed {
                entry.failure_reason = Some("The run failed".to_owned());
            }
            if queue.state.is_active() {
                queue.start_next();
                if queue
                    .entries
                    .iter()
                    .all(|e| e.state != QueueEntryState::Running)
                {
                    queue.state = LoopQueueState::Idle;
                }
            }
            Ok(())
        })
    }
}
