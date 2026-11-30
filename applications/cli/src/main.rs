//! `ot`: the command-line tool.
//!
//! Agent hooks are subcommands of this one binary (ADR-05), so no hook needs Node or a script.
//! `ot doctor` reports health (ADR-21). Both are stubs until their plan tasks land.

use std::io::Read;

use clap::{Parser, Subcommand};
// Placeholder edge until `ot` talks to the daemon.
use ot_client as _;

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

/// Stub: drain the payload so the agent never blocks on a full pipe, then allow the event.
///
/// A hook prints nothing on success; agents treat stdout as feedback.
fn hook(event: &str) -> anyhow::Result<()> {
    let mut payload = Vec::new();
    std::io::stdin().read_to_end(&mut payload)?;
    let _ = event;
    Ok(())
}

fn doctor() {
    println!("ot doctor (stub)");
    println!("  daemon:        not implemented");
    println!("  schema:        not implemented");
    println!("  model cache:   ~/.openthrottle/models (not checked yet)");
    println!("  paired devices: not implemented");
    println!("  logs:          ~/.openthrottle/apex/logs/");
}
