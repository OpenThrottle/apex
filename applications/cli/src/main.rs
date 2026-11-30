//! `ot`: the command-line tool.
//!
//! Agent hooks are subcommands of this one binary (ADR-05), so no hook needs Node or a script.
//! `ot doctor` reports health (ADR-21), still a stub.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use ot_client::OtApiClient;
use ot_client::domain::RunId;
use serde_json::Value;

/// Set by the OT Loop on the agent process it runs: which run the hook belongs to.
const RUN_ID_ENV: &str = "OT_RUN_ID";
/// The daemon's socket; the same variable `otd` reads.
const SOCKET_ENV: &str = "OTD_SOCKET";
/// How long a hook may take to reach the daemon before it gives up.
const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Parser)]
#[command(name = "ot", version, about = "OpenThrottle command-line tool")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Handle an agent hook event, e.g. `ot hook pre-tool-use`. Reads the hook payload on stdin.
    Hook {
        /// The hook event name, as the agent's hook config passes it.
        event: String,
    },
    /// Report daemon health, schema version, model cache, paired devices and log location.
    Doctor,
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Hook { event } => hook(&event),
        Command::Doctor => {
            doctor();
            Ok(())
        }
    }
}

/// Report the event to `otd` (`run.hookEvent`) when the agent runs inside an OT Loop run, which
/// sets [`RUN_ID_ENV`]; outside one, do nothing. Always allows the event: a hook that cannot reach
/// the daemon says so on stderr and exits 0, so it never blocks the agent.
///
/// A hook prints nothing on stdout; agents treat stdout as feedback.
fn hook(event: &str) -> anyhow::Result<()> {
    // Drain the payload first so the agent never blocks on a full pipe.
    let mut payload = Vec::new();
    std::io::stdin().read_to_end(&mut payload)?;
    let Some(run_id) = std::env::var(RUN_ID_ENV)
        .ok()
        .filter(|id| !id.trim().is_empty())
    else {
        return Ok(());
    };
    if let Err(err) = report_hook(event, &run_id, &payload) {
        eprintln!("ot hook {event}: not reported to otd: {err:#}");
    }
    Ok(())
}

fn report_hook(event: &str, run_id: &str, payload: &[u8]) -> anyhow::Result<()> {
    let run_id: RunId = run_id
        .trim()
        .parse()
        .with_context(|| format!("{RUN_ID_ENV} is not a run id"))?;
    let socket = match std::env::var_os(SOCKET_ENV) {
        Some(socket) => PathBuf::from(socket),
        None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?)
            .join(".openthrottle/apex/otd.sock"),
    };
    let payload = if payload.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        Some(
            serde_json::from_slice::<Value>(payload)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(payload).into_owned())),
        )
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(HOOK_TIMEOUT, async {
            let client = ot_client::connect_unix(&socket).await?;
            client
                .run_hook_event(run_id, event.to_owned(), payload)
                .await?;
            anyhow::Ok(())
        })
        .await
        .context("timed out")?
    })
}

fn doctor() {
    println!("ot doctor (stub)");
    println!("  daemon:        not implemented");
    println!("  schema:        not implemented");
    println!("  model cache:   ~/.openthrottle/models (not checked yet)");
    println!("  paired devices: not implemented");
    println!("  logs:          ~/.openthrottle/apex/logs/");
}
