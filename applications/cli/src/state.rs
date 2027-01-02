//! `ot state get|set|delete|list` (plan 01a2cfe3, B4 to B6): what a script an automation runs keeps from
//! one run to the next. In a command run (`OT_COMMAND_RUN_ID`, set by `otd`) it is the run's
//! automation's; by hand `--automation` names one. `otd` keeps it and checks its limits.

use std::io::{self, Read as _, Write as _};

use anyhow::Context as _;
use ot_client::domain::MAX_STATE_VALUE_BYTES;
use ot_client::{AutomationStateOf, Client, OtApiClient, SavedValue};

use crate::automation::{agent_shell, automation_id};
use crate::daemon::Where;
use crate::step::{OWN_FAILURE, connect, current_run, refusal};

/// `get` of a key that is not there.
const MISSING: i32 = 1;

/// Printed by `ot state --help`.
pub(crate) const HELP: &str = "\
Each automation has its own state, which no other sees. It is kept until the automation is deleted:
Resume and Start over do not reset it. In a script an automation runs these commands use that
automation's. Anywhere else, name one with --automation. They refuse in an agent's shell.

Up to 100 keys, each of 1 to 100 letters, digits and . _ - : /, with up to 64 KB of text. It is
stored unencrypted: do not keep secrets in it.

EXIT CODES
  0    done
  1    get: there is no such key, and no --default; nothing is printed
  2    wrong arguments
  125  ot state itself failed: otd did not answer or refused

EXAMPLE
  since=$(ot state get cursor --default 0) || exit
  printf %s \"$next\" | ot state set cursor -";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The automation's id, or its name. Needed outside a run, and refused in one.
    #[arg(long, value_name = "NAME", global = true)]
    automation: Option<String>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, clap::Subcommand)]
enum Action {
    /// Print a key's value exactly as it was set, with no newline added.
    Get {
        key: String,
        /// Print this instead when there is no such key, and exit 0.
        #[arg(long, value_name = "VALUE", allow_hyphen_values = true)]
        default: Option<String>,
    },
    /// Save a value under a key, in place of what was there.
    Set {
        key: String,
        /// The value, or `-` to read it from standard input, which is the safe way for one that may
        /// itself be `-` or look like an option.
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Forget a key. One that is not there is no error.
    Delete { key: String },
    /// List the keys, each with its size in bytes and when it was set, separated by tabs.
    List,
}

/// Run the command and return the code to exit with.
pub(crate) fn run(args: Args) -> i32 {
    let ran = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting")
        .and_then(|runtime| runtime.block_on(act(args)));
    ran.unwrap_or_else(|err| {
        let _ = writeln!(io::stderr(), "ot state: {err:#}");
        OWN_FAILURE
    })
}

async fn act(args: Args) -> anyhow::Result<i32> {
    if let Some(name) = agent_shell() {
        anyhow::bail!("an agent has no state: {name} is set, so this is an agent's shell");
    }
    let Args {
        at,
        automation,
        action,
    } = args;
    let run = current_run()?;
    match (&run, &automation) {
        (Some(_), Some(_)) => {
            anyhow::bail!("a run uses its own automation's state: leave out --automation")
        }
        (None, None) => anyhow::bail!(
            "this is not an automation's command run: name the automation with --automation"
        ),
        _ => {}
    }
    // Before connecting, as whatever writes it may take its time.
    let action = match action {
        Action::Set { key, value } if value == "-" => Action::Set {
            key,
            value: from_stdin()?,
        },
        action => action,
    };
    let client = connect(&at).await?;
    let of = match (run, automation) {
        (Some(run_id), _) => AutomationStateOf::Run { run_id },
        (None, wanted) => AutomationStateOf::Automation {
            id: automation_id(&client, &wanted.unwrap_or_default()).await?,
        },
    };
    on_state(&client, of, action).await
}

async fn on_state(client: &Client, of: AutomationStateOf, action: Action) -> anyhow::Result<i32> {
    match action {
        Action::Get { key, default } => {
            let saved = client.automation_state_get(of, key).await;
            let saved = saved.map_err(refusal)?.map(|value| value.0);
            let Some(value) = saved.or(default) else {
                return Ok(MISSING);
            };
            print(&value)?;
        }
        Action::Set { key, value } => client
            .automation_state_set(of, key, SavedValue(value))
            .await
            .map_err(refusal)?,
        Action::Delete { key } => client
            .automation_state_delete(of, key)
            .await
            .map_err(refusal)?,
        Action::List => {
            let entries = client.automation_state_list(of).await.map_err(refusal)?;
            let lines = entries.iter().map(|entry| {
                let at = entry.updated_at.to_iso();
                format!("{}\t{}\t{at}\n", entry.key, entry.bytes)
            });
            print(&lines.collect::<String>())?;
        }
    }
    Ok(0)
}

/// A reader that has seen enough (`| head`) is no failure.
fn print(text: &str) -> anyhow::Result<()> {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(err) if err.kind() != io::ErrorKind::BrokenPipe => Err(err).context("printing"),
        _ => Ok(()),
    }
}

fn from_stdin() -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    // One more than may be saved tells that there is too much, without reading all of it.
    io::stdin()
        .lock()
        .take(MAX_STATE_VALUE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .context("reading the value from standard input")?;
    anyhow::ensure!(
        bytes.len() <= MAX_STATE_VALUE_BYTES,
        "a state value has at most {} KB ({MAX_STATE_VALUE_BYTES} bytes), and standard input has more",
        MAX_STATE_VALUE_BYTES / 1024
    );
    String::from_utf8(bytes).ok().context(
        "a state value is UTF-8 text, and standard input is not: encode it first, as with base64",
    )
}
