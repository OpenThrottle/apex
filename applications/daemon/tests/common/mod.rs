//! Spawning a real `otd` against a temporary database.

#![allow(dead_code, unreachable_pub)]

use std::ffi::OsStr;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail};
use ot_client::Client;
use ot_client::OtApiClient;
use ot_client::domain::{NewPlan, NewTask, Plan, PlanId, Task};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// A running daemon. Killed (SIGKILL) when dropped.
pub struct Daemon {
    pub child: Child,
    pub socket: PathBuf,
    pub tcp: SocketAddr,
}

/// Timing knobs for a test daemon.
#[derive(Clone, Copy)]
pub struct Timing {
    pub lease_ms: u64,
    pub stub_step_ms: u64,
}

impl Daemon {
    /// Start `otd` on `dir/otd.db`, a Unix socket in `dir`, and an ephemeral TCP port, and wait
    /// until it says it is ready.
    pub async fn start(dir: &Path, timing: Timing) -> anyhow::Result<Self> {
        Self::start_with(dir, timing, &[]).await
    }

    /// [`Daemon::start`] with extra `otd` arguments.
    pub async fn start_with(dir: &Path, timing: Timing, extra: &[&str]) -> anyhow::Result<Self> {
        Self::start_with_env(dir, timing, extra, &[]).await
    }

    /// [`Daemon::start`] with extra `otd` arguments and environment variables.
    pub async fn start_with_env(
        dir: &Path,
        timing: Timing,
        extra: &[&str],
        env: &[(&str, &Path)],
    ) -> anyhow::Result<Self> {
        let socket = dir.join("otd.sock");
        // Tests never load the real embedding model (357 MB, a second to load) unless they pass
        // their own `--model-dir`: by default the folder holds none, so search is full-text only.
        let no_model = dir.join("no-model");
        let default_model: &[&OsStr] = if extra.contains(&"--model-dir") {
            &[]
        } else {
            &[OsStr::new("--model-dir"), no_model.as_os_str()]
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_otd"))
            .arg("--db")
            .arg(dir.join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            .args(["--tcp", "127.0.0.1:0"])
            .args(["--lease-ms", &timing.lease_ms.to_string()])
            .args(["--stub-step-ms", &timing.stub_step_ms.to_string()])
            .args(default_model)
            .args(extra)
            .envs(env.iter().copied())
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        let ready = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
            .await
            .context("otd did not get ready in time")??
            .context("otd exited before it was ready")?;
        let Some(tcp) = ready
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix("tcp="))
        else {
            bail!("unexpected ready line: {ready}");
        };
        Ok(Self {
            child,
            socket,
            tcp: tcp.parse()?,
        })
    }

    pub async fn unix(&self) -> anyhow::Result<Client> {
        Ok(ot_client::connect_unix(&self.socket).await?)
    }

    pub async fn tcp(&self) -> anyhow::Result<Client> {
        Ok(ot_client::connect_tcp(self.tcp).await?)
    }

    /// `kill -9`: no shutdown path runs.
    pub async fn kill9(mut self) -> anyhow::Result<()> {
        self.child.kill().await?;
        Ok(())
    }
}

pub async fn plan_with_tasks(client: &Client, tasks: usize) -> anyhow::Result<(Plan, Vec<Task>)> {
    let plan = client
        .plan_create(NewPlan {
            title: "spike".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let mut created = Vec::new();
    for n in 0..tasks {
        created.push(
            client
                .task_create(new_task(plan.id, &format!("task {n}")))
                .await?,
        );
    }
    Ok((plan, created))
}

pub fn new_task(plan_id: PlanId, title: &str) -> NewTask {
    NewTask::new(plan_id, title)
}

/// Whether a client call failed with the API error `code`.
pub fn is_code<T: std::fmt::Debug>(result: &Result<T, ot_client::ClientError>, code: i32) -> bool {
    matches!(result, Err(ot_client::ClientError::Call(e)) if e.code() == code)
}
