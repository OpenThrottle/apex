//! `ot feedback send|list` (plan 01a2d21b): reports an agent writes about OpenThrottle itself, for
//! agents that take no MCP servers. Sending only keeps the report; the user approves or declines it
//! in the app, and nothing here does.

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand, ValueEnum};
use ot_client::domain::{AgentFeedback, AgentFeedbackKind, AgentFeedbackState, NewAgentFeedback};
use ot_client::{OtApiClient, TURN_GRANT_ENV};

use crate::daemon::{Where, call_timeout, connect};
use crate::repo::rpc_error;

/// Printed by `ot feedback --help`.
pub(crate) const HELP: &str = "\
A report is only about OpenThrottle itself: its tools, commands or instructions, never your own
code. Write it in your own words, and quote no messages, code, file names or people: once approved
it is a public GitHub issue.

  ot feedback send --kind confusing --subject \"ot run\" \\
    --expected \"the run's id\" --actual \"nothing was printed\"";

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Keep a report for the user to approve or decline in the app. Returns at once and files
    /// nothing.
    Send(SendArgs),
    /// The reports agents wrote, each with where it stands and its issue once filed.
    List(ListArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct SendArgs {
    #[command(flatten)]
    at: Where,
    /// What sort of report this is.
    #[arg(long, value_enum)]
    kind: Kind,
    /// The tool or `ot` command it is about, or `general`.
    #[arg(long)]
    subject: String,
    /// What you expected.
    #[arg(long)]
    expected: String,
    /// What happened instead.
    #[arg(long)]
    actual: String,
    /// How you got past it, if you did.
    #[arg(long)]
    workaround: Option<String>,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// The reports as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Kind {
    Bug,
    Confusing,
    Missing,
    Other,
}

impl From<Kind> for AgentFeedbackKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Bug => Self::Bug,
            Kind::Confusing => Self::Confusing,
            Kind::Missing => Self::Missing,
            Kind::Other => Self::Other,
        }
    }
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(call_timeout(), dispatch(action))
            .await
            .context("timed out asking the daemon")?
    })
}

/// A variable an agent's shell has in a chat turn or a loop run.
fn env(name: &str) -> Option<String> {
    let value = std::env::var(name).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

async fn dispatch(action: Action) -> anyhow::Result<()> {
    match action {
        Action::Send(args) => {
            let report = NewAgentFeedback {
                kind: args.kind.into(),
                subject: args.subject,
                expected: args.expected,
                actual: args.actual,
                workaround: args.workaround.unwrap_or_default(),
                user_asked: false,
                grant: env(TURN_GRANT_ENV),
                chat_id: env("OT_CHAT_ID").and_then(|id| id.parse().ok()),
                turn_id: env("OT_CHAT_TURN_ID").and_then(|id| id.parse().ok()),
                run_id: env("OT_RUN_ID").and_then(|id| id.parse().ok()),
                driver: None,
            };
            let client = connect(&args.at.socket()?).await?;
            let kept = client
                .agent_feedback_submit(report)
                .await
                .map_err(rpc_error)?;
            println!(
                "Report {} is waiting for your approval in the OpenThrottle app. Nothing is filed \
                 until it is approved; do not wait or send it another way.",
                kept.id
            );
        }
        Action::List(args) => {
            let client = connect(&args.at.socket()?).await?;
            let reports = client.agent_feedback_list().await.map_err(rpc_error)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&reports)?);
            } else if reports.is_empty() {
                println!("No reports.");
            } else {
                for report in &reports {
                    println!("{}", line(report));
                }
            }
        }
    }
    Ok(())
}

/// One report on one line: its id, where it stands, its title and what that state adds.
fn line(report: &AgentFeedback) -> String {
    let (state, more) = match &report.state {
        AgentFeedbackState::Pending => ("pending", None),
        AgentFeedbackState::Filing => ("filing", None),
        AgentFeedbackState::Filed { url, .. } => ("filed", Some(url)),
        AgentFeedbackState::Declined => ("declined", None),
        AgentFeedbackState::Failed { reason } => ("failed", Some(reason)),
    };
    let more = more.map_or_else(String::new, |more| {
        format!(
            "  {}",
            more.split_whitespace().collect::<Vec<_>>().join(" ")
        )
    });
    format!("{}  {state:<8}  {}{more}", report.id, report.title)
}
