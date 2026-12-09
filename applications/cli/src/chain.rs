//! `ot chain` (OT plan 01a25910): read a chain as a tree and change its shape from a shell.
//!
//! Thin clients over `chain.list`, `chain.get`, `chain.add`, `chain.addUnder`, `chain.setParent`,
//! `chain.reorderChildren` and `chain.remove`. A chain is named by its id or its exact name; a
//! parent by a plan id, or `main` for the plans that start from the default branch.

use std::fmt::Write as _;

use anyhow::{Context, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{ChainId, PlanId};
use ot_client::{ChainDetail, Client, OtApiClient};

use crate::daemon::{Where, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List the chains, oldest first: id, state, plan count and name.
    List(ListArgs),
    /// Print a chain as a tree: each plan indented beneath the plan it stacks on, with its state.
    Show(ShowArgs),
    /// Add plans to a chain. With `--under`, each is stacked on that plan (or starts from
    /// `main`) after its existing children; without it, they continue the chain as a line.
    Add(AddArgs),
    /// Re-parent a queued plan: stack it on another plan of the chain, or on `main`. The plans
    /// stacked on it come with it.
    Move(MoveArgs),
    /// Put the queued plans stacked on one parent in a new order; name each of them once.
    Reorder(ReorderArgs),
    /// Take a queued plan out of a chain; the plans stacked on it move up to its parent.
    Remove(RemoveArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// The chains as a JSON array.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ShowArgs {
    #[command(flatten)]
    at: Where,
    /// The chain's id or exact name.
    chain: String,
    /// The chain as one JSON object; each entry's `parentPlanId` gives the tree.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct AddArgs {
    #[command(flatten)]
    at: Where,
    /// The chain's id or exact name.
    chain: String,
    /// The plans to add, in order.
    #[arg(required = true)]
    plans: Vec<String>,
    /// The plan to stack them on, or `main`.
    #[arg(long, value_name = "PLAN|main")]
    under: Option<String>,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct MoveArgs {
    #[command(flatten)]
    at: Where,
    /// The chain's id or exact name.
    chain: String,
    /// The queued plan to move.
    plan: String,
    /// Its new parent: a plan of the chain, or `main`.
    #[arg(long, value_name = "PLAN|main")]
    under: String,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ReorderArgs {
    #[command(flatten)]
    at: Where,
    /// The chain's id or exact name.
    chain: String,
    /// The parent whose queued children to reorder: a plan of the chain, or `main`.
    #[arg(long, value_name = "PLAN|main")]
    under: String,
    /// Every queued plan stacked on that parent, in the new order.
    #[arg(required = true)]
    plans: Vec<String>,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct RemoveArgs {
    #[command(flatten)]
    at: Where,
    /// The chain's id or exact name.
    chain: String,
    /// The queued plan to take out.
    plan: String,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::List(args) => list(&args).await,
            Action::Show(args) => show(&args).await,
            Action::Add(args) => add(&args).await,
            Action::Move(args) => move_plan(&args).await,
            Action::Reorder(args) => reorder(&args).await,
            Action::Remove(args) => remove(&args).await,
        }
    })
}

/// A plan id from the command line.
fn plan_id(text: &str) -> anyhow::Result<PlanId> {
    text.trim()
        .parse()
        .with_context(|| format!("{text:?} is not a plan id"))
}

/// A parent from `--under`: `main` is none, anything else a plan id.
fn parent(text: &str) -> anyhow::Result<Option<PlanId>> {
    if text.trim().eq_ignore_ascii_case("main") {
        Ok(None)
    } else {
        plan_id(text).map(Some)
    }
}

fn plan_ids(texts: &[String]) -> anyhow::Result<Vec<PlanId>> {
    texts.iter().map(|text| plan_id(text)).collect()
}

/// The chain named by its id, else by its exact name (the oldest of that name).
async fn resolve(client: &Client, chain: &str) -> anyhow::Result<ChainId> {
    if let Ok(id) = chain.trim().parse::<ChainId>() {
        return Ok(id);
    }
    client
        .chain_list()
        .await?
        .into_iter()
        .find(|detail| detail.chain.name == chain.trim())
        .map(|detail| detail.chain.id)
        .with_context(|| format!("no chain has the id or name {chain:?}"))
}

/// A serialized enum's wire name.
fn wire<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The chain as text: a heading, then one line per plan, indented two spaces per level beneath
/// `main`, and each delegated plan beneath its delegator, marked so.
fn tree_text(chain: &ChainDetail) -> String {
    let mut text = format!(
        "{}  {}  {}\n",
        chain.chain.id,
        wire(&chain.chain.state),
        chain.chain.name
    );
    if chain.entries.is_empty() {
        text.push_str("  (no plans)\n");
    }
    for row in chain.tree() {
        let item = row.item;
        let indent = "  ".repeat(row.depth + 1);
        let _ = writeln!(
            text,
            "{indent}{}  {}  {}  {}/{} tasks",
            item.entry.plan_id,
            wire(&item.entry.state),
            item.title,
            item.tasks_done,
            item.tasks_total,
        );
        for delegated in chain
            .delegated
            .iter()
            .filter(|delegated| delegated.delegated_by == item.entry.plan_id)
        {
            let _ = writeln!(
                text,
                "{indent}  ┆ {}  {}  (delegated by {})",
                wire(&delegated.progress),
                delegated.title,
                item.title,
            );
        }
    }
    text
}

async fn list(args: &ListArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let chains = client.chain_list().await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&chains)?);
    } else if chains.is_empty() {
        println!("No chains.");
    } else {
        for chain in &chains {
            println!(
                "{}  {}  {} plan(s)  {}",
                chain.chain.id,
                wire(&chain.chain.state),
                chain.entries.len(),
                chain.chain.name
            );
        }
    }
    Ok(())
}

async fn show(args: &ShowArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let id = resolve(&client, &args.chain).await?;
    let chain = client.chain_get(id).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&chain)?);
    } else {
        print!("{}", tree_text(&chain));
    }
    Ok(())
}

async fn add(args: &AddArgs) -> anyhow::Result<()> {
    let plans = plan_ids(&args.plans)?;
    let under = args.under.as_deref().map(parent).transpose()?;
    let client = connect(&args.at.socket()?).await?;
    let id = resolve(&client, &args.chain).await?;
    let chain = match under {
        Some(under) => client.chain_add_under(id, plans, under).await?,
        None => client.chain_add(id, plans).await?,
    };
    print!("{}", tree_text(&chain));
    Ok(())
}

async fn move_plan(args: &MoveArgs) -> anyhow::Result<()> {
    let (plan, under) = (plan_id(&args.plan)?, parent(&args.under)?);
    let client = connect(&args.at.socket()?).await?;
    let id = resolve(&client, &args.chain).await?;
    print!(
        "{}",
        tree_text(&client.chain_set_parent(id, plan, under).await?)
    );
    Ok(())
}

async fn reorder(args: &ReorderArgs) -> anyhow::Result<()> {
    let (under, plans) = (parent(&args.under)?, plan_ids(&args.plans)?);
    if plans.is_empty() {
        bail!("name the plans in their new order");
    }
    let client = connect(&args.at.socket()?).await?;
    let id = resolve(&client, &args.chain).await?;
    print!(
        "{}",
        tree_text(&client.chain_reorder_children(id, under, plans).await?)
    );
    Ok(())
}

async fn remove(args: &RemoveArgs) -> anyhow::Result<()> {
    let plan = plan_id(&args.plan)?;
    let client = connect(&args.at.socket()?).await?;
    let id = resolve(&client, &args.chain).await?;
    print!("{}", tree_text(&client.chain_remove(id, plan).await?));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(subcommand)]
        action: Action,
    }

    fn parse(args: &[&str]) -> Result<Action, clap::Error> {
        let mut argv = vec!["chain"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).map(|cli| cli.action)
    }

    const A: &str = "01a25910-0000-7000-8000-00000000000a";
    const B: &str = "01a25910-0000-7000-8000-00000000000b";
    const C: &str = "01a25910-0000-7000-8000-00000000000c";

    #[test]
    fn the_subcommands_parse() -> anyhow::Result<()> {
        assert!(matches!(
            parse(&["add", "Ship", A, B])?,
            Action::Add(args) if args.plans.len() == 2 && args.under.is_none()
        ));
        assert!(matches!(
            parse(&["add", "Ship", A, "--under", "main"])?,
            Action::Add(args) if args.under.as_deref() == Some("main")
        ));
        assert!(parse(&["add", "Ship"]).is_err());
        assert!(matches!(
            parse(&["move", "Ship", A, "--under", B])?,
            Action::Move(args) if args.plan == A && args.under == B
        ));
        assert!(parse(&["move", "Ship", A]).is_err());
        assert!(matches!(
            parse(&["reorder", "Ship", "--under", "main", B, A])?,
            Action::Reorder(args) if args.plans == [B, A]
        ));
        assert!(matches!(parse(&["remove", "Ship", A])?, Action::Remove(_)));
        assert!(matches!(parse(&["show", "Ship", "--json"])?, Action::Show(args) if args.json));
        Ok(())
    }

    #[test]
    fn main_is_no_parent() -> anyhow::Result<()> {
        assert_eq!(parent("main")?, None);
        assert_eq!(parent(" Main ")?, None);
        assert_eq!(parent(A)?, Some(plan_id(A)?));
        assert!(parent("nope").is_err());
        Ok(())
    }

    fn item(plan: &str, parent: Option<&str>, position: i64, state: &str) -> serde_json::Value {
        json!({
            "chainId": C,
            "planId": plan,
            "parentPlanId": parent,
            "position": position,
            "state": state,
            "loopId": null,
            "runId": null,
            "branch": null,
            "baseBranch": null,
            "basePlanId": null,
            "prNumber": null,
            "prUrl": null,
            "failureReason": null,
            "interruptedAt": null,
            "createdAt": 1,
            "updatedAt": 1,
            "startedAt": null,
            "finishedAt": null,
            "title": format!("Plan {}", &plan[plan.len() - 1..]),
            "category": "FEATURE",
            "planStatus": "PENDING",
            "tasksDone": 0,
            "tasksTotal": 2,
            "repositoryId": null,
            "runStatus": null,
            "stacksOn": parent,
        })
    }

    #[test]
    fn a_chain_prints_as_a_tree() -> anyhow::Result<()> {
        let chain: ChainDetail = serde_json::from_value(json!({
            "id": C,
            "name": "Ship",
            "state": "IDLE",
            "settings": {
                "stack": true,
                "onFailure": "STOP",
                "driver": null,
                "model": null,
                "effort": null,
            },
            "origin": "USER",
            "parentLoopId": null,
            "stopRequestedAt": null,
            "accessCap": null,
            "createdAt": 1,
            "updatedAt": 1,
            "entries": [
                item(B, Some(A), 2, "QUEUED"),
                item(A, None, 1, "DONE"),
                item(C, None, 3, "QUEUED"),
            ],
        }))?;
        let text = tree_text(&chain);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(
            lines[1].starts_with(&format!("  {A}  DONE  Plan a")),
            "{text}"
        );
        assert!(
            lines[2].starts_with(&format!("    {B}  QUEUED  Plan b")),
            "{text}"
        );
        assert!(lines[3].starts_with(&format!("  {C}  QUEUED")), "{text}");
        Ok(())
    }
}
