//! Running an agent CLI: spawn from a [`CommandSpec`], decode stdout as it arrives, and always end
//! with exactly one [`AgentEvent::Finished`].

use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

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

/// Run `spec` with `driver`'s decoder, sending every event to `events`. The process gets an
/// allowlisted environment ([`child_env`]). Stdin is closed when the driver says so
/// ([`crate::DriverTraits::close_stdin`], every driver so far), so a CLI that tries to prompt fails
/// instead of hanging. Dropping the returned future kills the process.
pub async fn run(
    driver: &dyn AgentDriver,
    spec: CommandSpec,
    events: mpsc::UnboundedSender<AgentEvent>,
) -> Result<Exit, RunError> {
    let close_stdin = driver.traits().close_stdin;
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
    // An open stdin is held, never written, until the process ends.
    let _stdin = child.stdin.take();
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
            finished |= matches!(event, AgentEvent::Finished { .. });
            let _ = events.send(event);
        }
    }
    let status = child.wait().await?;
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
