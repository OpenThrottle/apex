//! `ot worktree-settings`: the effective worktree settings for a folder (OT plan 4ae66d2c).
//!
//! The `ot-worktree` skill's scripts call it, so worktrees they create land where the daemon's
//! would and take the same branch prefix. The folder resolves to its registered checkout's
//! repository; a folder no checkout contains gets the settings for all repositories. `--project` asks
//! for a project's settings instead.

use std::path::PathBuf;

use anyhow::Context;
use clap::{Args as ClapArgs, ValueEnum};
use ot_client::OtApiClient;
use ot_client::domain::SettingsScope;

use crate::daemon::{Where, call_timeout, connect};

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The folder to resolve. Default: the current directory.
    #[arg(long, value_name = "DIR")]
    path: Option<PathBuf>,
    /// A project (its id or name) instead of a folder.
    #[arg(long, value_name = "NAME|ID", conflicts_with = "path")]
    project: Option<String>,
    /// Print one value alone, for scripts.
    #[arg(long, value_enum, conflicts_with = "json")]
    field: Option<Field>,
    /// The whole state (scope, stored, effective, sources, defaults) as one JSON object.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Field {
    /// The root worktrees go under, before `<org>/<repo>`, with `~` unexpanded.
    Location,
    /// The branch prefix: empty for none, otherwise ending in `/`.
    Prefix,
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let path = match &args.path {
        Some(path) => path.clone(),
        None => std::env::current_dir().context("reading the current directory")?,
    };
    let path = std::path::absolute(&path).unwrap_or(path);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let state = runtime.block_on(async {
        tokio::time::timeout(call_timeout(), async {
            let client = connect(&socket).await?;
            let scope = if let Some(project) = &args.project {
                SettingsScope::Project(crate::project::resolve(&client, project).await?)
            } else {
                match client
                    .checkout_resolve(path.to_string_lossy().into_owned())
                    .await?
                {
                    Some(resolved) => SettingsScope::Repository(resolved.repository.id),
                    None => SettingsScope::Global,
                }
            };
            anyhow::Ok(client.settings_worktrees_get(scope).await?)
        })
        .await
        .context("timed out asking the daemon")?
    })?;

    let effective = &state.effective;
    let location = effective
        .location
        .clone()
        .or_else(|| state.defaults.location.clone())
        .unwrap_or_default();
    match args.field {
        Some(Field::Location) => println!("{location}"),
        Some(Field::Prefix) => println!("{}", effective.branch_prefix),
        None if args.json => println!("{}", serde_json::to_string_pretty(&state)?),
        None => {
            let scope = match state.scope {
                SettingsScope::Global => "all repositories".to_owned(),
                SettingsScope::Project(id) => format!("project {id}"),
                SettingsScope::Repository(id) => format!("repository {id}"),
            };
            println!("Scope:          {scope}");
            println!("Location:       {location}");
            println!("Branch prefix:  {:?}", effective.branch_prefix);
        }
    }
    Ok(())
}
