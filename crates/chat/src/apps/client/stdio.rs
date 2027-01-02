//! The stdio transport: a child process speaking newline-delimited JSON-RPC 2.0 on stdin and
//! stdout, as the MCP stdio transport specifies.

use ot_platform::process::KillOnDrop;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio as Piped;
use std::time::Duration;

use ot_agents::SecretValue;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::apps::AppError;

/// One started server process.
pub(super) struct Stdio {
    child: Child,
    /// Ends what the server started with it.
    _whole: KillOnDrop,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Stdio {
    /// Start `command` with `args` and `env` in `cwd`.
    pub(super) fn start(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, SecretValue>,
        cwd: &Path,
    ) -> Result<Self, AppError> {
        let path = ot_agents::search_path::current();
        let mut started: Command = ot_platform::program::command(command, path.as_deref()).into();
        KillOnDrop::prepare(started.as_std_mut());
        let failed = |err| AppError::Start(format!("{command}: {err}"));
        let mut child = started
            .args(args)
            .envs(env.iter().map(|(key, value)| (key, value.expose())))
            .current_dir(cwd)
            .stdin(Piped::piped())
            .stdout(Piped::piped())
            .stderr(Piped::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(failed)?;
        let whole = KillOnDrop::adopt(child.id()).map_err(failed)?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(AppError::Start(format!("{command}: no stdio")));
        };
        Ok(Self {
            child,
            _whole: whole,
            stdin,
            lines: BufReader::new(stdout).lines(),
        })
    }

    pub(super) async fn send(&mut self, message: &Value) -> Result<(), AppError> {
        let mut line = message.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|err| AppError::Protocol(err.to_string()))?;
        self.stdin
            .flush()
            .await
            .map_err(|err| AppError::Protocol(err.to_string()))
    }

    /// The next JSON-RPC message the server writes.
    pub(super) async fn next_message(&mut self) -> Result<Value, AppError> {
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|err| AppError::Protocol(err.to_string()))?
                .ok_or_else(|| AppError::Protocol("the server exited".to_owned()))?;
            // A line that is not JSON is a server logging to stdout: not a message.
            if let Ok(message) = serde_json::from_str(&line) {
                return Ok(message);
            }
        }
    }

    /// End the server's input, then stop it if it has not exited.
    pub(super) async fn close(mut self) {
        drop(self.stdin);
        if tokio::time::timeout(Duration::from_millis(500), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}
