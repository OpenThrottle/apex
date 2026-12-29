//! Starting a loop and its attempts (OT plan 01a25266): what `loop.start`, `loop.resume` and the
//! `run.start` wrapper share.
//!
//! A loop's attempt is a plan run queued for a loop slot ([`ot_loop::PlanRuns::start`], ranked by
//! the loop's origin): the loop goes `WAITING`, the attempt is queued, and the loop is `RUNNING`
//! with it linked. The slot workers decide when the attempt actually runs, and the chain runner
//! settles the loop when the attempt does. The plan guard (decision 4) is the store's, asked when
//! the loop is created or made active again.
//!
//! Delegation (decisions 8-11) is here too: a loop's agent delegates a child loop or chain
//! ([`Service::delegate_loop`], [`Service::delegate_chain`]), naming its own loop as the parent
//! (`OT_LOOP_ID` in the attempt's environment). The store records the lineage and enforces the
//! depth and child limits and the inheritance; this layer adds the parent's access as the child's
//! cap, starts a child that does not land paused, and stops a parent's children on request
//! ([`Service::stop_loop_tree`]). A parent never waits for its children.

use jsonrpsee::types::ErrorObjectOwned;
use ot_api::domain::{
    ChainSettings, ChainState, ChatAccess, Loop, LoopId, LoopOverrides, LoopRefusal, LoopState,
    Patch, PlanId,
};
use ot_api::{
    ApiError, ChainDetail, ChainPlan, Conflict, LoopChildren, LoopDelegated, LoopSettingsPatch,
    LoopStartOutcome, LoopStartResult, LoopStarted,
};
use std::sync::Arc;

use ot_loop::{PlanRunner, PreparedRun, RunConfig, RunnerConfig, StartOptions};
use ot_store::{NewChain, NewLoop};

use crate::Service;
use crate::rpc::{loop_error, store_error};

/// The reason a child records when it is stopped with its parent.
fn stopped_with(parent: LoopId) -> String {
    format!("stopped with its parent loop {parent}")
}

/// What `loop.start` was asked for: the loop's settings and the attempt's branch.
#[derive(Clone, Debug, Default)]
pub(crate) struct LoopRequest {
    pub(crate) overrides: LoopOverrides,
    pub(crate) branch: Option<String>,
}

impl Service {
    /// Start `plan_id`'s loop as the user: its latest loop again when that one failed, stopped
    /// or is paused (with the settings given applied), else a new loop. Either way with a new
    /// attempt.
    pub(crate) async fn start_plan_loop(
        &self,
        plan_id: PlanId,
        request: LoopRequest,
    ) -> Result<LoopStarted, ErrorObjectOwned> {
        self.settle_finished_loops().await;
        let latest = self
            .store
            .plan_loops(plan_id)
            .await
            .map_err(store_error)?
            .into_iter()
            .next();
        if let Some(latest) = latest.filter(|item| {
            matches!(
                item.state,
                LoopState::Failed | LoopState::Stopped | LoopState::Paused
            )
        }) {
            let id = latest.id;
            let overrides = request.overrides;
            let set = |value: Option<String>| value.map_or(Patch::Keep, Patch::Set);
            let patch = LoopSettingsPatch {
                driver: set(overrides.driver),
                model: set(overrides.model),
                effort: set(overrides.effort),
                auto_start_children: overrides.auto_start_children,
            };
            if patch != LoopSettingsPatch::default() {
                self.store
                    .update_loop_settings(id, patch)
                    .await
                    .map_err(store_error)?;
            }
            let waiting = self.store.start_loop(id).await.map_err(store_error)?;
            return self.begin_attempt(waiting, request.branch, false).await;
        }
        let created = self
            .store
            .create_loop(NewLoop {
                plan_id,
                parent_loop_id: None,
                overrides: request.overrides,
                access_cap: None,
            })
            .await
            .map_err(store_error)?;
        self.begin_attempt(created, request.branch, true).await
    }

    /// Start a loop for each of `plan_ids` in the order given (so loops are created, and take
    /// slots, in that order), each with the plan's own saved settings. A plan with an active
    /// loop or a chain entry holding it is reported `AlreadyQueued`, a plan named twice starts
    /// once, and a refusal never stops the rest (plan 01a28ffd, decision 8).
    pub(crate) async fn start_plan_loops(
        &self,
        plan_ids: Vec<PlanId>,
    ) -> Result<Vec<LoopStartOutcome>, ErrorObjectOwned> {
        let mut seen = std::collections::HashSet::new();
        let mut outcomes = Vec::with_capacity(plan_ids.len());
        for plan_id in plan_ids {
            if !seen.insert(plan_id) {
                continue;
            }
            let result = match self.start_plan_loop(plan_id, LoopRequest::default()).await {
                Ok(started) => {
                    let queued = self
                        .store
                        .plan_queue_places(&[plan_id])
                        .await
                        .map_err(store_error)?
                        .remove(&plan_id);
                    LoopStartResult::Started {
                        started: Box::new(started),
                        queued,
                    }
                }
                Err(err) => match Conflict::from_error(&err) {
                    Some(Conflict::Loop(LoopRefusal::PlanBusy { .. })) => {
                        LoopStartResult::AlreadyQueued
                    }
                    Some(Conflict::Loop(refusal)) => LoopStartResult::Refused { refusal },
                    _ => LoopStartResult::Failed {
                        message: err.message().to_owned(),
                    },
                },
            };
            outcomes.push(LoopStartOutcome { plan_id, result });
        }
        Ok(outcomes)
    }

    /// Delegate a loop of `plan_id` from `parent_id` (decisions 8-11). The store checks the depth
    /// and child limits and the plan guard, and passes down the parent's settings under
    /// `request`'s overrides; the child's agents are capped at the parent's access. It starts at
    /// once unless the parent's auto-start children is off, when it lands `PAUSED` with no
    /// attempt. An agent may only delegate from a running loop.
    pub(crate) async fn delegate_loop(
        &self,
        parent_id: LoopId,
        plan_id: PlanId,
        request: LoopRequest,
    ) -> Result<LoopDelegated, ErrorObjectOwned> {
        let parent = self.delegating_parent(parent_id).await?;
        let access_cap = Some(self.loop_access(&parent).await?);
        self.settle_finished_loops().await;
        let child = self
            .store
            .create_loop(NewLoop {
                plan_id,
                parent_loop_id: Some(parent.id),
                overrides: request.overrides,
                access_cap,
            })
            .await
            .map_err(store_error)?;
        tracing::info!(loop_id = %child.id, parent_loop_id = %parent.id, state = %child.state, "delegated a loop");
        if child.state != LoopState::Waiting {
            return Ok(LoopDelegated {
                looped: child,
                run: None,
            });
        }
        let started = self.begin_attempt(child, request.branch, true).await?;
        Ok(LoopDelegated {
            looped: started.looped,
            run: Some(started.run),
        })
    }

    /// Delegate a chain of plans from `parent_id`, `plan_ids` as a line or `tree` as a tree
    /// ([`NewChain`]): one child of it, whatever its shape.
    /// Its default driver, model and effort are the parent's unless `settings` names them; its
    /// loops' agents are capped at the parent's access. It runs at once unless the parent's
    /// auto-start children is off, when it lands `PAUSED`.
    pub(crate) async fn delegate_chain(
        &self,
        parent_id: LoopId,
        name: String,
        plan_ids: Vec<PlanId>,
        tree: Vec<ChainPlan>,
        settings: Option<ChainSettings>,
    ) -> Result<ChainDetail, ErrorObjectOwned> {
        let parent = self.delegating_parent(parent_id).await?;
        let access_cap = Some(self.loop_access(&parent).await?);
        let mut settings = settings.unwrap_or_default();
        settings.driver = settings.driver.or_else(|| parent.settings.driver.clone());
        settings.model = settings.model.or_else(|| parent.settings.model.clone());
        settings.effort = settings.effort.or_else(|| parent.settings.effort.clone());
        self.settle_finished_loops().await;
        let chain = self
            .store
            .create_chain(NewChain {
                name,
                settings,
                plan_ids,
                tree,
                parent_loop_id: Some(parent.id),
                access_cap,
                start: false,
            })
            .await
            .map_err(store_error)?;
        tracing::info!(chain_id = %chain.chain.id, parent_loop_id = %parent.id, state = %chain.chain.state, "delegated a chain");
        Ok(chain)
    }

    /// The loop a delegate call names as its parent. An agent delegates only from a running
    /// loop (its own attempt's); the user may propose children under any loop that is not done.
    async fn delegating_parent(&self, id: LoopId) -> Result<Loop, ErrorObjectOwned> {
        let parent = self
            .store
            .get_loop(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("loop {id}")))?;
        let refused = if self.caller.is_agent() {
            parent.state != LoopState::Running
        } else {
            parent.state == LoopState::Done
        };
        if refused {
            return Err(ApiError::Invalid(format!(
                "loop {id} is {}: only a running loop delegates",
                parent.state
            ))
            .into());
        }
        Ok(parent)
    }

    /// What `looped`'s attempts' agents may do: its plan's run config `permissionMode`, under its
    /// own cap. A child's agents are capped at this (decision 11).
    async fn loop_access(&self, looped: &Loop) -> Result<ChatAccess, ErrorObjectOwned> {
        let plan = self
            .store
            .get_plan(looped.plan_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("plan {}", looped.plan_id)))?;
        let mut config = RunConfig::from_plan(plan.run_config.as_ref()).map_err(|err| {
            ApiError::Invalid(format!(
                "plan {}'s run config does not read: {err}",
                looped.plan_id
            ))
        })?;
        config.cap_access(looped.access_cap);
        Ok(config.access())
    }

    /// What loop `id` delegated: its child loops and chains, oldest first.
    pub(crate) async fn loop_children(&self, id: LoopId) -> Result<LoopChildren, ErrorObjectOwned> {
        if self
            .store
            .get_loop(id)
            .await
            .map_err(store_error)?
            .is_none()
        {
            return Err(ApiError::NotFound(format!("loop {id}")).into());
        }
        let found = self.store.loop_children(id).await.map_err(store_error)?;
        let mut chains = Vec::with_capacity(found.chains.len());
        for chain in found.chains {
            chains.push(self.store.chain(chain).await.map_err(store_error)?);
        }
        Ok(LoopChildren {
            loops: found.loops,
            chains,
        })
    }

    /// Stop loop `id` with `reason`, and with `children` every loop and chain it delegated and
    /// theirs in turn (decision 9: children are independent unless the user asks). A child that
    /// is already finished, or a chain that is idle or stopped, is left as it is; one that
    /// cannot be stopped is logged and skipped, so the rest still stop.
    ///
    /// A stopped loop whose attempt still waits for a slot has it cancelled at once (it settles
    /// `CANCELLED` and leaves the queue), instead of at the next poll of the loop watcher; so has
    /// one a chain drives, whose entry the chain runner then settles.
    pub(crate) async fn stop_loop_tree(
        &self,
        id: LoopId,
        reason: &str,
        children: bool,
    ) -> Result<Loop, ErrorObjectOwned> {
        let result = self.stop_loop_tree_now(id, reason, children).await;
        self.settle_finished_loops().await;
        if let Err(err) = self.cancel_stopped_entries().await {
            tracing::warn!(loop_id = %id, %err, "could not cancel the runs of stopped chain entries");
        }
        result
    }

    async fn stop_loop_tree_now(
        &self,
        id: LoopId,
        reason: &str,
        children: bool,
    ) -> Result<Loop, ErrorObjectOwned> {
        let stopped = self
            .store
            .stop_loop(id, Some(reason))
            .await
            .map_err(store_error)?;
        if !children {
            return Ok(stopped);
        }
        let mut parents = vec![id];
        let mut seen = std::collections::HashSet::from([id]);
        while let Some(parent) = parents.pop() {
            let found = self
                .store
                .loop_children(parent)
                .await
                .map_err(store_error)?;
            let why = stopped_with(parent);
            for child in found.loops {
                if !seen.insert(child.id) {
                    continue;
                }
                if !child.state.is_finished()
                    && let Err(err) = self.store.stop_loop(child.id, Some(&why)).await
                {
                    tracing::warn!(loop_id = %child.id, %err, "could not stop a child loop with its parent");
                }
                parents.push(child.id);
            }
            for chain_id in found.chains {
                let chain = match self.store.chain(chain_id).await {
                    Ok(chain) => chain,
                    Err(err) => {
                        tracing::warn!(%chain_id, %err, "could not read a child chain to stop it");
                        continue;
                    }
                };
                if matches!(
                    chain.chain.state,
                    ChainState::Running | ChainState::Pausing | ChainState::Paused
                ) && let Err(err) = self.store.stop_chain(chain_id).await
                {
                    tracing::warn!(%chain_id, %err, "could not stop a child chain with its parent");
                }
                // The chain's loops may have delegated in turn.
                for entry in &chain.entries {
                    if let Some(loop_id) = entry.entry.loop_id
                        && seen.insert(loop_id)
                    {
                        parents.push(loop_id);
                    }
                }
            }
        }
        Ok(stopped)
    }

    /// Start loop `id` again with a new attempt: a paused one, or a failed or stopped one.
    pub(crate) async fn resume_loop(&self, id: LoopId) -> Result<LoopStarted, ErrorObjectOwned> {
        self.settle_finished_loops().await;
        let waiting = self.store.start_loop(id).await.map_err(store_error)?;
        self.begin_attempt(waiting, None, false).await
    }

    /// Settle every loop no chain drives whose attempt has settled, as the chain runner's next
    /// pass would, so a plan whose run just finished is free at once rather than after the poll.
    async fn settle_finished_loops(&self) {
        if let Err(err) = self.watch_standalone_loops().await {
            tracing::warn!(%err, "could not settle finished loops before starting one");
        }
    }

    /// A runner that only answers what a run's claim would refuse.
    fn run_checker(&self) -> PlanRunner {
        PlanRunner::new(
            self.store.clone(),
            RunnerConfig {
                worktree_defaults: self.worktree_defaults(),
                textgen: self.textgen(),
                ..RunnerConfig::new(self.config.worktrees_root.clone())
            },
            self.drivers.clone(),
            Arc::clone(&self.forges),
        )
    }

    /// [`ot_loop::PlanRuns::prepare`] for a chain's entry, or why its run cannot start: its agent
    /// may be switched off where the plan runs.
    pub(crate) async fn prepare_entry(
        &self,
        plan_id: PlanId,
        options: StartOptions,
    ) -> Result<PreparedRun, String> {
        let driver = options.driver.as_deref();
        if let Some(why) = self.run_checker().agent_refusal(plan_id, driver).await {
            return Err(why);
        }
        let prepared = self.runs.prepare(plan_id, options).await;
        prepared.map_err(|err| err.to_string())
    }

    /// Queue the attempt of `waiting`, a loop that is `WAITING`, and mark it running with it, in
    /// one transaction. When the attempt cannot be queued the loop stops with the reason (and a
    /// loop created for this call is deleted, leaving nothing behind); when the loop moved
    /// meanwhile no attempt is queued.
    async fn begin_attempt(
        &self,
        waiting: Loop,
        branch: Option<String>,
        created: bool,
    ) -> Result<LoopStarted, ErrorObjectOwned> {
        let id = waiting.id;
        let settings = &waiting.settings;
        // The read-only part of the claim's checks (agent, browser sites, worktree), so the user hears
        // a refusal now and not after the run waited for a slot. The claim checks again.
        let checker = self.run_checker();
        let plan_id = waiting.plan_id;
        let driver = settings.driver.as_deref();
        let refusal = if let Some(reason) = checker.agent_refusal(plan_id, driver).await {
            Some(LoopRefusal::AgentOff { plan_id, reason })
        } else if let Some((repository_id, reason)) = checker.browser_refusal(plan_id, driver).await
        {
            Some(LoopRefusal::BrowserSitesRefused {
                plan_id,
                repository_id,
                reason,
            })
        } else {
            checker
                .worktree_refusal(plan_id, branch.as_deref())
                .await
                .map(|reason| LoopRefusal::WorktreeRefused { plan_id, reason })
        };
        if let Some(refusal) = refusal {
            let reason = refusal.to_string();
            let stopped = self.store.stop_loop(id, Some(&reason)).await;
            match stopped {
                Ok(_) if created => {
                    if let Err(delete) = self.store.delete_loop(id).await {
                        tracing::warn!(loop_id = %id, %delete, "could not delete a loop whose start was refused");
                    }
                }
                Ok(_) => {}
                Err(stop) => {
                    tracing::warn!(loop_id = %id, %stop, "could not stop a loop whose start was refused");
                }
            }
            return Err(ApiError::Conflict(Conflict::Loop(refusal)).into());
        }
        let critical_path_ms = self.standalone_path(waiting.plan_id).await;
        tracing::info!(loop_id = %id, plan_id = %waiting.plan_id, ?critical_path_ms, "ranking a loop's attempt");
        let options = StartOptions {
            model: settings.model.clone(),
            branch,
            critical_path_ms,
            driver: settings.driver.clone(),
            effort: settings.effort.clone(),
            origin: waiting.origin,
            loop_id: Some(id),
            access_cap: waiting.access_cap,
            ..StartOptions::default()
        };
        let prepared = match self.runs.prepare(waiting.plan_id, options).await {
            Ok(prepared) => prepared,
            Err(err) => {
                let reason = format!("its attempt could not start: {err}");
                if let Err(stop) = self.store.stop_loop(id, Some(&reason)).await {
                    tracing::warn!(loop_id = %id, %stop, "could not stop a loop whose attempt failed to start");
                } else if created && let Err(delete) = self.store.delete_loop(id).await {
                    tracing::warn!(loop_id = %id, %delete, "could not delete a loop whose attempt failed to start");
                }
                return Err(loop_error(err));
            }
        };
        // The run is written with its `loop_id`, in the transaction that makes the loop run it:
        // the job runner cannot claim an attempt its loop does not yet hold. When the loop moved
        // meanwhile (stopped or paused), nothing is written. The reply is the run as created
        // (`QUEUED`), not a re-read: the runner may have claimed it since.
        let runs = &self.runs;
        let (looped, run) = self
            .store
            .begin_loop_attempt_with(id, async |conn| runs.create_in(conn, prepared).await)
            .await
            .map_err(loop_error)?;
        runs.wake();
        tracing::info!(loop_id = %id, run_id = %run.id, plan_id = %looped.plan_id, "began a loop's attempt");
        Ok(LoopStarted { looped, run })
    }
}

/// A `loop.start` whose driver, model, effort or branch is blank is refused.
pub(crate) fn check_request(request: &LoopRequest) -> Result<(), ErrorObjectOwned> {
    let overrides = &request.overrides;
    let blank =
        |value: &Option<String>| value.as_deref().is_some_and(|text| text.trim().is_empty());
    if blank(&overrides.driver)
        || blank(&overrides.model)
        || blank(&overrides.effort)
        || blank(&request.branch)
    {
        return Err(ApiError::Invalid(
            "a loop's driver, model, effort and branch cannot be blank".to_owned(),
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use jsonrpsee::core::params::ObjectParams;
    use serde_json::{Value, json};

    use crate::{Caller, Config, Service};

    fn params(value: Value) -> anyhow::Result<ObjectParams> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = value {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(object)
    }

    #[tokio::test]
    async fn an_agent_delegates_only_from_a_running_loop() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let user = service.methods_for(Caller::Local)?;
        let agent = service.methods_for(Caller::LEGACY_AGENT)?;
        let plan = |title: &str| json!({ "plan": { "title": title, "author": "visormatt", "category": "feature" } });
        let p: Value = user.call("plan.create", params(plan("p"))?).await?;
        let started: Value = user
            .call(
                "loop.start",
                params(json!({ "planId": p["id"], "driver": "stub" }))?,
            )
            .await?;
        let parent = started["loop"]["id"].clone();

        let c: Value = agent.call("plan.create", params(plan("c"))?).await?;
        let delegated: Value = agent
            .call(
                "loop.delegate",
                params(json!({ "planId": c["id"], "parentLoopId": parent }))?,
            )
            .await?;
        assert_eq!(delegated["loop"]["origin"], "AGENT");
        assert_eq!(delegated["loop"]["accessCap"], "fullAccess");
        let children: Value = agent
            .call("loop.children", params(json!({ "id": parent }))?)
            .await?;
        assert_eq!(children["loops"].as_array().map(Vec::len), Some(1));

        // Stopped, the parent's agent can no longer delegate; the user may still propose.
        let _: Value = user
            .call("loop.stop", params(json!({ "id": parent }))?)
            .await?;
        let d: Value = agent.call("plan.create", params(plan("d"))?).await?;
        let refused = agent
            .call::<_, Value>(
                "loop.delegate",
                params(json!({ "planId": d["id"], "parentLoopId": parent }))?,
            )
            .await;
        let Err(jsonrpsee::MethodsError::JsonRpc(err)) = refused else {
            anyhow::bail!("an agent delegated from a stopped loop: {refused:?}");
        };
        assert!(
            err.message().contains("only a running loop delegates"),
            "{err:?}"
        );
        let proposed: Value = user
            .call(
                "chain.delegate",
                params(json!({ "parentLoopId": parent, "name": "c", "planIds": [d["id"]] }))?,
            )
            .await?;
        assert_eq!(proposed["origin"], "AGENT");
        // The agent cannot stop or delete loops.
        assert!(
            agent
                .call::<_, Value>("loop.stop", params(json!({ "id": parent }))?)
                .await
                .is_err()
        );
        Ok(())
    }
}
