//! delegate_plan and delegate_chain (OT plan 01a25266, decision 7): a running loop's agent starts
//! a child loop of a plan, or a child chain of plans. The parent never waits for them.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{ChainSettings, LoopId, OnFailure, PlanId};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{
    Outcome, StringList, ToolDef, ToolError, ToolResult, id, non_blank, to_json, tool,
};

/// The variable a loop attempt's agent gets with its loop's id (`ot_loop::LOOP_ID_ENV`; this
/// binary does not depend on ot-loop). It names the parent when the call does not.
const LOOP_ID_ENV: &str = "OT_LOOP_ID";

const LIMITS: &str = "A child loop sits one level below its parent and a grandchild cannot \
     delegate (depth limit 2); a loop has at most 5 children, and a delegated chain counts as one. \
     A plan that already has an active loop, or is queued, running or failed in a chain, is \
     refused, naming the loop or chain that holds it.";

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<DelegatePlan, _, _>(
            "delegate_plan",
            format!(
                "Delegate an OpenThrottle plan to a child loop: otd works the plan task by task \
                 to a PR in its own worktree, headless, while you carry on. Returns at once; you \
                 never wait for it (read it later with get_plan_runs). The child inherits this \
                 loop's driver, model, effort and auto-start-children setting unless given here, \
                 and its agents' access never exceeds this loop's. It waits for a free slot, \
                 after the user's loops, unless this loop's auto-start children is off: then it \
                 lands PAUSED as a proposal for the user to start. The parent is this loop (from \
                 OT_LOOP_ID) unless `parentLoopId` names one. {LIMITS} To hand one OT task to an \
                 agent instead, use delegate_task."
            ),
            delegate_plan,
        ),
        tool::<DelegateChain, _, _>(
            "delegate_chain",
            format!(
                "Delegate an ordered chain of OpenThrottle plans: otd runs them one after \
                 another as child loops, each to its own PR. With `stack` (default true) each \
                 plan's branch starts from the last completed one's; `onFailure` is stop \
                 (default) or skip. Returns at once; you never wait for it. Its loops take this \
                 loop's driver, model and effort unless given here, and their access never \
                 exceeds this loop's. It runs at once unless this loop's auto-start children is \
                 off: then it lands PAUSED. The parent is this loop (from OT_LOOP_ID) unless \
                 `parentLoopId` names one. {LIMITS} For a single plan, use delegate_plan."
            ),
            delegate_chain,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DelegatePlan {
    /// The plan the child loop works.
    plan_id: String,
    /// The agent driver; defaults to the parent loop's.
    #[serde(default)]
    driver: Option<String>,
    /// The driver's model id; defaults to the parent loop's.
    #[serde(default)]
    model: Option<String>,
    /// The driver's effort; defaults to the parent loop's.
    #[serde(default)]
    effort: Option<String>,
    /// Whether the child's own children start at once; defaults to the parent loop's setting.
    #[serde(default)]
    auto_start_children: Option<bool>,
    /// The branch its first attempt works on, when it starts at once.
    #[serde(default)]
    branch: Option<String>,
    /// The parent loop; defaults to the loop this agent runs in.
    #[serde(default)]
    parent_loop_id: Option<String>,
}

/// What a chain does when one of its plans fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum Failure {
    /// Stop the chain.
    #[default]
    Stop,
    /// Go on with the next plan.
    Skip,
}

impl From<Failure> for OnFailure {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Stop => Self::Stop,
            Failure::Skip => Self::Skip,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DelegateChain {
    /// What to call the chain.
    name: String,
    /// The plans, in the order they run.
    plan_ids: StringList,
    /// Each plan's branch starts from the last completed plan's in this chain (default true).
    #[serde(default)]
    stack: Option<bool>,
    /// stop (default) or skip.
    #[serde(default)]
    on_failure: Failure,
    /// The agent driver its loops use; defaults to the parent loop's.
    #[serde(default)]
    driver: Option<String>,
    /// The model its loops use; defaults to the parent loop's.
    #[serde(default)]
    model: Option<String>,
    /// The effort its loops use; defaults to the parent loop's.
    #[serde(default)]
    effort: Option<String>,
    /// The parent loop; defaults to the loop this agent runs in.
    #[serde(default)]
    parent_loop_id: Option<String>,
}

/// The parent: the argument, else this agent's loop from the environment.
fn parent(arg: Option<&str>, env: Option<String>) -> Result<LoopId, ToolError> {
    match (arg, env) {
        (Some(arg), _) => id("parentLoopId", arg),
        (None, Some(env)) if !env.trim().is_empty() => id(LOOP_ID_ENV, env.trim()),
        _ => Err(ToolError::new(
            "no parent loop: this agent is not running in an OpenThrottle loop, so pass \
             `parentLoopId` (from a chat, use delegate_task or delegate_chat)",
        )),
    }
}

/// The chain's settings from the call; a driver, model or effort left out is the parent's.
fn chain_settings(args: &DelegateChain) -> ChainSettings {
    let defaults = ChainSettings::default();
    ChainSettings {
        stack: args.stack.unwrap_or(defaults.stack),
        on_failure: args.on_failure.into(),
        driver: non_blank(args.driver.clone()),
        model: non_blank(args.model.clone()),
        effort: non_blank(args.effort.clone()),
    }
}

/// A serialized enum's wire name, for the text reply.
fn wire<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

async fn delegate_plan(shared: Arc<Shared>, args: DelegatePlan) -> ToolResult {
    let parent_id = parent(
        args.parent_loop_id.as_deref(),
        std::env::var(LOOP_ID_ENV).ok(),
    )?;
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let client = shared.client().await?;
    let delegated = client
        .loop_delegate(
            plan_id,
            parent_id,
            non_blank(args.driver),
            non_blank(args.model),
            non_blank(args.effort),
            args.auto_start_children,
            non_blank(args.branch),
        )
        .await?;
    let child = &delegated.looped;
    let mut text = format!(
        "Delegated plan {plan_id} to child loop {} of loop {parent_id} (depth {}), now {}.",
        child.id,
        child.depth,
        wire(&child.state),
    );
    match &delegated.run {
        Some(run) => text.push_str(&format!(
            " Its first attempt is {}; it starts when a slot is free.",
            run.id
        )),
        None => text.push_str(
            " Auto-start children is off for the parent, so it waits for the user to start it.",
        ),
    }
    text.push_str(" You do not wait for it; read its progress with get_plan_runs.");
    Ok(Outcome::new(
        text,
        json!({
            "loop": to_json(child)?,
            "run": delegated.run.as_ref().map(to_json).transpose()?,
        }),
    ))
}

async fn delegate_chain(shared: Arc<Shared>, args: DelegateChain) -> ToolResult {
    let parent_id = parent(
        args.parent_loop_id.as_deref(),
        std::env::var(LOOP_ID_ENV).ok(),
    )?;
    let name = args.name.trim().to_owned();
    if name.is_empty() {
        return Err(ToolError::new("a chain needs a name"));
    }
    if args.plan_ids.0.is_empty() {
        return Err(ToolError::new(
            "a chain needs at least one plan in `planIds`",
        ));
    }
    let plan_ids = args
        .plan_ids
        .0
        .iter()
        .map(|plan| id::<PlanId>("planIds", plan))
        .collect::<Result<Vec<_>, _>>()?;
    let settings = chain_settings(&args);
    let client = shared.client().await?;
    let chain = client
        .chain_delegate(parent_id, name, plan_ids, Some(settings))
        .await?;
    let mut text = format!(
        "Delegated chain {} ({}) of {} plan(s) from loop {parent_id}, now {}:\n",
        chain.chain.name,
        chain.chain.id,
        chain.entries.len(),
        wire(&chain.chain.state),
    );
    for (n, item) in chain.entries.iter().enumerate() {
        text.push_str(&format!(
            "{}. {} ({})\n",
            n + 1,
            item.title,
            item.entry.plan_id
        ));
    }
    text.push_str("You do not wait for it; read each plan's progress with get_plan_runs.");
    Ok(Outcome::new(text, json!({ "chain": to_json(&chain)? })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parent_is_the_argument_else_this_loop() {
        let a = "01a25266-9c46-7d8e-8b63-3a266532109f";
        let b = "01a25266-9c46-7d8e-8b63-3a266532109e";
        assert_eq!(
            parent(Some(a), Some(b.to_owned()))
                .ok()
                .map(|id| id.to_string()),
            Some(a.to_owned())
        );
        assert_eq!(
            parent(None, Some(b.to_owned()))
                .ok()
                .map(|id| id.to_string()),
            Some(b.to_owned())
        );
        assert!(parent(None, None).is_err());
        assert!(parent(None, Some(" ".to_owned())).is_err());
    }

    #[test]
    fn a_chain_takes_the_defaults_it_is_not_given() {
        let args: DelegateChain = serde_json::from_value(json!({
            "name": "Ship",
            "planIds": ["01a25266-9c46-7d8e-8b63-3a266532109f"],
        }))
        .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(chain_settings(&args), ChainSettings::default());
        let args: DelegateChain = serde_json::from_value(json!({
            "name": "Ship",
            "planIds": "01a25266-9c46-7d8e-8b63-3a266532109f",
            "stack": false,
            "onFailure": "skip",
            "model": "opus",
        }))
        .unwrap_or_else(|err| panic!("{err}"));
        let settings = chain_settings(&args);
        assert!(!settings.stack);
        assert_eq!(settings.on_failure, OnFailure::Skip);
        assert_eq!(settings.model.as_deref(), Some("opus"));
        assert_eq!(settings.driver, None);
    }
}
