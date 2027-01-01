//! `ot automation`: list automations, start one from this machine (`run`, and `fire` for a webhook's,
//! plan 01a2a1b8, W11), and list and answer the questions automation scripts ask with `ot ask`
//! (`questions` and `answer`, plan 735b50a9, C12). What happened to a run is in
//! [`crate::automation_runs`].
//!
//! A fire's payload goes through the same templating as a delivery from the relay, and the run has
//! trigger `webhook`. Nothing is signed (the local API is already authenticated) and the
//! automation's filters, dedupe and rate caps do not apply: this is for scripts and tests.

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::Subcommand;
use ot_client::domain::{AnsweredBy, ApprovalState, AutomationId, AutomationRunId, UnixMillis};
use ot_client::{AutomationListItem, AutomationRunStarted, OpenCommandQuestion, OtApiClient};

use crate::ask::printable;
use crate::daemon::{Where, connect};
use crate::step::refusal;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List every automation with its timing and how its last run ended.
    List {
        #[command(flatten)]
        at: Where,
        /// One JSON array instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run an automation now, whatever its timing. The automation is given by id or by its exact name.
    Run {
        #[command(flatten)]
        at: Where,
        /// The automation's id, or its name.
        automation: String,
        /// The issue or pull request to run it on, by its key (`42`, `ENG-42`), for an automation that
        /// those start.
        #[arg(long)]
        item: Option<String>,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
    #[command(flatten)]
    Runs(crate::automation_runs::Action),
    /// Fire a webhook automation now, as if a delivery with this JSON payload had arrived. The
    /// automation is given by id or by its exact name.
    Fire {
        #[command(flatten)]
        at: Where,
        /// The webhook automation's id, or its name.
        automation: String,
        /// A file holding the JSON body to render the prompt from (`-` reads stdin). Without it
        /// the body is `{}`.
        #[arg(long, value_name = "FILE")]
        payload: Option<PathBuf>,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List the questions automation scripts wait on (`ot ask`), longest waiting first.
    Questions {
        #[command(flatten)]
        at: Where,
        /// One JSON array instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Answer an automation script's question. Only a person may: refused inside an agent's chat or a
    /// loop run.
    Answer {
        #[command(flatten)]
        at: Where,
        /// The question's name, as `ot automation questions` lists it.
        name: String,
        /// One of its choices.
        choice: String,
        /// A note for the script to log or read with `ot ask --json`.
        #[arg(long)]
        note: Option<String>,
        /// The run that asks, when several ask a question of this name.
        #[arg(long, value_name = "RUN_ID")]
        run: Option<AutomationRunId>,
    },
}

/// Set on what `otd` starts in a chat and in a loop run.
const AGENT_ENV: [&str; 2] = ["OT_CHAT_ID", "OT_RUN_ID"];

/// Refuse an agent what only a person may do, `what` (C12). It could unset these, so this is a guard,
/// not a wall.
pub(crate) fn person_only(what: &str) -> anyhow::Result<()> {
    if let Some(name) = agent_shell() {
        anyhow::bail!("only a person may {what}, and {name} is set: this is an agent's shell");
    }
    Ok(())
}

/// The variable that says this is an agent's shell, if it is one.
pub(crate) fn agent_shell() -> Option<&'static str> {
    AGENT_ENV
        .into_iter()
        .find(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// The run whose open question is named `name`.
fn asked_by(open: &[OpenCommandQuestion], name: &str) -> anyhow::Result<AutomationRunId> {
    let mut named = open
        .iter()
        .map(|open| &open.question.question)
        .filter(|question| question.name == name);
    match (named.next(), named.next()) {
        (Some(question), None) => Ok(question.run_id),
        (Some(_), Some(_)) => anyhow::bail!(
            "more than one run asks {name:?}: add --run with the id `ot automation questions` lists"
        ),
        _ => anyhow::bail!("no open question is named {name:?}"),
    }
}

/// How long `from` to `to` is, in words.
fn span(from: UnixMillis, to: UnixMillis) -> String {
    crate::doctor::duration(u64::try_from(to.0 - from.0).unwrap_or(0))
}

/// An open question as text, for a person.
fn describe(open: &OpenCommandQuestion, now: UnixMillis) -> String {
    let asked = &open.question.question;
    let until = asked.deadline.map_or_else(String::new, |deadline| {
        format!(", times out in {}", span(now, deadline))
    });
    format!(
        "{}  {}\n  choices: {}\n  asked {} ago by {}{until}\n  run {}",
        printable(&asked.name),
        printable(&asked.title),
        printable(&asked.choices.join(", ")),
        span(open.question.asked_at, now),
        printable(&open.automation_name),
        asked.run_id,
    )
}

/// The automation `wanted` names: an id, or a name matched ignoring case.
pub(crate) async fn automation_id(
    client: &impl OtApiClient,
    wanted: &str,
) -> anyhow::Result<AutomationId> {
    if let Ok(id) = wanted.parse::<AutomationId>() {
        return Ok(id);
    }
    let items = client.automation_list().await.map_err(refusal)?;
    let mut named = items
        .iter()
        .filter(|item| item.automation.draft.name.eq_ignore_ascii_case(wanted));
    match (named.next(), named.next()) {
        (Some(item), None) => Ok(item.automation.id),
        (Some(_), Some(_)) => {
            anyhow::bail!("more than one automation is named {wanted:?}: use its id")
        }
        _ => anyhow::bail!("no automation has the id or name {wanted:?}"),
    }
}

/// An automation as text, for a person.
fn describe_automation(item: &AutomationListItem) -> String {
    let automation = &item.automation;
    let state = match (automation.approval_state, automation.enabled) {
        (ApprovalState::Pending, _) => "waits for approval",
        (_, true) => "on",
        (_, false) => "off",
    };
    let does = match automation.draft.command() {
        Some(command) => format!("runs `{}`", printable(command)),
        None => format!("prompts {}", printable(&automation.draft.driver)),
    };
    let last = item.last_run.as_ref().map_or_else(String::new, |run| {
        format!(
            "\n  last run {} {}{}",
            run.id,
            run.status,
            crate::automation_runs::refusals(run)
        )
    });
    format!(
        "{}  {}\n  {}, {state}, {does}{last}",
        automation.id,
        printable(&automation.draft.name),
        item.description,
    )
}

/// The payload file's text; `-` is stdin.
fn read_payload(path: &PathBuf) -> anyhow::Result<String> {
    if path.as_os_str() == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("reading the payload from stdin")?;
        return Ok(text);
    }
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn print_started(started: AutomationRunStarted, json: bool) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(&started)?);
        return Ok(());
    }
    println!(
        "Started run {}{}{}.",
        started.run.id,
        started
            .chat
            .map_or_else(String::new, |chat| format!(" in chat {}", chat.id)),
        if started.queued {
            " (it waits its turn)"
        } else {
            ""
        }
    );
    Ok(())
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match action {
        Action::List { at, json } => {
            let socket = at.socket()?;
            let items = runtime.block_on(async {
                let client = connect(&socket).await?;
                client.automation_list().await.map_err(refusal)
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else if items.is_empty() {
                println!("No automations.");
            }
            for item in items.iter().filter(|_| !json) {
                println!("{}", describe_automation(item));
            }
            Ok(())
        }
        Action::Run {
            at,
            automation,
            item,
            json,
        } => {
            // An agent has `run_automation_now`, for the automations agents made.
            person_only("run an automation")?;
            let socket = at.socket()?;
            let started = runtime.block_on(async {
                let client = connect(&socket).await?;
                let id = automation_id(&client, &automation).await?;
                client.automation_run_now(id, item).await.map_err(refusal)
            })?;
            print_started(started, json)
        }
        Action::Runs(action) => runtime.block_on(crate::automation_runs::run(action)),
        Action::Fire {
            at,
            automation,
            payload,
            json,
        } => {
            let payload = payload.as_ref().map(read_payload).transpose()?;
            let socket = at.socket()?;
            let started = runtime.block_on(async {
                let client = connect(&socket).await?;
                let id = automation_id(&client, &automation).await?;
                client
                    .automation_fire_webhook(id, payload)
                    .await
                    .map_err(refusal)
            })?;
            print_started(started, json)
        }
        Action::Questions { at, json } => {
            let socket = at.socket()?;
            let open = runtime.block_on(async {
                let client = connect(&socket).await?;
                client.command_runs_open_questions().await.map_err(refusal)
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&open)?);
            } else if open.is_empty() {
                println!("No questions are open.");
            } else {
                let now = UnixMillis::now();
                for question in &open {
                    println!("{}", describe(question, now));
                }
                println!("\nAnswer one with: ot automation answer <name> <choice>");
            }
            Ok(())
        }
        Action::Answer {
            at,
            name,
            choice,
            note,
            run,
        } => {
            person_only("answer a question")?;
            let socket = at.socket()?;
            runtime.block_on(async {
                let client = connect(&socket).await?;
                let run = match run {
                    Some(run) => run,
                    None => {
                        let open = client.command_runs_open_questions().await;
                        asked_by(&open.map_err(refusal)?, &name)?
                    }
                };
                client
                    .command_runs_answer(
                        run,
                        name.clone(),
                        choice.clone(),
                        note,
                        Some(AnsweredBy::Cli),
                    )
                    .await
                    .map_err(refusal)
            })?;
            println!("Answered {name}: {choice}.");
            Ok(())
        }
    }
}
