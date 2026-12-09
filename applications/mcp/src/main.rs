//! ot-mcp: the MCP server over stdio (or, with `--http`, Streamable HTTP on loopback), talking to
//! otd through the client crate (ADR-03).
//!
//! It serves v1 `openthrottle-mcp`'s core-loop tools (plans, tasks, plan runs, work sessions, plan
//! output and messages, notes, search, chats, the work ledger) with the same names and argument shapes, so
//! the `ot-plans` and `ot-loop-apex` skills keep working. Every tool is a thin wrapper over `otd`'s
//! JSON-RPC API: this binary never opens the database.

mod browser;
mod feed;
mod http;
mod server;
mod state;
mod support;
mod tools;
mod toolsets;

use std::path::PathBuf;
use std::sync::Arc;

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
    /// The outside-agent client's token, which otd limits to that client's access tier. `ot mcp
    /// install` writes it into the agent's MCP config. Without one, ot-mcp has the whole agent
    /// surface, as installs from before tiers do.
    #[arg(long, env = ot_client::AGENT_TOKEN_ENV, hide_env_values = true)]
    token: Option<String>,
    /// Serve MCP over Streamable HTTP on this loopback address (e.g. `127.0.0.1:7422`) instead of
    /// stdio. Clients sign in through otd's OAuth server and present the token it issues; `--token`
    /// is not used.
    #[arg(long, env = "OT_MCP_HTTP")]
    http: Option<std::net::SocketAddr>,
    /// Serve only the browser tools (plan 01a25310), over stdio: how the `browser` MCP server runs
    /// for an agent. The browser is reached through `otd`'s socket; no OT tools are offered.
    #[arg(long)]
    browser: bool,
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
    if args.browser {
        let shared = state::Shared::new(socket, token_of(args.token));
        let running = server::BrowserServer::new(Arc::clone(&shared))
            .serve(rmcp::transport::stdio())
            .await
            .context("starting the browser MCP server")?;
        let ended = running.waiting().await.context("serving MCP");
        // The tabs this session opened go with it.
        shared.browser().shutdown().await;
        ended?;
        return Ok(());
    }
    if let Some(bind) = args.http {
        return http::serve(socket, args.toolsets, bind).await;
    }
    let token = token_of(args.token);
    let shared = state::Shared::new(socket, token);
    let running = server::Server::new(shared, args.toolsets)
        .serve(rmcp::transport::stdio())
        .await
        .context("starting the MCP server")?;
    running.waiting().await.context("serving MCP")?;
    Ok(())
}

/// A token that is not blank.
fn token_of(token: Option<String>) -> Option<String> {
    token.filter(|token| !token.trim().is_empty())
}
