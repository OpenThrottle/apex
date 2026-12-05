//! `ot model status|fetch|cancel`: check, download or stop the download of the embedding model
//! that powers semantic search.
//!
//! Thin clients over `model.status`, `.fetch`, `.fetchCancel` and `.subscribeFetch`. The download
//! is a job inside `otd`, so Ctrl-C here only detaches: it keeps running, and `ot model status`
//! or `ot model cancel` reaches it later. Progress goes to stderr (one updating line on a
//! terminal, a line per ten percent otherwise); stdout carries only the result, as JSON with
//! `--json`.

use std::io::{IsTerminal as _, Write as _};
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use clap::{Args as ClapArgs, Subcommand};
use ot_client::{
    Client, ModelFetchEvent, ModelFetchOutcome, ModelFetchProgress, ModelFetchState, ModelStatus,
    OtApiClient,
};

use crate::daemon::{Where, call_timeout, connect};
use crate::repo::rpc_error;

/// The shortest gap between two redraws of the progress line on a terminal.
const REDRAW: Duration = Duration::from_millis(250);
/// How many times a dropped event stream is picked up again before giving up.
const REATTACH: u32 = 5;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Whether the model is installed (folder, size, revision) and how a running download is doing.
    Status(StatusArgs),
    /// Download and verify the model in `otd`, following its progress. Resumes a partial download;
    /// joins one already running. Ctrl-C detaches and leaves it running (`ot model cancel` stops it).
    Fetch(StatusArgs),
    /// Stop a running download. Partial files are kept, so the next fetch resumes.
    Cancel(StatusArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct StatusArgs {
    #[command(flatten)]
    at: Where,
    /// The result as JSON on stdout, for scripts. Progress still goes to stderr.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(dispatch(action))
}

async fn dispatch(action: Action) -> anyhow::Result<()> {
    match action {
        Action::Status(args) => {
            let client = connect(&args.at.socket()?).await?;
            let status = call(client.model_status()).await?;
            print_status(&status, args.json)
        }
        Action::Cancel(args) => {
            let client = connect(&args.at.socket()?).await?;
            let status = call(client.model_fetch_cancel()).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else if status.fetching {
                println!("asked otd to stop the download");
            } else {
                println!("no download is running");
            }
            Ok(())
        }
        Action::Fetch(args) => fetch(&args).await,
    }
}

/// One call to the daemon, bounded by the CLI's call timeout.
async fn call<T>(
    request: impl Future<Output = Result<T, ot_client::ClientError>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(call_timeout(), request)
        .await
        .context("timed out asking the daemon")?
        .map_err(rpc_error)
}

async fn fetch(args: &StatusArgs) -> anyhow::Result<()> {
    let client = connect(&args.at.socket()?).await?;
    let start = call(client.model_fetch()).await?;
    let human = !args.json;
    let status = match start.outcome {
        ModelFetchOutcome::AlreadyPresent => {
            if human {
                println!("the model is already installed");
            }
            start.status
        }
        outcome => {
            if human {
                match outcome {
                    ModelFetchOutcome::Joined => {
                        println!("joining the download already running in otd");
                    }
                    _ => println!("downloading the model in otd"),
                }
            }
            let mut progress = Progress::new();
            let followed = follow(&client, &mut progress).await;
            progress.close_line();
            followed?;
            let status = call(client.model_status()).await?;
            if human {
                println!(
                    "the model is installed in {} ({})",
                    status.dir,
                    size(status.size_bytes)
                );
            }
            status
        }
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&status)?);
    }
    Ok(())
}

/// Follow `model.subscribeFetch` to its end. A fetch the daemon started for us may already be over
/// by the time we subscribe; the snapshot says how it ended. Ctrl-C detaches.
async fn follow(client: &Client, progress: &mut Progress) -> anyhow::Result<()> {
    for _ in 0..REATTACH {
        let mut events = call(client.model_subscribe_fetch()).await?;
        loop {
            let event = tokio::select! {
                event = events.next() => event,
                _ = tokio::signal::ctrl_c() => {
                    progress.close_line();
                    bail!(
                        "detached: the download keeps running in otd \
                         (`ot model status` to check, `ot model cancel` to stop)"
                    );
                }
            };
            let Some(event) = event else { break };
            match event.context("reading a model download event")? {
                ModelFetchEvent::Snapshot { status } => {
                    if let Some(progress_now) = &status.progress {
                        progress.update(progress_now);
                    }
                    if let Some(result) = settled(&status) {
                        return result;
                    }
                }
                ModelFetchEvent::Progress { progress: now } => progress.update(&now),
                ModelFetchEvent::Finished => return Ok(()),
                ModelFetchEvent::Failed { message } => bail!("model download failed: {message}"),
                ModelFetchEvent::Cancelled => bail!("model download cancelled"),
            }
        }
        // The stream ended without a last event (the daemon drops a client that fell behind): read
        // where things stand, and follow again if it is still going.
        let status = call(client.model_status()).await?;
        if let Some(result) = settled(&status) {
            return result;
        }
    }
    bail!("the daemon stopped reporting on the download; `ot model status` shows where it is")
}

/// How a fetch we started ended, when `status` says it has.
fn settled(status: &ModelStatus) -> Option<anyhow::Result<()>> {
    if status.fetching {
        return None;
    }
    match status.state {
        ModelFetchState::Completed => Some(Ok(())),
        ModelFetchState::Cancelled => Some(Err(anyhow::anyhow!("model download cancelled"))),
        ModelFetchState::Failed => Some(Err(anyhow::anyhow!(
            "model download failed: {}",
            status.error.as_deref().unwrap_or("unknown error")
        ))),
        ModelFetchState::Idle if status.present => Some(Ok(())),
        ModelFetchState::Idle | ModelFetchState::Queued | ModelFetchState::Running => None,
    }
}

/// Draws progress on stderr: one updating line on a terminal, a line per phase and ten percent
/// otherwise.
struct Progress {
    tty: bool,
    line_open: bool,
    last_draw: Option<Instant>,
    last_key: Option<(String, u8)>,
}

impl Progress {
    fn new() -> Self {
        Self {
            tty: std::io::stderr().is_terminal(),
            line_open: false,
            last_draw: None,
            last_key: None,
        }
    }

    fn update(&mut self, progress: &ModelFetchProgress) {
        let text = progress_line(progress);
        if self.tty {
            let due = self.last_draw.is_none_or(|at| at.elapsed() >= REDRAW);
            let phase_changed = self
                .last_key
                .as_ref()
                .is_none_or(|(phase, _)| *phase != progress.phase);
            if due || phase_changed {
                eprint!("\r\x1b[2K{text}");
                std::io::stderr().flush().ok();
                self.line_open = true;
                self.last_draw = Some(Instant::now());
            }
        } else {
            let key = (progress.phase.clone(), progress.percent() / 10);
            if self.last_key.as_ref() != Some(&key) {
                eprintln!("{text}");
            }
            self.last_key = Some(key);
            return;
        }
        self.last_key = Some((progress.phase.clone(), progress.percent() / 10));
    }

    fn close_line(&mut self) {
        if self.line_open {
            eprintln!();
            self.line_open = false;
        }
    }
}

/// `downloading onnx/model_quantized.onnx  42%  (150.3 MB of 357.1 MB)`.
fn progress_line(progress: &ModelFetchProgress) -> String {
    let file = progress.file.as_deref().unwrap_or("");
    format!(
        "{} {file}  {}%  ({} of {})",
        progress.phase,
        progress.percent(),
        size(progress.downloaded_bytes),
        size(progress.total_bytes)
    )
}

fn print_status(status: &ModelStatus, as_json: bool) -> anyhow::Result<()> {
    if as_json {
        println!("{}", serde_json::to_string_pretty(status)?);
        return Ok(());
    }
    println!("folder:    {}", status.dir);
    if status.present {
        println!(
            "model:     installed, {}{}",
            size(status.size_bytes),
            if status.loaded { ", loaded" } else { "" }
        );
    } else {
        println!("model:     missing (run `ot model fetch`)");
    }
    println!("revision:  {}", status.revision);
    println!("source:    {}", status.source);
    if status.fetching {
        match &status.progress {
            Some(progress) => println!("download:  running, {}", progress_line(progress)),
            None => println!("download:  {}", state_name(status.state)),
        }
    } else if let (ModelFetchState::Failed, Some(error)) = (status.state, &status.error) {
        println!("download:  failed: {error}");
    } else if matches!(
        status.state,
        ModelFetchState::Cancelled | ModelFetchState::Completed
    ) {
        println!("download:  {}", state_name(status.state));
    }
    Ok(())
}

const fn state_name(state: ModelFetchState) -> &'static str {
    match state {
        ModelFetchState::Idle => "idle",
        ModelFetchState::Queued => "queued",
        ModelFetchState::Running => "running",
        ModelFetchState::Completed => "completed",
        ModelFetchState::Failed => "failed",
        ModelFetchState::Cancelled => "cancelled",
    }
}

/// Bytes for people: `357.1 MB` (decimal units, as file managers show them).
#[allow(clippy::cast_precision_loss)]
fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: ModelFetchState, fetching: bool, present: bool) -> ModelStatus {
        ModelStatus {
            dir: "/m".to_owned(),
            present,
            size_bytes: 0,
            loaded: false,
            revision: "abc".to_owned(),
            source: "https://example.test".to_owned(),
            fetching,
            state,
            progress: None,
            error: None,
        }
    }

    #[test]
    fn sizes_read_in_decimal_units() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_500), "1.5 KB");
        assert_eq!(size(357_100_000), "357.1 MB");
    }

    #[test]
    fn a_progress_line_names_phase_file_percent_and_bytes() {
        let line = progress_line(&ModelFetchProgress {
            phase: "downloading".to_owned(),
            file: Some("tokenizer.json".to_owned()),
            downloaded_bytes: 50_000_000,
            total_bytes: 100_000_000,
        });
        assert_eq!(
            line,
            "downloading tokenizer.json  50%  (50.0 MB of 100.0 MB)"
        );
    }

    #[test]
    fn a_snapshot_settles_a_fetch_only_when_it_is_over() {
        assert!(settled(&status(ModelFetchState::Running, true, false)).is_none());
        assert!(settled(&status(ModelFetchState::Idle, false, false)).is_none());
        assert!(matches!(
            settled(&status(ModelFetchState::Completed, false, true)),
            Some(Ok(()))
        ));
        let mut failed = status(ModelFetchState::Failed, false, false);
        failed.error = Some("checksum".to_owned());
        let message = settled(&failed)
            .and_then(Result::err)
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert_eq!(message, "model download failed: checksum");
        assert!(matches!(
            settled(&status(ModelFetchState::Cancelled, false, false)),
            Some(Err(_))
        ));
    }
}
