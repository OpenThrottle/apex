//! The demo daemon's loops and chains (OT plan 01a25266), behind the `loop.*` and `chain.*`
//! methods with the refusals the real daemon makes: the plan guard (decision 4), the delegation
//! limits, a plan added to a chain twice, a started plan moved, a reorder that does not name every
//! queued entry once, a start with nothing queued. It starts with one empty chain named "Queue",
//! as the migration leaves one.
//!
//! There is no runner and no slot worker: a loop that starts runs when a slot is free (counted
//! against [`MAX_CONCURRENT`]) and waits otherwise, its attempt a queued run nothing works; a
//! chain's `start` marks its first queued entry running. A test plays the runner with
//! [`MemoryDaemon::settle_loop`] and [`MemoryDaemon::settle_chain_entry`].

use ot_client::domain::{
    Chain, ChainCommand, ChainEntry, ChainEntryState, ChainId, ChainNode, ChainRefusal,
    ChainSettings, ChainState, DEFAULT_MAX_CONCURRENT_LOOPS, DelegatedProgress, Loop, LoopId,
    LoopOrigin, LoopOverrides, LoopRefusal, LoopSettings, LoopState, MIGRATED_QUEUE_CHAIN_NAME,
    OnFailure, Patch, PlanHolder, PlanId, PlanRun, RepositoryId, RunId, RunStatus, StackSlot,
    UnixMillis, WorkStatus, check_delegation, check_parent, line_stack_base,
};
use ot_client::{
    ChainDetail, ChainItem, ChainSettingsPatch, Change, Conflict, DelegatedItem, DelegatedWork,
    LoopDelegated, LoopItem, LoopSettingsPatch, LoopStarted, LoopsOverview,
};

use super::{MemoryDaemon, State, conflict, not_found};
use crate::client::{ClientFailure, FailureKind, Fallible};

/// How many loops the demo daemon runs at once until `loops.maxConcurrent` is set.
pub(super) const MAX_CONCURRENT: u32 = DEFAULT_MAX_CONCURRENT_LOOPS as u32;

/// The demo daemon's slots: `loops.maxConcurrent`, or its default.
fn slots(state: &State) -> u32 {
    state
        .source_control
        .global_value(ot_client::domain::SettingKey::LoopsMaxConcurrent)
        .map_or(MAX_CONCURRENT, |value| {
            u32::try_from(ot_client::domain::loop_slots(value)).unwrap_or(MAX_CONCURRENT)
        })
}

/// One chain the demo daemon holds.
#[derive(Debug)]
struct ChainFake {
    chain: Chain,
    entries: Vec<ChainEntry>,
}

/// What the demo daemon holds of loops and chains.
#[derive(Debug)]
pub(super) struct LoopsFake {
    chains: Vec<ChainFake>,
    loops: Vec<Loop>,
}

impl Default for LoopsFake {
    fn default() -> Self {
        Self {
            chains: vec![new_chain(
                MIGRATED_QUEUE_CHAIN_NAME.to_owned(),
                LoopOrigin::User,
                None,
                ChainSettings::default(),
            )],
            loops: Vec::new(),
        }
    }
}

fn new_chain(
    name: String,
    origin: LoopOrigin,
    parent_loop_id: Option<LoopId>,
    settings: ChainSettings,
) -> ChainFake {
    let now = UnixMillis::now();
    ChainFake {
        chain: Chain {
            id: ChainId::new_v7(),
            name,
            state: ChainState::Idle,
            settings,
            origin,
            parent_loop_id,
            access_cap: None,
            stop_requested_at: None,
            created_at: now,
            updated_at: now,
        },
        entries: Vec::new(),
    }
}

fn refuse(refusal: ChainRefusal) -> ClientFailure {
    conflict(&Conflict::Chain(refusal))
}

fn refuse_loop(refusal: LoopRefusal) -> ClientFailure {
    conflict(&Conflict::Loop(refusal))
}

impl ChainFake {
    fn entry_mut(&mut self, plan_id: PlanId) -> Fallible<&mut ChainEntry> {
        self.entries
            .iter_mut()
            .find(|e| e.plan_id == plan_id)
            .ok_or_else(|| not_found("That plan is not in the chain; it"))
    }

    fn next_position(&self) -> i64 {
        self.entries.iter().map(|e| e.position).max().unwrap_or(0) + 1
    }

    fn touch(&mut self) {
        self.chain.updated_at = UnixMillis::now();
        self.entries.sort_by_key(|e| e.position);
    }

    /// Start the first queued entry, as the runner does when the chain runs.
    fn start_next(&mut self) {
        let now = UnixMillis::now();
        if self
            .entries
            .iter()
            .any(|e| e.state == ChainEntryState::Running)
        {
            return;
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.state == ChainEntryState::Queued)
        {
            entry.state = ChainEntryState::Running;
            entry.started_at = Some(now);
            entry.updated_at = now;
        }
    }
}

impl LoopsFake {
    fn chain_mut(&mut self, id: ChainId) -> Fallible<&mut ChainFake> {
        self.chains
            .iter_mut()
            .find(|c| c.chain.id == id)
            .ok_or_else(|| not_found("Chain"))
    }

    fn loop_mut(&mut self, id: LoopId) -> Fallible<&mut Loop> {
        self.loops
            .iter_mut()
            .find(|l| l.id == id)
            .ok_or_else(|| not_found("Loop"))
    }

    /// What keeps `plan_id` from a new loop or chain entry, if anything (decision 4).
    fn holder(&self, plan_id: PlanId) -> Option<PlanHolder> {
        if let Some(found) = self
            .loops
            .iter()
            .find(|l| l.plan_id == plan_id && l.state.is_active())
        {
            return Some(PlanHolder::Loop {
                loop_id: found.id,
                state: found.state,
            });
        }
        self.chains.iter().find_map(|c| {
            c.entries
                .iter()
                .find(|e| e.plan_id == plan_id && e.state.holds_plan())
                .map(|e| PlanHolder::Chain {
                    chain_id: c.chain.id,
                    name: c.chain.name.clone(),
                    state: e.state,
                })
        })
    }

    fn ensure_free(&self, plan_id: PlanId) -> Fallible<()> {
        match self.holder(plan_id) {
            Some(holder) => Err(refuse_loop(LoopRefusal::PlanBusy { plan_id, holder })),
            None => Ok(()),
        }
    }

    /// The state a loop that starts now takes: running in a free slot, else waiting.
    fn starting_state(&self, slots: u32) -> LoopState {
        let running = self
            .loops
            .iter()
            .filter(|l| l.state == LoopState::Running)
            .count();
        if running < slots as usize {
            LoopState::Running
        } else {
            LoopState::Waiting
        }
    }

    /// How many children `parent` has delegated: its loops no chain started, and its chains.
    fn children_of(&self, parent: LoopId) -> i64 {
        let chained: Vec<LoopId> = self
            .chains
            .iter()
            .filter(|c| c.chain.parent_loop_id == Some(parent))
            .flat_map(|c| c.entries.iter().filter_map(|e| e.loop_id))
            .collect();
        let loops = self
            .loops
            .iter()
            .filter(|l| l.parent_loop_id == Some(parent) && !chained.contains(&l.id))
            .count();
        let chains = self
            .chains
            .iter()
            .filter(|c| c.chain.parent_loop_id == Some(parent))
            .count();
        (loops + chains) as i64
    }
}

fn new_entry(chain_id: ChainId, plan_id: PlanId, position: i64) -> ChainEntry {
    let now = UnixMillis::now();
    ChainEntry {
        chain_id,
        plan_id,
        parent_plan_id: None,
        loop_id: None,
        position,
        state: ChainEntryState::Queued,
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

fn new_loop(
    plan_id: PlanId,
    state: LoopState,
    settings: LoopSettings,
    origin: LoopOrigin,
    parent: Option<&Loop>,
) -> Loop {
    let now = UnixMillis::now();
    Loop {
        id: LoopId::new_v7(),
        plan_id,
        state,
        settings,
        origin,
        parent_loop_id: parent.map(|p| p.id),
        depth: parent.map_or(0, |p| p.depth + 1),
        access_cap: None,
        failure_reason: None,
        created_at: now,
        updated_at: now,
        started_at: state.is_active().then_some(now),
        finished_at: None,
    }
}

/// A queued attempt of `looped`: nothing works it in the demo daemon.
fn attempt(state: &mut State, looped: &Loop) -> PlanRun {
    let now = UnixMillis::now();
    let title = state
        .plans
        .iter()
        .find(|p| p.id == looped.plan_id)
        .map_or_else(String::new, |p| p.title.to_lowercase().replace(' ', "-"));
    let run = PlanRun {
        id: RunId::new_v7(),
        plan_id: looped.plan_id,
        driver: looped
            .settings
            .driver
            .clone()
            .unwrap_or_else(|| "stub".to_owned()),
        model: looped.settings.model.clone(),
        branch: Some(format!("ot/{title}")),
        checkout: None,
        checkout_id: None,
        status: RunStatus::Queued,
        attempts: 0,
        cancel_requested_at: None,
        last_heartbeat_at: None,
        created_at: now,
        updated_at: now,
        settled_at: None,
        head_sha: None,
        pr_number: None,
        pr_url: None,
        pr_merged_at: None,
        settled_reason: None,
        base_branch: None,
        base_sha: None,
        recovered_at: None,
        loop_id: Some(looped.id),
        job_id: None,
        agent_account: None,
        session_models: Vec::new(),
        gate: None,
    };
    state.runs.insert(0, run.clone());
    run
}

/// A chain as `chain.get` answers it, joined with the plans.
fn snapshot(state: &State, chain: &ChainFake) -> ChainDetail {
    let mut slots: Vec<StackSlot> = Vec::new();
    let mut entries = Vec::new();
    for entry in &chain.entries {
        let plan = state.plans.iter().find(|p| p.id == entry.plan_id);
        let (tasks_done, tasks_total) = task_counts(state, entry.plan_id);
        let repository_id: Option<RepositoryId> = plan
            .and_then(|p| p.repository_id.as_deref())
            .and_then(|id| id.parse().ok());
        let predicted = line_stack_base(chain.chain.settings.stack, repository_id, &slots);
        let stacks_on = if entry.state == ChainEntryState::Queued {
            predicted
        } else {
            entry.base_plan_id.or(predicted)
        };
        slots.push(StackSlot {
            plan_id: entry.plan_id,
            state: entry.state,
            repository_id,
        });
        entries.push(ChainItem {
            entry: entry.clone(),
            title: plan.map_or_else(String::new, |p| p.title.clone()),
            category: plan.map_or_else(String::new, |p| p.category.clone()),
            plan_status: plan.map_or(WorkStatus::Pending, |p| p.status),
            tasks_done,
            tasks_total,
            repository_id,
            run_status: None,
            stacks_on,
        });
    }
    ChainDetail {
        chain: chain.chain.clone(),
        entries,
        delegated: delegated(state, chain),
    }
}

/// What each entry's loop delegated: its loops no chain started, then its chains.
fn delegated(state: &State, chain: &ChainFake) -> Vec<DelegatedItem> {
    let in_chain = |id: LoopId| {
        state
            .loops
            .chains
            .iter()
            .any(|c| c.entries.iter().any(|e| e.loop_id == Some(id)))
    };
    let mut out = Vec::new();
    for entry in &chain.entries {
        let Some(parent) = entry.loop_id else {
            continue;
        };
        for looped in state
            .loops
            .loops
            .iter()
            .filter(|l| l.parent_loop_id == Some(parent) && !in_chain(l.id))
        {
            out.push(DelegatedItem {
                delegated_by: entry.plan_id,
                parent_loop_id: parent,
                work: DelegatedWork::Loop {
                    loop_id: looped.id,
                    plan_id: looped.plan_id,
                },
                title: state
                    .plans
                    .iter()
                    .find(|p| p.id == looped.plan_id)
                    .map_or_else(String::new, |p| p.title.clone()),
                progress: DelegatedProgress::of_loop(looped.state),
                failure_reason: looped.failure_reason.clone(),
            });
        }
        for nested in state
            .loops
            .chains
            .iter()
            .filter(|c| c.chain.parent_loop_id == Some(parent))
        {
            let any = |to: ChainEntryState| nested.entries.iter().any(|e| e.state == to);
            out.push(DelegatedItem {
                delegated_by: entry.plan_id,
                parent_loop_id: parent,
                work: DelegatedWork::Chain {
                    chain_id: nested.chain.id,
                },
                title: nested.chain.name.clone(),
                progress: DelegatedProgress::of_chain(
                    nested.chain.state,
                    any(ChainEntryState::Failed),
                    any(ChainEntryState::Queued),
                ),
                failure_reason: None,
            });
        }
    }
    out
}

fn task_counts(state: &State, plan_id: PlanId) -> (u32, u32) {
    let tasks: Vec<_> = state
        .tasks
        .iter()
        .filter(|t| t.plan_id == plan_id)
        .collect();
    let done = tasks
        .iter()
        .filter(|t| t.status == WorkStatus::Completed)
        .count();
    (done as u32, tasks.len() as u32)
}

fn item(state: &State, looped: &Loop) -> LoopItem {
    let (tasks_done, tasks_total) = task_counts(state, looped.plan_id);
    let attempts: Vec<&PlanRun> = state
        .runs
        .iter()
        .filter(|r| r.loop_id == Some(looped.id))
        .collect();
    LoopItem {
        looped: looped.clone(),
        title: state
            .plans
            .iter()
            .find(|p| p.id == looped.plan_id)
            .map_or_else(String::new, |p| p.title.clone()),
        tasks_done,
        tasks_total,
        attempts: attempts.len() as u32,
        run_id: attempts.first().map(|r| r.id),
        run_status: attempts.first().map(|r| r.status),
        chain_id: state
            .loops
            .chains
            .iter()
            .find(|c| c.entries.iter().any(|e| e.loop_id == Some(looped.id)))
            .map(|c| c.chain.id),
        repository_id: state
            .plans
            .iter()
            .find(|p| p.id == looped.plan_id)
            .and_then(|p| p.repository_id.as_deref())
            .and_then(|id| id.parse().ok()),
    }
}

impl MemoryDaemon {
    /// Run `change` on chain `id`, then publish its change and answer with the chain.
    fn chain_write(
        &self,
        id: ChainId,
        change: impl FnOnce(&mut State) -> Fallible<()>,
    ) -> Fallible<ChainDetail> {
        self.reach()?;
        let mut state = self.state();
        state.loops.chain_mut(id)?;
        change(&mut state)?;
        let chain = state.loops.chain_mut(id)?;
        chain.touch();
        Self::publish(&mut state, Change::ChainChanged(id));
        let chain = state
            .loops
            .chains
            .iter()
            .find(|c| c.chain.id == id)
            .ok_or_else(|| not_found("Chain"))?;
        Ok(snapshot(&state, chain))
    }

    pub(super) fn chain_list_now(&self) -> Fallible<Vec<ChainDetail>> {
        self.reach()?;
        let state = self.state();
        Ok(state
            .loops
            .chains
            .iter()
            .map(|c| snapshot(&state, c))
            .collect())
    }

    /// Loops at work for the demo (`OT_DEMO_LOOPS`): every slot taken and one waiting, a loop
    /// that delegated a plan and a chain, and one stopped loop in Recent.
    pub(super) fn seed_demo_loops(&self) {
        let plans: Vec<PlanId> = self.state().plans.iter().map(|p| p.id).collect();
        let mut free = plans.into_iter();
        let mut started = Vec::new();
        for plan in free.by_ref() {
            if let Ok(done) = self.loop_start_now(plan) {
                started.push(done.looped.id);
            }
            if started.len() == MAX_CONCURRENT as usize + 2 {
                break;
            }
        }
        if let Some(stopped) = started.pop() {
            let _ = self.loop_stop_now(stopped, false);
        }
        let Some(&parent) = started.first() else {
            return;
        };
        for plan in free.by_ref() {
            if self.loop_delegate_now(parent, plan).is_ok() {
                break;
            }
        }
        let chained: Vec<PlanId> = free.by_ref().take(2).collect();
        if !chained.is_empty() {
            let _ = self.chain_delegate_now(parent, "Follow-ups".to_owned(), chained);
        }
        let rest: Vec<PlanId> = free.collect();
        if let [a, b, c, d, e, f, g, h, i, j, ..] = rest[..] {
            self.seed_demo_stack([a, b, c, d, e, f, g, h, i, j]);
        }
    }

    /// A stack shaped as a tree for the demo, with every state a node can show: off `main`, a
    /// failed plan holding the plan stacked on it; a running plan with two delegated plans (one
    /// running, one failed) and two plans stacked beneath it, queued; and a done plan with its
    /// pull request, a plan stacked on it waiting for a slot and a skipped one.
    fn seed_demo_stack(&self, [a, b, c, d, e, f, g, h, i, j]: [PlanId; 10]) {
        let mut state = self.state();
        let mut chain = new_chain(
            "Billing rework".to_owned(),
            LoopOrigin::User,
            None,
            ChainSettings {
                on_failure: OnFailure::Skip,
                ..ChainSettings::default()
            },
        );
        chain.chain.state = ChainState::Running;
        let id = chain.chain.id;
        let now = UnixMillis::now();
        let mut failed = new_loop(
            a,
            LoopState::Failed,
            LoopSettings::default(),
            LoopOrigin::User,
            None,
        );
        failed.failure_reason = Some("Tests failed in the invoice migration".to_owned());
        failed.finished_at = Some(now);
        let running = new_loop(
            c,
            LoopState::Running,
            LoopSettings::default(),
            LoopOrigin::User,
            None,
        );
        let run = attempt(&mut state, &running);
        let mut child = new_loop(
            g,
            LoopState::Failed,
            running.settings.child(LoopOverrides::default()),
            LoopOrigin::Agent,
            Some(&running),
        );
        child.failure_reason = Some("The agent hit its turn limit".to_owned());
        child.finished_at = Some(now);
        let helper = new_loop(
            j,
            LoopState::Running,
            running.settings.child(LoopOverrides::default()),
            LoopOrigin::Agent,
            Some(&running),
        );
        attempt(&mut state, &helper);
        let waiting = new_loop(
            h,
            LoopState::Waiting,
            LoopSettings::default(),
            LoopOrigin::User,
            None,
        );
        let entry = |plan, parent, position, to: ChainEntryState| {
            let mut entry = new_entry(id, plan, position);
            entry.parent_plan_id = parent;
            entry.state = to;
            if to != ChainEntryState::Queued {
                entry.started_at = Some(now);
            }
            entry
        };
        let mut first = entry(a, None, 1, ChainEntryState::Failed);
        first.loop_id = Some(failed.id);
        first.failure_reason.clone_from(&failed.failure_reason);
        first.finished_at = Some(now);
        let mut second = entry(c, None, 2, ChainEntryState::Running);
        second.loop_id = Some(running.id);
        second.run_id = Some(run.id);
        let mut third = entry(f, None, 3, ChainEntryState::Done);
        third.pr_number = Some(41);
        third.finished_at = Some(now);
        let mut slotless = entry(h, Some(f), 7, ChainEntryState::Running);
        slotless.loop_id = Some(waiting.id);
        let mut skipped = entry(i, Some(f), 8, ChainEntryState::Skipped);
        skipped.failure_reason = Some("Its run could not start".to_owned());
        skipped.finished_at = Some(now);
        chain.entries = vec![
            first,
            entry(b, Some(a), 4, ChainEntryState::Queued),
            second,
            entry(d, Some(c), 5, ChainEntryState::Queued),
            entry(e, Some(d), 6, ChainEntryState::Queued),
            third,
            slotless,
            skipped,
        ];
        chain.touch();
        state
            .loops
            .loops
            .extend([failed, running, child, helper, waiting]);
        state.loops.chains.push(chain);
        Self::publish(&mut state, Change::ChainChanged(id));
    }

    pub(super) fn chain_create_now(
        &self,
        name: String,
        plan_ids: Vec<PlanId>,
        origin: LoopOrigin,
        parent: Option<LoopId>,
    ) -> Fallible<ChainDetail> {
        self.reach()?;
        let id = {
            let mut state = self.state();
            let mut settings = ChainSettings::default();
            if let Some(parent) = parent {
                let children = state.loops.children_of(parent);
                let parent = state.loops.loop_mut(parent)?.clone();
                check_delegation(&parent, children).map_err(refuse_loop)?;
                settings.driver.clone_from(&parent.settings.driver);
                settings.model.clone_from(&parent.settings.model);
                settings.effort.clone_from(&parent.settings.effort);
            }
            for plan in &plan_ids {
                state.loops.ensure_free(*plan)?;
            }
            let chain = new_chain(name, origin, parent, settings);
            let id = chain.chain.id;
            state.loops.chains.push(chain);
            Self::publish(&mut state, Change::ChainChanged(id));
            id
        };
        if plan_ids.is_empty() {
            self.chain_write(id, |_| Ok(()))
        } else {
            self.chain_add_now(id, plan_ids)
        }
    }

    /// A chain proposed under loop `parent`: it runs at once unless the parent's auto-start
    /// children is off, when it lands paused.
    pub(super) fn chain_delegate_now(
        &self,
        parent: LoopId,
        name: String,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ChainDetail> {
        let created = self.chain_create_now(name, plan_ids, LoopOrigin::User, Some(parent))?;
        let id = created.chain.id;
        self.chain_write(id, |state| {
            let auto_start = state.loops.loop_mut(parent)?.settings.auto_start_children;
            let chain = state.loops.chain_mut(id)?;
            if auto_start {
                chain.chain.state = ChainState::Running;
                chain.start_next();
            } else {
                chain.chain.state = ChainState::Paused;
            }
            Ok(())
        })
    }

    pub(super) fn chain_delete_now(&self, id: ChainId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        let chain = state.loops.chain_mut(id)?;
        if chain
            .entries
            .iter()
            .any(|e| e.state == ChainEntryState::Running)
        {
            return Err(ClientFailure::new(
                FailureKind::Other,
                "A chain with a plan running cannot be deleted",
            ));
        }
        state.loops.chains.retain(|c| c.chain.id != id);
        Self::publish(&mut state, Change::ChainChanged(id));
        Ok(())
    }

    pub(super) fn chain_add_now(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            for (i, plan) in plan_ids.iter().enumerate() {
                if state.plans.iter().all(|p| p.id != *plan) {
                    return Err(not_found("Plan"));
                }
                let chain = state.loops.chain_mut(id)?;
                if chain.entries.iter().any(|e| e.plan_id == *plan) || plan_ids[..i].contains(plan)
                {
                    return Err(refuse(ChainRefusal::AlreadyInChain {
                        chain_id: id,
                        plan_id: *plan,
                    }));
                }
                state.loops.ensure_free(*plan)?;
            }
            let chain = state.loops.chain_mut(id)?;
            for plan in plan_ids {
                let position = chain.next_position();
                chain.entries.push(new_entry(id, plan, position));
            }
            Ok(())
        })
    }

    /// `chain.addUnder`: plans stacked on `parent` (`None`: from `main`), after its children.
    pub(super) fn chain_add_under_now(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
        parent: Option<PlanId>,
    ) -> Fallible<ChainDetail> {
        if let Some(parent_plan_id) = parent {
            let known = self.chain_write(id, |state| {
                let chain = state.loops.chain_mut(id)?;
                if chain.entries.iter().any(|e| e.plan_id == parent_plan_id) {
                    Ok(())
                } else {
                    Err(refuse(ChainRefusal::ParentNotInChain {
                        chain_id: id,
                        plan_id: plan_ids.first().copied().unwrap_or(parent_plan_id),
                        parent_plan_id,
                    }))
                }
            });
            known?;
        }
        self.chain_add_now(id, plan_ids.clone())?;
        self.chain_write(id, |state| {
            let chain = state.loops.chain_mut(id)?;
            for plan in &plan_ids {
                chain.entry_mut(*plan)?.parent_plan_id = parent;
            }
            Ok(())
        })
    }

    /// `chain.setParent`: a queued entry, with what stacks on it, moves under `parent`.
    pub(super) fn chain_set_parent_now(
        &self,
        id: ChainId,
        plan_id: PlanId,
        parent: Option<PlanId>,
    ) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            let chain = state.loops.chain_mut(id)?;
            let nodes: Vec<ChainNode> = chain
                .entries
                .iter()
                .map(|e| ChainNode::of(e, None))
                .collect();
            check_parent(id, &nodes, plan_id, parent).map_err(refuse)?;
            let position = chain.next_position();
            let entry = chain.entry_mut(plan_id)?;
            if entry.state != ChainEntryState::Queued {
                return Err(refuse(ChainRefusal::NotQueued {
                    chain_id: id,
                    plan_id,
                    state: entry.state,
                }));
            }
            entry.parent_plan_id = parent;
            entry.position = position;
            Ok(())
        })
    }

    pub(super) fn chain_remove_now(&self, id: ChainId, plan_id: PlanId) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            let chain = state.loops.chain_mut(id)?;
            let entry = chain.entry_mut(plan_id)?;
            if entry.state != ChainEntryState::Queued {
                return Err(refuse(ChainRefusal::NotQueued {
                    chain_id: id,
                    plan_id,
                    state: entry.state,
                }));
            }
            chain.entries.retain(|e| e.plan_id != plan_id);
            Ok(())
        })
    }

    pub(super) fn chain_reorder_now(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            let chain = state.loops.chain_mut(id)?;
            let queued_entries = || {
                chain
                    .entries
                    .iter()
                    .filter(|e| e.state == ChainEntryState::Queued)
            };
            let mut places: Vec<i64> = queued_entries().map(|e| e.position).collect();
            let mut queued: Vec<PlanId> = queued_entries().map(|e| e.plan_id).collect();
            let mut named = plan_ids.clone();
            named.sort();
            named.dedup();
            queued.sort();
            if named.len() != plan_ids.len() || named != queued {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    "The order must name every queued plan exactly once",
                ));
            }
            places.sort_unstable();
            for (plan, place) in plan_ids.iter().zip(places) {
                chain.entry_mut(*plan)?.position = place;
            }
            Ok(())
        })
    }

    pub(super) fn chain_retry_now(&self, id: ChainId, plan_id: PlanId) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            let chain = state.loops.chain_mut(id)?;
            let position = chain.next_position();
            let entry = chain.entry_mut(plan_id)?;
            entry
                .state
                .check(id, plan_id, ChainEntryState::Queued)
                .map_err(refuse)?;
            let loop_id = entry.loop_id;
            *entry = new_entry(id, plan_id, position);
            entry.loop_id = loop_id;
            Ok(())
        })
    }

    pub(super) fn chain_clear_finished_now(&self, id: ChainId) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            state
                .loops
                .chain_mut(id)?
                .entries
                .retain(|e| !e.state.is_finished());
            Ok(())
        })
    }

    pub(super) fn chain_settings_now(
        &self,
        id: ChainId,
        patch: ChainSettingsPatch,
    ) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            let chain = &mut state.loops.chain_mut(id)?.chain;
            if let Some(name) = patch.name {
                chain.name = name;
            }
            let settings = &mut chain.settings;
            if let Some(stack) = patch.stack {
                settings.set_stack(stack);
            }
            if let Some(on_failure) = patch.on_failure {
                settings.set_on_failure(on_failure);
            }
            if let Some(keep_order) = patch.keep_order {
                settings.keep_order = keep_order;
            }
            for (field, patch) in [
                (&mut settings.driver, patch.driver),
                (&mut settings.model, patch.model),
                (&mut settings.effort, patch.effort),
            ] {
                apply(field, patch);
            }
            Ok(())
        })
    }

    pub(super) fn chain_command_now(
        &self,
        id: ChainId,
        command: ChainCommand,
    ) -> Fallible<ChainDetail> {
        self.chain_write(id, |state| {
            let chain = state.loops.chain_mut(id)?;
            if command == ChainCommand::Start
                && chain.chain.state != ChainState::Running
                && chain
                    .entries
                    .iter()
                    .all(|e| e.state != ChainEntryState::Queued)
            {
                return Err(refuse(ChainRefusal::NothingQueued { chain_id: id }));
            }
            chain.chain.state = chain.chain.state.apply(id, command).map_err(refuse)?;
            match command {
                ChainCommand::Start => chain.start_next(),
                ChainCommand::Stop => {
                    let now = UnixMillis::now();
                    for entry in chain
                        .entries
                        .iter_mut()
                        .filter(|e| e.state == ChainEntryState::Running)
                    {
                        entry.state = ChainEntryState::Failed;
                        entry.failure_reason = Some("Stopped".to_owned());
                        entry.finished_at = Some(now);
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }

    /// Play the runner for a test: settle the running entry of `plan_id` in whichever chain runs
    /// it (done, failed or skipped), then start that chain's next queued entry or, with none
    /// left, drain it. Publishes its change.
    ///
    /// # Errors
    ///
    /// The refusal when `plan_id` is not running in a chain.
    pub fn settle_chain_entry(
        &self,
        plan_id: PlanId,
        to: ChainEntryState,
        pr: Option<(i64, &str)>,
    ) -> Fallible<ChainDetail> {
        let id = self
            .state()
            .loops
            .chains
            .iter()
            .find(|c| {
                c.entries
                    .iter()
                    .any(|e| e.plan_id == plan_id && e.state == ChainEntryState::Running)
            })
            .map(|c| c.chain.id)
            .ok_or_else(|| not_found("A running chain entry"))?;
        self.chain_write(id, |state| {
            let chain = state.loops.chain_mut(id)?;
            let entry = chain.entry_mut(plan_id)?;
            entry.state.check(id, plan_id, to).map_err(refuse)?;
            entry.state = to;
            entry.finished_at = Some(UnixMillis::now());
            if let Some((number, url)) = pr {
                entry.pr_number = Some(number);
                entry.pr_url = Some(url.to_owned());
            }
            if to == ChainEntryState::Failed {
                entry.failure_reason = Some("The run failed".to_owned());
            }
            if chain.chain.state.is_active() {
                chain.start_next();
                if chain
                    .entries
                    .iter()
                    .all(|e| e.state != ChainEntryState::Running)
                {
                    chain.chain.state = ChainState::Idle;
                }
            }
            Ok(())
        })
    }

    // ----- loops -----

    pub(super) fn loop_overview_now(&self) -> Fallible<LoopsOverview> {
        self.reach()?;
        let state = self.state();
        let items = |keep: &dyn Fn(&Loop) -> bool| -> Vec<LoopItem> {
            state
                .loops
                .loops
                .iter()
                .filter(|l| keep(l))
                .map(|l| item(&state, l))
                .collect()
        };
        let mut active = items(&|l| l.state.is_active());
        active.sort_by_key(|i| {
            (
                i.looped.state != LoopState::Running,
                i.looped.origin.slot_rank(),
                i.looped.created_at,
            )
        });
        let mut paused = items(&|l| l.state == LoopState::Paused);
        paused.sort_by_key(|i| i.looped.created_at);
        let mut recent = items(&|l| {
            matches!(
                l.state,
                LoopState::Done | LoopState::Failed | LoopState::Stopped
            )
        });
        recent.sort_by_key(|i| {
            std::cmp::Reverse(i.looped.finished_at.unwrap_or(i.looped.updated_at))
        });
        recent.truncate(ot_client::RECENT_LOOPS_DEFAULT as usize);
        Ok(LoopsOverview {
            max_concurrent: slots(&state),
            active,
            paused,
            recent,
            chains: state
                .loops
                .chains
                .iter()
                .map(|c| snapshot(&state, c))
                .collect(),
        })
    }

    pub(super) fn loop_start_now(&self, plan_id: PlanId) -> Fallible<LoopStarted> {
        self.reach()?;
        let mut state = self.state();
        if state.plans.iter().all(|p| p.id != plan_id) {
            return Err(not_found("Plan"));
        }
        state.loops.ensure_free(plan_id)?;
        let to = state.loops.starting_state(slots(&state));
        let again = state
            .loops
            .loops
            .iter()
            .filter(|l| l.plan_id == plan_id)
            .max_by_key(|l| l.created_at)
            .filter(|l| {
                matches!(
                    l.state,
                    LoopState::Failed | LoopState::Stopped | LoopState::Paused
                )
            })
            .map(|l| l.id);
        let looped = match again {
            Some(id) => {
                let found = state.loops.loop_mut(id)?;
                found.state = to;
                found.failure_reason = None;
                found.updated_at = UnixMillis::now();
                found.started_at = Some(found.updated_at);
                found.clone()
            }
            None => {
                let looped = new_loop(plan_id, to, LoopSettings::default(), LoopOrigin::User, None);
                state.loops.loops.push(looped.clone());
                looped
            }
        };
        let run = attempt(&mut state, &looped);
        Self::publish(&mut state, Change::LoopChanged(looped.id));
        Ok(LoopStarted { looped, run })
    }

    /// `loop.startMany`: each plan in order, a refusal never stopping the rest.
    pub(super) fn loop_start_many_now(
        &self,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<Vec<ot_client::LoopStartOutcome>> {
        use ot_client::{LoopStartOutcome, LoopStartResult};
        self.reach()?;
        let mut seen = std::collections::HashSet::new();
        let mut outcomes = Vec::new();
        for plan_id in plan_ids {
            if !seen.insert(plan_id) {
                continue;
            }
            let result = match self.loop_start_now(plan_id) {
                Ok(started) => LoopStartResult::Started {
                    started: Box::new(started),
                    queued: None,
                },
                Err(failure) => match failure.conflict.as_deref() {
                    Some(Conflict::Loop(LoopRefusal::PlanBusy { .. })) => {
                        LoopStartResult::AlreadyQueued
                    }
                    Some(Conflict::Loop(refusal)) => LoopStartResult::Refused {
                        refusal: refusal.clone(),
                    },
                    _ => LoopStartResult::Failed {
                        message: failure.message,
                    },
                },
            };
            outcomes.push(LoopStartOutcome { plan_id, result });
        }
        Ok(outcomes)
    }

    pub(super) fn loop_resume_now(&self, id: LoopId) -> Fallible<LoopStarted> {
        self.reach()?;
        let mut state = self.state();
        let current = state.loops.loop_mut(id)?.clone();
        let to = state.loops.starting_state(slots(&state));
        current
            .state
            .check(id, LoopState::Waiting)
            .map_err(refuse_loop)?;
        state.loops.ensure_free(current.plan_id)?;
        let looped = state.loops.loop_mut(id)?;
        looped.state = to;
        looped.failure_reason = None;
        looped.updated_at = UnixMillis::now();
        looped.started_at = Some(looped.updated_at);
        let looped = looped.clone();
        let run = attempt(&mut state, &looped);
        Self::publish(&mut state, Change::LoopChanged(id));
        Ok(LoopStarted { looped, run })
    }

    pub(super) fn loop_stop_now(&self, id: LoopId, stop_children: bool) -> Fallible<Loop> {
        self.reach()?;
        let mut state = self.state();
        let stopped = Self::stop_one(&mut state, id, "stopped by the user")?;
        if stop_children {
            let mut parents = vec![id];
            while let Some(parent) = parents.pop() {
                let reason = format!("stopped with its parent loop {parent}");
                let loops: Vec<LoopId> = state
                    .loops
                    .loops
                    .iter()
                    .filter(|l| {
                        l.parent_loop_id == Some(parent)
                            && (l.state.is_active() || l.state == LoopState::Paused)
                    })
                    .map(|l| l.id)
                    .collect();
                for child in loops {
                    Self::stop_one(&mut state, child, &reason)?;
                    parents.push(child);
                }
                let chains: Vec<ChainId> = state
                    .loops
                    .chains
                    .iter()
                    .filter(|c| {
                        c.chain.parent_loop_id == Some(parent)
                            && matches!(
                                c.chain.state,
                                ChainState::Running | ChainState::Pausing | ChainState::Paused
                            )
                    })
                    .map(|c| c.chain.id)
                    .collect();
                for chain in chains {
                    state.loops.chain_mut(chain)?.chain.state = ChainState::Stopped;
                    Self::publish(&mut state, Change::ChainChanged(chain));
                }
            }
        }
        Ok(stopped)
    }

    fn stop_one(state: &mut State, id: LoopId, reason: &str) -> Fallible<Loop> {
        let looped = state.loops.loop_mut(id)?;
        if looped.state != LoopState::Stopped {
            looped
                .state
                .check(id, LoopState::Stopped)
                .map_err(refuse_loop)?;
            looped.state = LoopState::Stopped;
            looped.failure_reason = Some(reason.to_owned());
            looped.updated_at = UnixMillis::now();
            looped.finished_at = Some(looped.updated_at);
        }
        let looped = looped.clone();
        for run in state
            .runs
            .iter_mut()
            .filter(|r| r.loop_id == Some(id) && !r.status.is_settled())
        {
            run.status = RunStatus::Cancelled;
            run.settled_at = Some(UnixMillis::now());
        }
        Self::publish(state, Change::LoopChanged(id));
        Ok(looped)
    }

    pub(super) fn loop_delete_now(&self, id: LoopId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        if state.loops.loop_mut(id)?.state.is_active() {
            return Err(ClientFailure::new(
                FailureKind::Other,
                "An active loop cannot be deleted; stop it first",
            ));
        }
        state.loops.loops.retain(|l| l.id != id);
        for child in state
            .loops
            .loops
            .iter_mut()
            .filter(|l| l.parent_loop_id == Some(id))
        {
            child.parent_loop_id = None;
        }
        for chain in state
            .loops
            .chains
            .iter_mut()
            .filter(|c| c.chain.parent_loop_id == Some(id))
        {
            chain.chain.parent_loop_id = None;
        }
        Self::publish(&mut state, Change::LoopChanged(id));
        Ok(())
    }

    pub(super) fn loop_settings_now(&self, id: LoopId, patch: LoopSettingsPatch) -> Fallible<Loop> {
        self.reach()?;
        let mut state = self.state();
        let looped = state.loops.loop_mut(id)?;
        apply(&mut looped.settings.driver, patch.driver);
        apply(&mut looped.settings.model, patch.model);
        apply(&mut looped.settings.effort, patch.effort);
        if let Some(on) = patch.auto_start_children {
            looped.settings.auto_start_children = on;
        }
        looped.updated_at = UnixMillis::now();
        let looped = looped.clone();
        Self::publish(&mut state, Change::LoopChanged(id));
        Ok(looped)
    }

    pub(super) fn loop_delegate_now(
        &self,
        parent: LoopId,
        plan_id: PlanId,
    ) -> Fallible<LoopDelegated> {
        self.reach()?;
        let mut state = self.state();
        if state.plans.iter().all(|p| p.id != plan_id) {
            return Err(not_found("Plan"));
        }
        let children = state.loops.children_of(parent);
        let parent = state.loops.loop_mut(parent)?.clone();
        check_delegation(&parent, children).map_err(refuse_loop)?;
        state.loops.ensure_free(plan_id)?;
        let settings = parent.settings.child(LoopOverrides::default());
        let to = if parent.settings.auto_start_children {
            state.loops.starting_state(slots(&state))
        } else {
            LoopState::Paused
        };
        let looped = new_loop(plan_id, to, settings, LoopOrigin::User, Some(&parent));
        state.loops.loops.push(looped.clone());
        let run = to.is_active().then(|| attempt(&mut state, &looped));
        Self::publish(&mut state, Change::LoopChanged(looped.id));
        Ok(LoopDelegated { looped, run })
    }

    /// Play the runner for a test: settle loop `id`'s attempt in hand as done or failed, and
    /// start the oldest waiting loop in the slot it frees. Publishes its change.
    ///
    /// # Errors
    ///
    /// The refusal when the loop cannot move there.
    pub fn settle_loop(&self, id: LoopId, to: LoopState) -> Fallible<Loop> {
        self.reach()?;
        let mut state = self.state();
        let looped = state.loops.loop_mut(id)?;
        looped.state.check(id, to).map_err(refuse_loop)?;
        looped.state = to;
        looped.updated_at = UnixMillis::now();
        looped.finished_at = Some(looped.updated_at);
        if to == LoopState::Failed {
            looped.failure_reason = Some("The run failed".to_owned());
        }
        let looped = looped.clone();
        let status = if to == LoopState::Done {
            RunStatus::Completed
        } else {
            RunStatus::Failed
        };
        for run in state
            .runs
            .iter_mut()
            .filter(|r| r.loop_id == Some(id) && !r.status.is_settled())
        {
            run.status = status;
            run.settled_at = Some(UnixMillis::now());
        }
        Self::publish(&mut state, Change::LoopChanged(id));
        if let Some(next) = state
            .loops
            .loops
            .iter_mut()
            .filter(|l| l.state == LoopState::Waiting)
            .min_by_key(|l| (l.origin.slot_rank(), l.created_at))
        {
            next.state = LoopState::Running;
            let next = next.id;
            Self::publish(&mut state, Change::LoopChanged(next));
        }
        Ok(looped)
    }
}

fn apply(field: &mut Option<String>, patch: Patch<String>) {
    match patch {
        Patch::Keep => {}
        Patch::Clear => *field = None,
        Patch::Set(value) => *field = Some(value),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::{Demo, MemoryDaemon};
    use crate::loops::{
        Event, LoopsModel, StackKey, StackNodeKind, StackNodeState, StackTreeItemView,
    };

    /// `OT_DEMO_LOOPS`'s tree-shaped stack shows every state a node can be in on the board, so
    /// the route can be checked without a live run.
    #[test]
    fn the_demo_stack_shows_every_node_state() {
        let daemon = MemoryDaemon::new(Demo::default());
        daemon.seed_demo_loops();
        let overview = daemon.loop_overview_now().expect("overview");
        let id = overview
            .chains
            .iter()
            .find(|c| c.chain.name == "Billing rework")
            .expect("the demo stack")
            .chain
            .id;
        let mut model = LoopsModel::default();
        model.set_online(true);
        model.update(Event::Refresh);
        model.update(Event::Loaded {
            generation: 1,
            overview,
        });
        model.show_stack(StackKey::Chain(id));
        let panel = model.view().panel.expect("the stack's panel");
        let nodes: Vec<_> = panel
            .rows
            .iter()
            .filter_map(|row| match &row.item {
                StackTreeItemView::Node(node) => Some((row.depth, node)),
                StackTreeItemView::AddSlot(_) => None,
            })
            .collect();
        let states: HashSet<_> = nodes
            .iter()
            .filter(|(_, n)| n.kind == StackNodeKind::Plan)
            .map(|(_, n)| n.state)
            .collect();
        for state in [
            StackNodeState::Queued,
            StackNodeState::Held,
            StackNodeState::Waiting,
            StackNodeState::Running,
            StackNodeState::Done,
            StackNodeState::Failed,
            StackNodeState::Skipped,
        ] {
            assert!(states.contains(&state), "no plan is {state:?}");
        }
        let delegated: HashSet<_> = nodes
            .iter()
            .filter(|(_, n)| n.kind == StackNodeKind::Delegated)
            .map(|(_, n)| n.state)
            .collect();
        assert_eq!(
            delegated,
            HashSet::from([StackNodeState::Running, StackNodeState::Failed])
        );
        assert!(
            nodes.iter().any(|(depth, _)| *depth >= 2),
            "a stack two deep"
        );
    }
}
