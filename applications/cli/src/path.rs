//! `ot path show|add|remove`: the PATH the daemon runs with, and `extra_path`, the directories
//! you add to it (plan 9120e913).
//!
//! The bundled daemon asks your login shell for its PATH when it starts. `extra_path` is the
//! escape hatch for what that misses. It is saved in the data folder through the daemon and
//! applies the next time the daemon starts.

use anyhow::Context;
use clap::Subcommand;
use ot_client::{OtApiClient, PathInfo, PathUpdate};

use crate::daemon::{Where, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Show the daemon's PATH, where it came from, and `extra_path`.
    Show {
        #[command(flatten)]
        at: Where,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Add directories to `extra_path`: they go first in the daemon's PATH at its next start.
    Add {
        /// Absolute directories, e.g. `~/.local/bin` (your shell expands the `~`).
        #[arg(required = true, value_name = "DIR")]
        dirs: Vec<String>,
        #[command(flatten)]
        at: Where,
    },
    /// Remove directories from `extra_path`.
    Remove {
        #[arg(required = true, value_name = "DIR")]
        dirs: Vec<String>,
        #[command(flatten)]
        at: Where,
    },
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match action {
        Action::Show { at, json } => {
            let socket = at.socket()?;
            let info = runtime.block_on(async {
                connect(&socket)
                    .await?
                    .path_get()
                    .await
                    .context("reading the PATH")
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                print!("{}", report(&info));
            }
            Ok(())
        }
        Action::Add { dirs, at } => change(&runtime, &at, dirs, Vec::new()),
        Action::Remove { dirs, at } => change(&runtime, &at, Vec::new(), dirs),
    }
}

fn change(
    runtime: &tokio::runtime::Runtime,
    at: &Where,
    add: Vec<String>,
    remove: Vec<String>,
) -> anyhow::Result<()> {
    let socket = at.socket()?;
    let info = runtime.block_on(async {
        connect(&socket)
            .await?
            .path_set(PathUpdate { add, remove })
            .await
            .context("changing extra_path")
    })?;
    print!("{}", report(&info));
    println!("Takes effect when the daemon restarts (`ot daemon stop`, then start it again).");
    Ok(())
}

/// What `show`, `add` and `remove` print.
fn report(info: &PathInfo) -> String {
    let mut out = format!("PATH source: {}\n", info.source.as_str());
    out.push_str("extra_path (saved):");
    if info.extra_path.is_empty() {
        out.push_str(" none\n");
    } else {
        out.push('\n');
        for dir in &info.extra_path {
            out.push_str(&format!("  {dir}\n"));
        }
    }
    out.push_str("daemon PATH:\n");
    for dir in info.effective.split(':').filter(|dir| !dir.is_empty()) {
        out.push_str(&format!("  {dir}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use ot_client::PathSource;

    use super::*;

    #[test]
    fn the_report_lists_the_source_extra_path_and_each_directory() {
        let info = PathInfo {
            effective: "/opt/x:/usr/bin".to_owned(),
            source: PathSource::LoginShell,
            extra_path_applied: true,
            extra_path: vec!["/opt/x".to_owned()],
        };
        let text = report(&info);
        assert!(text.starts_with("PATH source: login_shell\n"), "{text}");
        assert!(text.contains("  /opt/x\n") && text.contains("  /usr/bin\n"));
        assert!(report(&PathInfo::default()).contains("extra_path (saved): none"));
    }
}
