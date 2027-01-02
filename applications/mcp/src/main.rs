//! ot-mcp: the MCP server over stdio (or, with `--http`, Streamable HTTP on loopback), talking to
//! otd through the client crate (ADR-03).
//!
//! It serves v1 `openthrottle-mcp`'s core-loop tools (plans, tasks, plan runs, work sessions, plan
//! output and messages, notes, search, chats, the work ledger) with the same names and argument shapes, so
//! the `ot-plans` and `ot-loop-apex` skills keep working. Every tool is a thin wrapper over `otd`'s
//! JSON-RPC API: this binary never opens the database.

mod browser;
mod devices;
mod feed;
mod http;
mod render;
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
#[command(name = "ot-mcp", version = ot_client::version::version_str())]
struct Args {
    /// The daemon's Unix socket. Default: `~/.openthrottle/apex/otd.sock` (ADR-13), the socket
    /// `otd` listens on when it is started without `--socket`.
    #[arg(long, env = "OTD_SOCKET")]
    socket: Option<PathBuf>,
    /// Toolsets to turn on or off: a comma-separated list of names or `all`, `-name` to turn one
    /// off, or `none` (the core only). Known: `issues`, `projects`, `chats`, `delegation`,
    /// `automations`, `notes`, `terminals`, `activity`, `pullrequests`, `themes`; every one is on by
    /// default.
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
    /// With `--browser`: this is a run held to a site list of its own (plan 01a2631d), named by
    /// the grant `otd` put in `OT_BROWSER_GRANT`. Without a live one every call is refused.
    #[arg(long, requires = "browser")]
    run_grant: bool,
    /// Serve only the device tools (plan 01a2a1bd), over stdio: how the `devices` MCP server runs for
    /// an agent. `otd` drives the devices, for the turn whose grant is in `OT_DEVICES_GRANT`.
    #[arg(long, conflicts_with_all = ["browser", "http"])]
    devices: bool,
    /// Internal: be `check_visual`'s renderer (macOS). Reads a render job on stdin and writes the
    /// snapshots on stdout; `ot-mcp` starts itself this way, since AppKit needs the main thread.
    #[arg(long, hide = true, conflicts_with_all = ["browser", "devices", "http"])]
    render_visual: bool,
    /// Internal: render the visual HTML on stdin as the chat shows it (light) and write the PNG
    /// on stdout; the loop uses it to give an agent a picture of a design (macOS).
    #[arg(long, hide = true, conflicts_with_all = ["browser", "devices", "http", "render_visual"])]
    render_html: bool,
}

fn main() -> anyhow::Result<()> {
    ot_client::version::stamp(option_env!("OT_VERSION"), option_env!("OT_TRACK"));
    let args = Args::parse();
    if args.render_visual {
        #[cfg(target_os = "macos")]
        return render::webkit::main();
        #[cfg(not(target_os = "macos"))]
        anyhow::bail!("the render check has no renderer on this platform");
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?;
    if args.render_html {
        return runtime.block_on(tools::render_html_to_stdout());
    }
    runtime.block_on(serve(args))
}

async fn serve(args: Args) -> anyhow::Result<()> {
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
        None => ot_platform::home_dir()
            .with_context(|| format!("{} is not set", ot_platform::HOME_VAR))?
            .join(".openthrottle/apex/otd.sock"),
    };
    if args.browser {
        let shared = state::Shared::new(socket, token_of(args.token));
        // A run's grant holds the server to the run's sites; a thread's only names the chat its
        // tabs are reported under (plan 01a27bad). Either way the tabs are reported under it.
        let grant = std::env::var(ot_client::BROWSER_GRANT_ENV)
            .ok()
            .filter(|grant| !grant.trim().is_empty());
        let run = args.run_grant;
        if let Some(grant) = &grant {
            shared.browser().report_as(grant.clone());
        }
        if run {
            shared.browser().hold_to_grant(grant.unwrap_or_default());
            let watched = Arc::clone(&shared);
            tokio::spawn(async move { watched.browser().watch_grant(&watched).await });
        }
        let running = server::ToolServer::browser(Arc::clone(&shared))
            .serve(rmcp::transport::stdio())
            .await
            .context("starting the browser MCP server")?;
        let ended = tokio::select! {
            ended = running.waiting() => ended.map(drop).context("serving MCP"),
            // A run that is stopped must not leave its tabs behind.
            signal = stop_signal(), if run => signal.context("waiting for a signal"),
        };
        // The tabs this session opened go with it.
        shared.browser().shutdown().await;
        ended?;
        return Ok(());
    }
    if args.devices {
        let shared = state::Shared::new(socket, token_of(args.token));
        let running = server::ToolServer::devices(shared)
            .serve(rmcp::transport::stdio())
            .await
            .context("starting the devices MCP server")?;
        running.waiting().await.context("serving MCP")?;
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

/// Returns when this process is asked to stop.
async fn stop_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            _ = terminate.recv() => Ok(()),
            interrupted = tokio::signal::ctrl_c() => interrupted,
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}

/// A token that is not blank.
fn token_of(token: Option<String>) -> Option<String> {
    token.filter(|token| !token.trim().is_empty())
}
