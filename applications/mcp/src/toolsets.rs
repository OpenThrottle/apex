//! Optional toolsets: named groups of tools the launcher can turn on or off, as v1's
//! `OPENTHROTTLE_MCP_TOOLSETS` did (plan 01a28f12). The core tools (plans, tasks, plan output,
//! messages and runs, the work ledger, context, search, health and visuals) are always on. Every
//! optional set is on by default, so a client that starts `ot-mcp` with no `--toolsets` sees every
//! tool; otd narrows the runs it starts (`--toolsets none` for loop runs and delegated chats).
//! `automations`'s guardrails live in otd (an agent's automation stays disabled and pending until the
//! user approves it in the app), so hiding its tools protects nothing; it is a set for size.
//!
//! The sets and their grammar live in `ot-domain` ([`McpToolsets`]), which otd reads too, so a
//! list otd passes is always one this server accepts.

pub(crate) use ot_client::domain::{McpToolset as Toolset, McpToolsets as Toolsets};

/// The names `--toolsets` takes, for an error and the instructions.
pub(crate) fn known() -> String {
    ot_client::domain::known_mcp_toolsets()
}
