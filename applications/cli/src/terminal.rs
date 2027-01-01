//! `ot terminal list|read` (OT plan 01a2445b): read what a terminal shows from a shell or script; and the
//! hidden `ot terminal open-url`, which otd's page launcher runs ([`crate::terminal_pages`]).
//!
//! Thin clients over `terminals.list` and `terminals.readScreen`. Read-only: `ot` never types into
//! a terminal.

use clap::{Args as ClapArgs, Subcommand};
use ot_client::{OtApiClient, TerminalId, TerminalStatus, TerminalSummary};

use crate::daemon::{Where, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List the terminals the daemon holds, running and finished, in start order.
    List(ListArgs),
    /// Print a terminal's visible text as plain characters: no escape codes, trailing blanks
    /// trimmed. Rows stay rows (a wrapped line is not rejoined; `--json` marks it). While a
    /// full-screen program (vim, htop) runs, only its screen exists and there is no scrollback.
    Read(ReadArgs),
    /// Open pages for a command in an OpenThrottle terminal: what that terminal's `BROWSER` runs.
    #[command(name = "open-url", hide = true)]
    OpenUrl(crate::terminal_pages::Args),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// The terminals as a JSON array.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ReadArgs {
    #[command(flatten)]
    at: Where,
    /// The terminal's id, as `ot terminal list` shows it.
    id: String,
    /// Also print the last N lines of scrollback above the screen (capped at what is kept).
    #[arg(long, value_name = "N")]
    scrollback: Option<u32>,
    /// The result as one JSON object: `lines`, `wrapped`, the size, the cursor, `scrollbackLines`
    /// and `altScreen`.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::List(args) => list(&args).await,
            Action::Read(args) => read(&args).await,
            Action::OpenUrl(args) => crate::terminal_pages::open(&args).await,
        }
    })
}

/// One terminal as a line: `id  status  kind  title  (program)`.
fn summary_line(terminal: &TerminalSummary) -> String {
    let status = match &terminal.status {
        TerminalStatus::Running => "running".to_owned(),
        TerminalStatus::Exited { exit } => format!("exited ({})", exit_text(exit)),
    };
    let kind = serde_json::to_value(terminal.kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let program = terminal
        .program
        .as_deref()
        .map(|program| format!("  [{program}]"))
        .unwrap_or_default();
    format!(
        "{}  {status}  {kind}  {}{program}",
        terminal.id, terminal.title
    )
}

fn exit_text(exit: &ot_client::TerminalExit) -> String {
    match exit {
        ot_client::TerminalExit::Code(code) => format!("code {code}"),
        ot_client::TerminalExit::Signal(signal) => format!("signal {signal}"),
    }
}

async fn list(args: &ListArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let terminals = client.terminals_list().await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&terminals)?);
    } else if terminals.is_empty() {
        println!("No terminals.");
    } else {
        for terminal in &terminals {
            println!("{}", summary_line(terminal));
        }
    }
    Ok(())
}

async fn read(args: &ReadArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let screen = client
        .terminals_read_screen(TerminalId(args.id.trim().to_owned()), args.scrollback)
        .await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&screen)?);
    } else {
        println!("{}", screen.text());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(subcommand)]
        action: Action,
    }

    fn parse(args: &[&str]) -> Result<Action, clap::Error> {
        let mut argv = vec!["terminal"];
        argv.extend_from_slice(args);
        Cli::try_parse_from(argv).map(|cli| cli.action)
    }

    #[test]
    fn the_subcommands_parse() -> anyhow::Result<()> {
        assert!(matches!(parse(&["list"])?, Action::List(args) if !args.json));
        assert!(matches!(
            parse(&["read", "abc", "--scrollback", "50", "--json"])?,
            Action::Read(args) if args.id == "abc" && args.scrollback == Some(50) && args.json
        ));
        assert!(matches!(
            parse(&["read", "abc"])?,
            Action::Read(args) if args.scrollback.is_none()
        ));
        assert!(parse(&["read"]).is_err());
        assert!(parse(&["read", "abc", "--scrollback", "-1"]).is_err());
        Ok(())
    }

    fn summary(status: serde_json::Value) -> anyhow::Result<TerminalSummary> {
        Ok(serde_json::from_value(json!({
            "id": "t1",
            "kind": "shell",
            "title": "zsh · apex",
            "program": "vim",
            "actionId": null,
            "checkoutId": null,
            "command": "/bin/zsh",
            "cwd": ot_platform::abs!("/work"),
            "startedAt": 1,
            "status": status,
        }))?)
    }

    #[test]
    fn a_terminal_is_one_line() -> anyhow::Result<()> {
        assert_eq!(
            summary_line(&summary(json!({ "state": "running" }))?),
            "t1  running  shell  zsh · apex  [vim]"
        );
        let exited = summary(json!({
            "state": "exited",
            "exit": { "kind": "code", "value": 2 },
        }))?;
        assert!(summary_line(&exited).starts_with("t1  exited (code 2)  shell"));
        Ok(())
    }
}
