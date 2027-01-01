//! `ot automation runs|show|log|cancel|resume|start-over`: an automation's runs, and what a command run
//! did (plan 735b50a9).

use std::io::Write as _;

use anyhow::Context as _;
use clap::Subcommand;
use ot_client::domain::{AutomationRun, AutomationRunId, RunSubject, UnixMillis};
use ot_client::{
    COMMAND_LOG_PAGE_MAX, Client, CommandLogEvent, CommandRunDetail, CommandStepState, OtApiClient,
    RunSubjectName,
};

use crate::ask::printable;
use crate::automation::{automation_id, person_only};
use crate::daemon::{Where, connect};
use crate::step::refusal;
use crate::thread::chat_id;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List an automation's runs, or every automation's, newest first.
    Runs {
        #[command(flatten)]
        at: Where,
        /// The automation's id, or its name. Default: the runs of them all.
        automation: Option<String>,
        /// Only the runs about this: an issue's key (`42`, `ENG-42`), the URL of an issue, a pull
        /// request or anything else, or a thread's id. A key matches in every repository.
        #[arg(long)]
        subject: Option<String>,
        /// Only the runs with this tag.
        #[arg(long)]
        tag: Option<String>,
        /// How many, at most 200.
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// One JSON array instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show a command's run: its steps, questions and threads.
    Show {
        #[command(flatten)]
        at: Where,
        run: AutomationRunId,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Print what a command's run has printed: its last 10 MB.
    Log {
        #[command(flatten)]
        at: Where,
        run: AutomationRunId,
        /// Go on printing until the run ends.
        #[arg(long, short)]
        follow: bool,
    },
    /// Cancel a run that is going or waits its turn.
    Cancel {
        #[command(flatten)]
        at: Where,
        run: AutomationRunId,
    },
    /// Resume a command's run that failed, was cancelled or was interrupted: from the top, skipping
    /// its finished steps.
    Resume {
        #[command(flatten)]
        at: Where,
        run: AutomationRunId,
    },
    /// Start such a run over: a new run for the same event, with no step finished.
    StartOver {
        #[command(flatten)]
        at: Where,
        run: AutomationRunId,
    },
}

/// A run in a line, for a person.
fn describe(run: &AutomationRun) -> String {
    let outcome = run
        .outcome
        .as_ref()
        .or(run.queued_reason.as_ref())
        .map_or_else(String::new, |text| format!("  {}", printable(text)));
    format!(
        "{}  {}  {}{outcome}{}{}",
        run.id,
        run.created_at.to_iso(),
        run.status,
        labels(run),
        refusals(run),
    )
}

/// The line under a run that says what it is about and its tags, if it has any.
fn labels(run: &AutomationRun) -> String {
    let about = run.subject.as_ref().map(|subject| match subject {
        RunSubject::Issue { key, title, .. } => format!("about issue {key} {title}"),
        RunSubject::PullRequest { number, title, .. } => {
            format!("about pull request #{number} {title}")
        }
        RunSubject::Thread { chat_id } => format!("about thread {chat_id}"),
        RunSubject::Url { url } => format!("about {url}"),
    });
    let tags = (!run.tags.is_empty()).then(|| format!("tags: {}", run.tags.join(", ")));
    let parts: Vec<String> = about.into_iter().chain(tags).collect();
    if parts.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = parts
        .iter()
        .map(|part| printable(part).trim_end().to_owned())
        .collect();
    format!("\n  {}", parts.join("  "))
}

/// The line under a run that was refused tool calls: how many, and the commands nobody allowed.
pub(crate) fn refusals(run: &AutomationRun) -> String {
    if run.permission_denials == 0 {
        return String::new();
    }
    let named = run
        .refused_line()
        .map_or_else(String::new, |line| format!(": {}", printable(&line)));
    format!("\n  {} refused{named}", run.permission_denials)
}

fn describe_detail(detail: &CommandRunDetail, now: UnixMillis) -> String {
    let mut lines = vec![
        printable(&detail.automation_name),
        describe(&detail.run),
        format!(
            "command: {}",
            detail
                .run
                .command
                .as_ref()
                .map_or_else(String::new, |command| printable(&command.command))
        ),
    ];
    let cleaned = detail.run.command.as_ref().and_then(|c| c.cleaned_at);
    if let Some(at) = cleaned {
        lines.push(format!(
            "its log, steps and questions were deleted {}",
            at.to_iso()
        ));
    }
    for step in &detail.steps {
        let state = match &step.state {
            CommandStepState::Running => "running".to_owned(),
            CommandStepState::Finished { .. } => "finished".to_owned(),
            CommandStepState::Failed { exit_code } => format!("failed with code {exit_code}"),
        };
        lines.push(format!("step {}: {state}", printable(&step.name)));
    }
    for asked in &detail.questions {
        let question = &asked.question;
        let state = match &asked.answer {
            Some(answer) => printable(&answer.choice),
            None if question.deadline.is_some_and(|at| at <= now) => "timed out".to_owned(),
            None => format!("not answered ({})", printable(&question.choices.join(", "))),
        };
        lines.push(format!("question {}: {state}", printable(&question.name)));
    }
    for item in &detail.chats {
        lines.push(format!(
            "thread {}: {}",
            item.chat.id,
            printable(&item.chat.title)
        ));
    }
    lines.join("\n")
}

/// The whole of a run's log that is kept.
async fn whole_log(client: &Client, run: AutomationRunId) -> anyhow::Result<Vec<u8>> {
    let mut pages = Vec::new();
    let mut before = None;
    loop {
        let page = client
            .command_runs_log(run, before, Some(COMMAND_LOG_PAGE_MAX))
            .await
            .map_err(refusal)?;
        let last = page.start <= page.first;
        before = Some(page.start);
        pages.push(page.data.0);
        if last {
            pages.reverse();
            return Ok(pages.concat());
        }
    }
}

async fn follow_log(client: &Client, run: AutomationRunId) -> anyhow::Result<()> {
    let mut events = client
        .command_runs_subscribe_log(run, Some(0))
        .await
        .map_err(refusal)?;
    let mut out = std::io::stdout();
    while let Some(event) = events.next().await {
        match event? {
            CommandLogEvent::Data { data, .. } => {
                out.write_all(&data.0)?;
                out.flush()?;
            }
            CommandLogEvent::Ended => return Ok(()),
        }
    }
    anyhow::bail!("otd went away before the run ended")
}

pub(crate) async fn run(action: Action) -> anyhow::Result<()> {
    match action {
        Action::Runs {
            at,
            automation,
            subject,
            tag,
            limit,
            json,
        } => {
            let client = connect(&at.socket()?).await?;
            let id = match &automation {
                Some(wanted) => Some(automation_id(&client, wanted).await?),
                None => None,
            };
            let all = id.is_none() || subject.is_some() || tag.is_some();
            let subject = subject.map(|text| match chat_id(&text) {
                Ok(chat_id) => RunSubjectName::Thread { chat_id },
                Err(_) => RunSubjectName::Text { text },
            });
            let page = client
                .automation_runs(id, None, Some(limit), subject, tag)
                .await;
            let runs = page.map_err(refusal)?.items;
            if json {
                println!("{}", serde_json::to_string_pretty(&runs)?);
            } else if runs.is_empty() {
                println!(
                    "{}",
                    if all {
                        "No runs."
                    } else {
                        "It has not run yet."
                    }
                );
            } else {
                // Whose each is, when it was not asked for one automation's.
                let automations = match id {
                    Some(_) => Vec::new(),
                    None => client.automation_list().await.map_err(refusal)?,
                };
                for run in &runs {
                    let whose = automations
                        .iter()
                        .find(|item| item.automation.id == run.automation_id)
                        .map(|item| printable(&item.automation.draft.name));
                    match (id, whose) {
                        (Some(_), _) => println!("{}", describe(run)),
                        (None, Some(name)) => println!("{name}  {}", describe(run)),
                        (None, None) => println!("{}  {}", run.automation_id, describe(run)),
                    }
                }
            }
        }
        Action::Show { at, run, json } => {
            let client = connect(&at.socket()?).await?;
            let detail = client.command_runs_get(run).await.map_err(refusal)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&detail)?);
            } else {
                println!("{}", describe_detail(&detail, UnixMillis::now()));
            }
        }
        Action::Log { at, run, follow } => {
            let client = connect(&at.socket()?).await?;
            let printed = if follow {
                follow_log(&client, run).await
            } else {
                let log = whole_log(&client, run).await?;
                std::io::stdout().write_all(&log).context("writing the log")
            };
            // A reader that has seen enough (`| head`) is no failure.
            match printed {
                Err(err)
                    if err
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|err| err.kind() == std::io::ErrorKind::BrokenPipe) => {}
                printed => printed?,
            }
        }
        Action::Cancel { at, run } => {
            person_only("cancel a run")?;
            let client = connect(&at.socket()?).await?;
            let run = client.automation_cancel_run(run).await.map_err(refusal)?;
            println!("Cancelling run {}.", run.id);
        }
        Action::Resume { at, run } => {
            person_only("resume a run")?;
            let client = connect(&at.socket()?).await?;
            let run = client.automation_resume_run(run).await.map_err(refusal)?;
            println!("Resumed run {}.", run.id);
        }
        Action::StartOver { at, run } => {
            person_only("start a run over")?;
            let client = connect(&at.socket()?).await?;
            let run = client
                .automation_start_run_over(run)
                .await
                .map_err(refusal)?;
            println!("Started run {}.", run.id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ot_client::domain::AutomationId;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_run_says_what_it_was_refused() -> Result<(), serde_json::Error> {
        let mut run: AutomationRun = serde_json::from_value(json!({
            "id": AutomationRunId::new_v7(), "scheduleId": AutomationId::new_v7(),
            "trigger": "schedule", "status": "COMPLETED", "scheduledFor": 0, "createdAt": 0,
        }))?;
        assert!(!describe(&run).contains("refused"));
        run.permission_denials = 2;
        assert!(describe(&run).ends_with("COMPLETED\n  2 refused"));
        run.refused_commands = vec!["git \u{1b}[31mfetch".to_owned()];
        assert!(describe(&run).ends_with("\n  2 refused: `git  [31mfetch` and 1 more"));
        Ok(())
    }
}
