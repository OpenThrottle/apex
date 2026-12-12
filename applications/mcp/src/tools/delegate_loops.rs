//! delegate_plan and delegate_chain (OT plan 01a25266, decision 7): a running loop's agent starts
//! a child loop of a plan, or a child chain of plans. The parent never waits for them.

use std::sync::Arc;

use ot_client::domain::{ChainSettings, LoopId, OnFailure, PlanId};
use ot_client::{ChainDetail, ChainPlan, OtApiClient};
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
                "Delegate a chain of OpenThrottle plans, run as child loops, each to its own PR. \
                 Give `planIds` for a line: each plan starts once the one before it is done, and \
                 with `stack` (default true) its branch starts from that plan's. Or give `tree` \
                 for a tree: each plan with the `parentPlanId` it waits for and stacks on, which \
                 must come before it in the list; plans with no parent start from main at once, \
                 side by side as slots allow. `onFailure` is stop (a failure stops the chain; the \
                 default with `stack`) or skip (it holds only the plans stacked beneath it; the \
                 default without). Returns at once; \
                 you never wait for it. Its loops take this \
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum Failure {
    /// Stop the chain.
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
    /// The plans as a line, in the order they run. Give this or `tree`.
    #[serde(default)]
    plan_ids: StringList,
    /// The plans as a tree, each with the plan it stacks on. Give this or `planIds`.
    #[serde(default)]
    tree: Vec<TreePlan>,
    /// Each plan's branch starts from the branch of the plan it waits for (default true).
    #[serde(default)]
    stack: Option<bool>,
    /// stop or skip; defaults to stop for a stacked chain and skip for an unstacked one.
    #[serde(default)]
    on_failure: Option<Failure>,
    /// The agent driver its loops use; defaults to the parent loop's.
    #[serde(default)]
    driver: Option<String>,
    /// The model its loops use; defaults to the parent loop's.
    #[serde(default)]
    model: Option<String>,
    /// The effort its loops use; defaults to the parent loop's.
    #[serde(default)]
    effort: Option<String>,
    /// Start the plans in the order given (tree order) instead of longest critical path first
    /// (default false).
    #[serde(default)]
    keep_order: bool,
    /// The parent loop; defaults to the loop this agent runs in.
    #[serde(default)]
    parent_loop_id: Option<String>,
}

/// One plan of a chain given as a tree.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TreePlan {
    /// The plan.
    plan_id: String,
    /// The plan it waits for and stacks on, given earlier in `tree`; leave it out to start from
    /// main.
    #[serde(default)]
    parent_plan_id: Option<String>,
}

/// The chain's plans from the call: a line from `planIds`, or a tree from `tree`.
fn chain_plans(args: &DelegateChain) -> Result<(Vec<PlanId>, Vec<ChainPlan>), ToolError> {
    match (args.plan_ids.0.is_empty(), args.tree.is_empty()) {
        (true, true) => Err(ToolError::new(
            "a chain needs at least one plan, in `planIds` or `tree`",
        )),
        (false, false) => Err(ToolError::new(
            "give the chain's plans as `planIds` or as `tree`, not both",
        )),
        (false, true) => Ok((
            args.plan_ids
                .0
                .iter()
                .map(|plan| id::<PlanId>("planIds", plan))
                .collect::<Result<Vec<_>, _>>()?,
            Vec::new(),
        )),
        (true, false) => Ok((
            Vec::new(),
            args.tree
                .iter()
                .map(|plan| {
                    Ok(ChainPlan {
                        plan_id: id("tree.planId", &plan.plan_id)?,
                        parent_plan_id: non_blank(plan.parent_plan_id.clone())
                            .map(|parent| id("tree.parentPlanId", &parent))
                            .transpose()?,
                    })
                })
                .collect::<Result<Vec<_>, ToolError>>()?,
        )),
    }
}

/// The chain's entries as an indented tree, one per line: depth first from the plans that start
/// from main, each stacked plan two spaces deeper than the plan it waits for.
fn tree_text(chain: &ChainDetail) -> String {
    let mut text = String::new();
    for row in chain.tree() {
        text.push_str(&format!(
            "{}- {} ({})\n",
            "  ".repeat(row.depth),
            row.item.title,
            row.item.entry.plan_id
        ));
    }
    text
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
    let mut settings = ChainSettings::stacked(args.stack.unwrap_or(true));
    if let Some(on_failure) = args.on_failure {
        settings.set_on_failure(on_failure.into());
    }
    settings.driver = non_blank(args.driver.clone());
    settings.model = non_blank(args.model.clone());
    settings.effort = non_blank(args.effort.clone());
    settings.keep_order = args.keep_order;
    settings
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
    let (plan_ids, tree) = chain_plans(&args)?;
    let settings = chain_settings(&args);
    let client = shared.client().await?;
    let chain = client
        .chain_delegate(
            parent_id,
            name,
            Some(plan_ids).filter(|ids| !ids.is_empty()),
            Some(settings),
            Some(tree).filter(|tree| !tree.is_empty()),
        )
        .await?;
    let mut text = format!(
        "Delegated chain {} ({}) of {} plan(s) from loop {parent_id}, now {}:\n",
        chain.chain.name,
        chain.chain.id,
        chain.entries.len(),
        wire(&chain.chain.state),
    );
    text.push_str(&tree_text(&chain));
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
        assert!(!settings.keep_order);
        let args: DelegateChain = serde_json::from_value(json!({
            "name": "Ship",
            "planIds": ["01a25266-9c46-7d8e-8b63-3a266532109f"],
            "keepOrder": true,
        }))
        .unwrap_or_else(|err| panic!("{err}"));
        assert!(chain_settings(&args).keep_order);
    }

    #[test]
    fn an_unstacked_chain_skips_on_failure_unless_told_to_stop() {
        let settings = |args: serde_json::Value| {
            let mut args = args;
            args["name"] = json!("Ship");
            args["planIds"] = json!(["01a25266-9c46-7d8e-8b63-3a266532109f"]);
            let args: DelegateChain =
                serde_json::from_value(args).unwrap_or_else(|err| panic!("{err}"));
            chain_settings(&args)
        };
        let unstacked = settings(json!({ "stack": false }));
        assert_eq!(unstacked.on_failure, OnFailure::Skip);
        assert!(!unstacked.on_failure_chosen);
        let stacked = settings(json!({ "stack": true }));
        assert_eq!(stacked.on_failure, OnFailure::Stop);
        let told = settings(json!({ "stack": false, "onFailure": "stop" }));
        assert_eq!(told.on_failure, OnFailure::Stop);
        assert!(told.on_failure_chosen);
    }

    #[test]
    fn a_chain_is_a_line_or_a_tree_never_both() {
        let (a, b, c) = (
            "01a25266-9c46-7d8e-8b63-3a266532109a",
            "01a25266-9c46-7d8e-8b63-3a266532109b",
            "01a25266-9c46-7d8e-8b63-3a266532109c",
        );
        let line: DelegateChain =
            serde_json::from_value(json!({ "name": "Ship", "planIds": [a, b] }))
                .unwrap_or_else(|err| panic!("{err}"));
        let (plan_ids, tree) = chain_plans(&line).unwrap_or_else(|err| panic!("{err:?}"));
        assert_eq!(plan_ids.len(), 2);
        assert!(tree.is_empty());

        let shaped: DelegateChain = serde_json::from_value(json!({
            "name": "Ship",
            "tree": [
                { "planId": a },
                { "planId": b, "parentPlanId": a },
                { "planId": c, "parentPlanId": " " },
            ],
        }))
        .unwrap_or_else(|err| panic!("{err}"));
        let (plan_ids, tree) = chain_plans(&shaped).unwrap_or_else(|err| panic!("{err:?}"));
        assert!(plan_ids.is_empty());
        let parents: Vec<Option<String>> = tree
            .iter()
            .map(|plan| plan.parent_plan_id.map(|id| id.to_string()))
            .collect();
        assert_eq!(parents, vec![None, Some(a.to_owned()), None]);

        let both: DelegateChain = serde_json::from_value(json!({
            "name": "Ship",
            "planIds": [a],
            "tree": [{ "planId": b }],
        }))
        .unwrap_or_else(|err| panic!("{err}"));
        assert!(chain_plans(&both).is_err());
        let neither: DelegateChain =
            serde_json::from_value(json!({ "name": "Ship" })).unwrap_or_else(|err| panic!("{err}"));
        assert!(chain_plans(&neither).is_err());
    }
}
