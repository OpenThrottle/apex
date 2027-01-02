//! `ot storage usage|reclaim` (OT plan 01a2a1c2): what the data takes on disk, and Reclaim.

use std::time::Duration;

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::OtApiClient;

use crate::daemon::{Where, connect};
use crate::doctor::bytes;
use crate::repo::rpc_error;

/// `VACUUM` rewrites the whole file: give it time.
const RECLAIM_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// The database, its WAL, the turn snapshots, the attachments, the logs, the Browser pane's
    /// recordings, the automation worktrees and the fast worktree clone cache. How long logs and
    /// recordings are kept is `ot settings set logs.retentionDays` and `captures.retentionDays`.
    Usage(Args),
    /// Prune old events and unsent attachments, then checkpoint the WAL and VACUUM the database
    /// so the file shrinks. Refused while a chat turn or plan run is active.
    Reclaim(Args),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(RECLAIM_TIMEOUT, dispatch(action))
            .await
            .context("timed out asking the daemon")?
    })
}

/// A size, as a lower bound when the daemon stopped counting early.
fn size(counted: u64, capped: bool) -> String {
    if capped {
        format!("at least {}", bytes(counted))
    } else {
        bytes(counted)
    }
}

async fn dispatch(action: Action) -> anyhow::Result<()> {
    match action {
        Action::Usage(args) => {
            let client = connect(&args.at.socket()?).await?;
            let usage = client.storage_usage().await.map_err(rpc_error)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&usage)?);
            } else {
                println!("database:     {}", bytes(usage.database_bytes));
                println!("  free pages: {}", bytes(usage.free_bytes));
                println!("WAL:          {}", bytes(usage.wal_bytes));
                println!(
                    "snapshots:    {} rows, {}",
                    usage.snapshot_count,
                    bytes(usage.snapshot_bytes)
                );
                println!("attachments:  {}", bytes(usage.attachment_bytes));
                let kept = usage.retention;
                println!(
                    "logs:         {}{}",
                    bytes(usage.log_bytes),
                    kept.map_or_else(String::new, |kept| match kept.log_files {
                        Some(files) => format!(", newest {files} files kept"),
                        None => format!(", kept {} days", kept.log_days),
                    })
                );
                println!(
                    "recordings:   {}{}",
                    size(usage.capture_bytes, usage.captures_capped),
                    kept.map_or_else(String::new, |kept| match kept.capture_days {
                        Some(days) => format!(", kept {days} days"),
                        None => ", kept forever".to_owned(),
                    })
                );
                println!(
                    "worktrees:    {}",
                    size(usage.worktree_bytes, usage.worktrees_capped)
                );
                println!(
                    "clone cache:  {}",
                    size(usage.worktree_cache_bytes, usage.worktree_cache_capped)
                );
            }
        }
        Action::Reclaim(args) => {
            let client = connect(&args.at.socket()?).await?;
            let done = client.storage_reclaim().await.map_err(rpc_error)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&done)?);
            } else {
                println!(
                    "reclaimed {}: {} before, {} after ({} events pruned, {} attachments deleted)",
                    bytes(done.freed()),
                    bytes(done.bytes_before),
                    bytes(done.bytes_after),
                    done.events_pruned,
                    done.attachments_deleted
                );
            }
        }
    }
    Ok(())
}
