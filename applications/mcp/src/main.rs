//! ot-mcp: the MCP server over stdio, talking to otd through the client crate (ADR-03).
//!
//! It serves v1 `openthrottle-mcp`'s core-loop tools (plans, tasks, plan runs, work sessions, plan
//! output and messages, notes, search, chats, the work ledger) with the same names and argument shapes, so
//! the `ot-plans` and `ot-loop` skills keep working. Every tool is a thin wrapper over `otd`'s
//! JSON-RPC API: this binary never opens the database.

mod feed;
mod server;
mod state;
mod support;
mod tools;
mod toolsets;

use std::path::PathBuf;

use anyhow::Context;
use clap::Parser;
use rmcp::ServiceExt;

/// The OpenThrottle MCP server.
#[derive(Debug, Parser)]
#[command(name = "ot-mcp", version)]
struct Args {
    /// The daemon's Unix socket. Default: `~/.openthrottle/apex/otd.sock` (ADR-13), the socket
    /// `otd` listens on when it is started without `--socket`.
    #[arg(long, env = "OTD_SOCKET")]
    socket: Option<PathBuf>,
    /// Opt-in toolsets to turn on: a comma-separated list, or `all`. Known: `scheduling`.
    #[arg(long, env = "OPENTHROTTLE_MCP_TOOLSETS", default_value = "")]
    toolsets: toolsets::Toolsets,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    // stdout carries the protocol; every log line goes to stderr.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let socket = match args.socket {
        Some(socket) => socket,
        None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?)
            .join(".openthrottle/apex/otd.sock"),
    };
    let shared = state::Shared::new(socket);
    let running = server::Server::new(shared, args.toolsets)
        .serve(rmcp::transport::stdio())
        .await
        .context("starting the MCP server")?;
    running.waiting().await.context("serving MCP")?;
    Ok(())
}
