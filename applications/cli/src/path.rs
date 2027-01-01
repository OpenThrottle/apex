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
    /// Add directories to `extra_path`: they go first in the daemon's PATH, at once.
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
    println!("Applied now: agents in these folders show after the next look (Refresh in the app).");
    Ok(())
}

/// What `show`, `add` and `remove` print.
fn report(info: &PathInfo) -> String {
    let mut out = format!("PATH source: {}\n", info.source.as_str());
    if !matches!(
        info.source,
        ot_client::PathSource::LoginShell | ot_client::PathSource::System
    ) && let Some(lookup) = shell_lookup(info)
    {
        out.push_str(&lookup);
    }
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
    for dir in entries(info) {
        out.push_str(&format!("  {dir}\n"));
    }
    out
}

/// The folders of the daemon's PATH, which only Windows separates with `;`.
fn entries(info: &PathInfo) -> impl Iterator<Item = &str> {
    let separator = if info.source == ot_client::PathSource::System || cfg!(windows) {
        ';'
    } else {
        ':'
    };
    info.effective
        .split(separator)
        .filter(|dir| !dir.is_empty())
}

/// Why the login shell gave no PATH: which shell, how long, the error, and whether the daemon is
/// still asking. `None` when no shell was asked and nothing went wrong.
fn shell_lookup(info: &PathInfo) -> Option<String> {
    if info.shell.is_none() && info.shell_error.is_none() {
        return None;
    }
    let mut out = format!(
        "login shell: {}",
        info.shell.as_deref().unwrap_or("none found")
    );
    if let Some(ms) = info.shell_ms {
        out.push_str(&format!(" (asked for {})", seconds(ms)));
    }
    out.push('\n');
    if let Some(error) = &info.shell_error {
        out.push_str(&format!("shell error: {error}\n"));
    }
    if info.retry_pending {
        out.push_str(
            "still asking the shell in the background; its PATH is adopted when it answers\n",
        );
    }
    Some(out)
}

/// `ms` as seconds with one decimal: `4.1s`.
pub(crate) fn seconds(ms: u64) -> String {
    format!("{}.{}s", ms / 1000, ms % 1000 / 100)
}

#[cfg(test)]
mod tests {
    use ot_client::PathSource;

    use super::*;

    #[test]
    fn the_report_lists_the_source_extra_path_and_each_directory() {
        let info = PathInfo {
            effective: if cfg!(windows) {
                "/opt/x;/usr/bin".to_owned()
            } else {
                "/opt/x:/usr/bin".to_owned()
            },
            source: PathSource::LoginShell,
            extra_path_applied: true,
            extra_path: vec!["/opt/x".to_owned()],
            shell: Some("/bin/zsh".to_owned()),
            shell_ms: Some(812),
            ..PathInfo::default()
        };
        let text = report(&info);
        assert!(text.starts_with("PATH source: login_shell\n"), "{text}");
        assert!(
            !text.contains("login shell:"),
            "only a fallback explains itself: {text}"
        );
        assert!(text.contains("  /opt/x\n") && text.contains("  /usr/bin\n"));
        assert!(report(&PathInfo::default()).contains("extra_path (saved): none"));
    }

    #[test]
    fn a_fallback_names_the_shell_its_duration_and_error() {
        let info = PathInfo {
            effective: "/usr/bin".to_owned(),
            source: PathSource::Static,
            shell: Some("/bin/zsh".to_owned()),
            shell_ms: Some(10_004),
            shell_failure: Some(ot_client::ShellFailure::TimedOut),
            shell_error: Some("/bin/zsh did not answer within 10s".to_owned()),
            retry_pending: true,
            ..PathInfo::default()
        };
        let text = report(&info);
        assert!(
            text.contains("login shell: /bin/zsh (asked for 10.0s)\n"),
            "{text}"
        );
        assert!(
            text.contains("shell error: /bin/zsh did not answer within 10s\n"),
            "{text}"
        );
        assert!(
            text.contains("still asking the shell in the background"),
            "{text}"
        );
        assert_eq!(seconds(4_120), "4.1s");
    }
}
