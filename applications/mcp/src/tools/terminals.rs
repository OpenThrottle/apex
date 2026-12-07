//! list_terminals and read_terminal (plan 01a2445b): what a terminal shows, as plain text. Read
//! only: an agent finds a terminal and reads it, and never types into one.

use std::sync::Arc;

use ot_client::{OtApiClient, TerminalId, TerminalStatus, TerminalSummary};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, to_json, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<NoArgs, _, _>(
            "list_terminals",
            "List the user's terminals (shells and project actions), running and finished, in \
             start order. Each has id, kind, title, program (what runs in the foreground), cwd and \
             status. Read one with read_terminal.",
            list_terminals,
        ),
        tool::<Read, _, _>(
            "read_terminal",
            "Read what a terminal shows, as plain text (no escape codes, trailing blanks \
             trimmed): the visible rows, plus the last `scrollbackLines` lines above them if asked \
             (default 0). Rows stay rows: `wrapped[i]` says line i continues on line i+1. \
             `altScreen` means a full-screen program (vim, htop) is up: only its screen exists. \
             The cursor is `cursorRow`/`cursorCol` on the screen. Read-only.",
            read_terminal,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Read {
    /// The terminal's id, from list_terminals.
    terminal_id: String,
    /// How many lines of history to include above the screen (default 0; capped at what is kept).
    #[serde(default)]
    scrollback_lines: Option<u32>,
}

async fn list_terminals(shared: Arc<Shared>, _args: NoArgs) -> ToolResult {
    let terminals = shared.client().await?.terminals_list().await?;
    let text = if terminals.is_empty() {
        "No terminals.".to_owned()
    } else {
        terminals.iter().map(line).collect::<Vec<_>>().join("\n")
    };
    Ok(Outcome::new(
        text,
        json!({ "terminals": to_json(&terminals)? }),
    ))
}

/// One terminal as a line of the text summary.
fn line(terminal: &TerminalSummary) -> String {
    let status = match &terminal.status {
        TerminalStatus::Running => "running",
        TerminalStatus::Exited { .. } => "exited",
    };
    let program = terminal
        .program
        .as_deref()
        .map(|program| format!(" [{program}]"))
        .unwrap_or_default();
    format!(
        "- {} {status}: {}{program} in {}",
        terminal.id, terminal.title, terminal.cwd
    )
}

async fn read_terminal(shared: Arc<Shared>, args: Read) -> ToolResult {
    let id = args.terminal_id.trim();
    if id.is_empty() {
        return Err(ToolError::new(
            "Invalid arguments: terminalId must not be empty",
        ));
    }
    let screen = shared
        .client()
        .await?
        .terminals_read_screen(TerminalId(id.to_owned()), args.scrollback_lines)
        .await?;
    Ok(Outcome::new(screen.text(), to_json(&screen)?))
}
