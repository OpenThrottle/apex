//! `ot schedule fire`: start a webhook schedule from this machine (plan 01a2a1b8, W11).
//!
//! The payload goes through the same templating as a delivery from the relay, and the run has
//! trigger `webhook`. Nothing is signed (the local API is already authenticated) and the
//! schedule's filters, dedupe and rate caps do not apply: this is for scripts and tests.

use std::io::Read as _;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::Subcommand;
use ot_client::OtApiClient;
use ot_client::domain::ScheduleId;

use crate::daemon::{Where, connect};

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Fire a webhook schedule now, as if a delivery with this JSON payload had arrived. The
    /// schedule is given by id or by its exact name.
    Fire {
        #[command(flatten)]
        at: Where,
        /// The webhook schedule's id, or its name.
        schedule: String,
        /// A file holding the JSON body to render the prompt from (`-` reads stdin). Without it
        /// the body is `{}`.
        #[arg(long, value_name = "FILE")]
        payload: Option<PathBuf>,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// The schedule `wanted` names: an id, or a name matched ignoring case.
async fn schedule_id(client: &impl OtApiClient, wanted: &str) -> anyhow::Result<ScheduleId> {
    if let Ok(id) = wanted.parse::<ScheduleId>() {
        return Ok(id);
    }
    let items = client.scheduling_list().await?;
    let mut named = items
        .iter()
        .filter(|item| item.schedule.draft.name.eq_ignore_ascii_case(wanted));
    match (named.next(), named.next()) {
        (Some(item), None) => Ok(item.schedule.id),
        (Some(_), Some(_)) => {
            anyhow::bail!("more than one schedule is named {wanted:?}: use its id")
        }
        _ => anyhow::bail!("no schedule has the id or name {wanted:?}"),
    }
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

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    match action {
        Action::Fire {
            at,
            schedule,
            payload,
            json,
        } => {
            let payload = payload.as_ref().map(read_payload).transpose()?;
            let socket = at.socket()?;
            let started = runtime.block_on(async {
                let client = connect(&socket).await?;
                let id = schedule_id(&client, &schedule).await?;
                anyhow::Ok(client.scheduling_fire_webhook(id, payload).await?)
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&started)?);
            } else {
                println!(
                    "Started run {} in chat {}{}.",
                    started.run.id,
                    started.chat.id,
                    if started.queued {
                        " (queued behind a running turn)"
                    } else {
                        ""
                    }
                );
            }
            Ok(())
        }
    }
}
