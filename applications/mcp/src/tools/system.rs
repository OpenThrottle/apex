//! health and auth_status.

use std::sync::Arc;

use ot_client::OtApiClient;
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolResult, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<NoArgs, _, _>(
            "health",
            "Health check: whether otd answers on its socket. No arguments.",
            health,
        ),
        tool::<NoArgs, _, _>(
            "auth_status",
            "Auth-status probe. apex is local-only and single-user (ADR-01): there is no token; \
             this reports whether the daemon socket is reachable, and which socket. No arguments.",
            auth_status,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

async fn health(shared: Arc<Shared>, _args: NoArgs) -> ToolResult {
    let socket = shared.socket().display().to_string();
    let reply = shared.client().await?.ping().await?;
    Ok(Outcome::new(
        format!("Server health:\n  api: ok ({reply})\n  socket: {socket}"),
        json!({ "serverHealth": { "api": "ok", "daemon": reply, "socket": socket } }),
    ))
}

async fn auth_status(shared: Arc<Shared>, _args: NoArgs) -> ToolResult {
    let socket = shared.socket().display().to_string();
    shared.client().await?.ping().await?;
    Ok(Outcome::new(
        format!("connected + authenticated: local daemon at {socket} (no token needed)"),
        json!({ "authenticated": true, "mode": "local", "server": socket }),
    ))
}
