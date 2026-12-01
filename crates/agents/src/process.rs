//! Running an agent CLI: spawn from a [`CommandSpec`], decode stdout as it arrives, and always end
//! with exactly one [`AgentEvent::Finished`].

use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

use crate::{AgentDriver, AgentEvent, CommandSpec, child_env};

/// How much stderr is kept for the error message.
const STDERR_KEEP: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("reading the agent's output: {0}")]
    Io(#[from] std::io::Error),
}

/// How the process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
}

/// The input side of a run whose CLI is spoken to over its stdin (a prompting Claude turn).
#[derive(Debug)]
pub struct Input {
    /// Lines written first, before anything from `later` ([`crate::AgentDriver::stdin_prelude`]).
    pub initial: Vec<String>,
    /// Lines written as they arrive ([`crate::AgentDriver::permission_response`]). The sender
    /// side going away closes stdin, so hold it for the whole run.
    pub later: mpsc::UnboundedReceiver<String>,
}

/// Write `line` and a newline, and flush.
async fn write_line(stdin: &mut ChildStdin, line: &str) -> std::io::Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await
}

/// Feed the child's stdin: the initial lines, then each later one, until `close` fires, the
/// channel ends, or a write fails (the child exited). Returning drops, and so closes, stdin.
async fn feed_stdin(mut stdin: ChildStdin, input: Input, mut close: oneshot::Receiver<()>) {
    let Input { initial, mut later } = input;
    for line in &initial {
        if let Err(error) = write_line(&mut stdin, line).await {
            tracing::debug!(%error, "agent stdin closed before the first lines were written");
            return;
        }
    }
    loop {
        tokio::select! {
            _ = &mut close => return,
            line = later.recv() => {
                let Some(line) = line else { return };
                if let Err(error) = write_line(&mut stdin, &line).await {
                    tracing::debug!(%error, "agent stdin closed; dropping the line");
                    return;
                }
            }
        }
    }
}

/// Run `spec` with `driver`'s decoder, sending every event to `events`. The process gets an
/// allowlisted environment ([`child_env`]). Stdin is closed when the driver says so
/// ([`crate::DriverTraits::close_stdin`], every driver so far), so a CLI that tries to prompt fails
/// instead of hanging. Dropping the returned future kills the process.
///
/// With an `input`, stdin is a pipe instead: the initial lines are written, then each line sent
/// to `input.later`, and stdin is closed when the run's [`AgentEvent::Finished`] is decoded (the
/// CLI then exits) or when the channel ends. A write to a child that already exited is logged and
/// ends the writing; it never fails the run.
pub async fn run(
    driver: &dyn AgentDriver,
    spec: CommandSpec,
    events: mpsc::UnboundedSender<AgentEvent>,
    input: Option<Input>,
) -> Result<Exit, RunError> {
    let close_stdin = driver.traits().close_stdin && input.is_none();
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(if close_stdin {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    // The environment is an allowlist, never the daemon's own: it holds OT credentials.
    let env = child_env::current(driver.host_env(), &spec.env);
    if !env.dropped.is_empty() {
        tracing::debug!(dropped = ?env.dropped, "agent environment allowlisted");
    }
    command.env_clear().envs(env.vars);
    let mut child = command.spawn().map_err(|source| RunError::Spawn {
        program: spec.program.to_string_lossy().into_owned(),
        source,
    })?;
    // Without an input side an open stdin is held, never written, until the process ends.
    let mut held_stdin = None;
    let mut close_input = None;
    let mut writer = None;
    if let Some(input) = input {
        if let Some(stdin) = child.stdin.take() {
            let (close, closed) = oneshot::channel();
            close_input = Some(close);
            writer = Some(tokio::spawn(feed_stdin(stdin, input, closed)));
        }
    } else {
        held_stdin = child.stdin.take();
    }
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(RunError::Io(std::io::Error::other(
            "no stdout or stderr pipe",
        )));
    };
    let stderr_task = tokio::spawn(async move {
        let mut kept = Vec::new();
        let mut buf = [0_u8; 8192];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let room = STDERR_KEEP.saturating_sub(kept.len());
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
        String::from_utf8_lossy(&kept).into_owned()
    });

    let mut decoder = driver.decoder();
    let mut finished = false;
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await? {
        for event in decoder.decode(&line) {
            if matches!(event, AgentEvent::Finished { .. }) {
                finished = true;
                // The result is out: closing stdin is what lets the CLI exit.
                if let Some(close) = close_input.take() {
                    let _ = close.send(());
                }
            }
            let _ = events.send(event);
        }
    }
    let status = child.wait().await?;
    if let Some(writer) = writer {
        writer.abort();
    }
    drop(held_stdin);
    let stderr = stderr_task.await.unwrap_or_default();
    if !finished {
        let _ = events.send(AgentEvent::Finished {
            outcome: driver.exit_without_result(status.code(), &stderr),
            result: None,
            cost_usd: None,
            turns: None,
            usage: None,
            last_call_usage: None,
            context_window: None,
        });
    }
    Ok(Exit {
        code: status.code(),
    })
}
