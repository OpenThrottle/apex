//! `ot agents list|update` (OT plan 01a2a1c2): each agent CLI's version and how it was installed,
//! and updating one with the command the daemon reports for it.

use std::time::Duration;

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::OtApiClient;

use crate::daemon::{Where, connect};
use crate::repo::rpc_error;

/// An update may download a whole CLI.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(11 * 60);

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Every agent CLI: version, newest version, install method and update command.
    List(Args),
    /// Update one agent CLI (`ot agents update claude`). Refused while it has a turn or run.
    Update(UpdateArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct UpdateArgs {
    /// The agent's id, as `ot agents list` shows it.
    driver: String,
    #[command(flatten)]
    at: Where,
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(UPDATE_TIMEOUT, dispatch(action))
            .await
            .context("timed out asking the daemon")?
    })
}

async fn dispatch(action: Action) -> anyhow::Result<()> {
    match action {
        Action::List(args) => {
            let client = connect(&args.at.socket()?).await?;
            let agents = client.agents_list().await.map_err(rpc_error)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&agents)?);
                return Ok(());
            }
            for agent in agents {
                if !agent.installed {
                    println!("{:<12} not installed", agent.id);
                    continue;
                }
                let method = agent
                    .install_method
                    .as_ref()
                    .map_or("-", |method| method.label());
                println!(
                    "{:<12} {:<28} latest {:<10} via {:<18} {}",
                    agent.id,
                    agent.version.as_deref().unwrap_or("unknown"),
                    agent.latest_version.as_deref().unwrap_or("unknown"),
                    method,
                    agent
                        .update_command
                        .as_deref()
                        .unwrap_or("update it the way you installed it"),
                );
            }
        }
        Action::Update(args) => {
            let client = connect(&args.at.socket()?).await?;
            let done = client.agents_update(args.driver).await.map_err(rpc_error)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&done)?);
            } else {
                println!("$ {}", done.command);
                if !done.output.is_empty() {
                    println!("{}", done.output);
                }
                println!(
                    "{}: {} -> {}",
                    if done.ok { "updated" } else { "failed" },
                    done.version_before.as_deref().unwrap_or("unknown"),
                    done.version_after.as_deref().unwrap_or("unknown"),
                );
            }
            if !done.ok {
                anyhow::bail!("the update command failed");
            }
        }
    }
    Ok(())
}
