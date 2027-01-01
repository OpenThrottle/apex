//! `ot run subject` and `ot run tag` (plan a499dbeb, A15): what a script an automation runs says of its own
//! run. They act on the command run they are called in (`OT_COMMAND_RUN_ID`), never on a plan run as the
//! rest of `ot run` does.

use clap::Args as ClapArgs;
use ot_client::domain::{AutomationRun, AutomationRunId};
use ot_client::{OtApiClient, RunSubjectName};

use crate::automation::agent_shell;
use crate::daemon::Where;
use crate::step::{connect, current_run, refusal};
use crate::thread::chat_id;

#[derive(Debug, ClapArgs)]
pub(crate) struct SubjectArgs {
    #[command(flatten)]
    at: Where,
    /// The key of an issue in the automation's repository (`42`, `ENG-42`), or an http or https URL. The
    /// URL of an issue or pull request of a repository OpenThrottle knows becomes that item.
    #[arg(required_unless_present = "thread", conflicts_with = "thread")]
    subject: Option<String>,
    /// A thread, by its id.
    #[arg(long, value_name = "ID")]
    thread: Option<String>,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct TagArgs {
    #[command(flatten)]
    at: Where,
    /// A run has at most 10 tags of up to 50 characters, its automation's fixed ones included.
    #[arg(required = true, value_name = "TAG")]
    tags: Vec<String>,
    /// Take the tags off instead.
    #[arg(long)]
    remove: bool,
}

/// The run to change; none, which it says, outside one.
fn own_run(what: &str) -> anyhow::Result<Option<AutomationRunId>> {
    if let Some(name) = agent_shell() {
        anyhow::bail!("an agent may not set {what}: {name} is set, so this is an agent's shell");
    }
    let run = current_run()?;
    if run.is_none() {
        eprintln!("This is not an automation's command run: nothing was changed.");
    }
    Ok(run)
}

pub(crate) async fn subject(args: SubjectArgs) -> anyhow::Result<u8> {
    let Some(run_id) = own_run("a run's subject")? else {
        return Ok(0);
    };
    let name = match (args.thread, args.subject) {
        (Some(thread), _) => RunSubjectName::Thread {
            chat_id: chat_id(&thread)?,
        },
        (None, text) => RunSubjectName::Text {
            text: text.unwrap_or_default(),
        },
    };
    let client = connect(&args.at).await?;
    client
        .command_runs_set_subject(run_id, name)
        .await
        .map_err(refusal)?;
    Ok(0)
}

pub(crate) async fn tag(args: TagArgs) -> anyhow::Result<u8> {
    let Some(run_id) = own_run("a run's tags")? else {
        return Ok(0);
    };
    let client = connect(&args.at).await?;
    let _: AutomationRun = client
        .command_runs_tag(run_id, args.tags, args.remove)
        .await
        .map_err(refusal)?;
    Ok(0)
}
