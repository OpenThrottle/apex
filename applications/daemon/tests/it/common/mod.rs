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

#[path = "../../../../../tests/support/bins.rs"]
pub mod bins;

/// A running daemon. Killed (SIGKILL) when dropped.
pub struct Daemon {
    pub child: Child,
    pub socket: PathBuf,
    pub tcp: SocketAddr,
    /// The TLS certificate fingerprint the daemon printed when it was ready.
    pub fingerprint: String,
    /// Where the OAuth sign-in server listens, if it does.
    pub sign_in: Option<SocketAddr>,
}

/// The longest a test waits for the daemon to reach a state it polls or subscribes for. Generous
/// on purpose: a passing test never pays it, and a loaded machine has stalled spawning the fake
/// agent CLIs for over 10 s at once, failing every test that waited less.
pub const PATIENCE: Duration = Duration::from_secs(60);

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
        Self::spawn(dir, timing, extra, env, &["--tcp", "127.0.0.1:0"]).await
    }

    /// Start `otd` with no `--tcp`: whether it serves phones is up to the saved phone access
    /// setting in `dir`. `tcp` and `fingerprint` are the ready line's, empty when it is off.
    pub async fn start_saved(dir: &Path, timing: Timing, extra: &[&str]) -> anyhow::Result<Self> {
        Self::spawn(dir, timing, extra, &[], &[]).await
    }

    async fn spawn(
        dir: &Path,
        timing: Timing,
        extra: &[&str],
        env: &[(&str, &Path)],
        tcp_args: &[&str],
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_otd"));
        // The developer's own would send a test's traces to their receiver.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("OTEL_") {
                command.env_remove(name);
            }
        }
        let mut child = command
            // An ephemeral port, never the real 7421; a test's own `--sign-in` wins.
            .env("OTD_SIGN_IN", "127.0.0.1:0")
            // The developer's own would be kept in the terminals a test opens.
            .env_remove("BROWSER")
            .arg("--db")
            .arg(dir.join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            .args(tcp_args)
            .args(["--lease-ms", &timing.lease_ms.to_string()])
            .args(["--stub-step-ms", &timing.stub_step_ms.to_string()])
            .args(default_model)
            // Never the real Keychain: MCP secrets live in the daemon's memory.
            .args(["--secrets", "memory"])
            // No agent runs for a title or a branch name unless a test asks for one.
            .args(["--textgen", "off"])
            // Plan runs never depend on how full this machine's disk is.
            .arg("--assume-disk-room")
            // A stand-in `ot-mcp`, so whether the built-in server resolves never depends on what
            // the build or PATH holds.
            .arg("--mcp-bin")
            .arg(fake_ot_mcp()?)
            .args(extra)
            // Quiet by default; a test's own `RUST_LOG` wins.
            .env("RUST_LOG", "warn")
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            // A measurement that turns debug logging on keeps it out of its own output.
            .stderr(if std::env::var_os("OTD_TEST_STDERR_NULL").is_some() {
                Stdio::null()
            } else {
                Stdio::inherit()
            })
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        let ready = tokio::time::timeout(PATIENCE, lines.next_line())
            .await
            .context("otd did not get ready in time")??
            .context("otd exited before it was ready")?;
        let field = |name: &str| {
            ready
                .split_whitespace()
                .find_map(|kv| kv.strip_prefix(name))
        };
        let (Some(tcp), Some(fingerprint)) = (field("tcp="), field("fp=")) else {
            bail!("unexpected ready line: {ready}");
        };
        // `-` is "not listening": a placeholder address and an empty fingerprint.
        let (tcp, fingerprint) = if tcp == "-" {
            (SocketAddr::from(([0, 0, 0, 0], 0)), String::new())
        } else {
            (tcp.parse()?, fingerprint.to_owned())
        };
        let sign_in = field("signin=")
            .filter(|addr| *addr != "-")
            .map(str::parse)
            .transpose()?;
        Ok(Self {
            child,
            socket,
            tcp,
            fingerprint,
            sign_in,
        })
    }

    pub async fn unix(&self) -> anyhow::Result<Client> {
        Ok(ot_client::connect_unix(&self.socket).await?)
    }

    /// A TCP+TLS client of a freshly paired phone: pairs through the real flow (a local client
    /// starts it, the phone completes it on the pairing path), then connects with its token.
    pub async fn tcp(&self) -> anyhow::Result<Client> {
        let paired = self.pair("test phone").await?;
        self.tcp_as(&paired.token).await
    }

    /// Pair a new device the way a phone does.
    pub async fn pair(&self, name: &str) -> anyhow::Result<ot_client::PairedDevice> {
        let invite = self.unix().await?.pairing_begin(None).await?;
        self.complete(&invite.payload, name).await
    }

    /// The phone half of pairing, given what the QR code carried.
    pub async fn complete(
        &self,
        payload: &str,
        name: &str,
    ) -> anyhow::Result<ot_client::PairedDevice> {
        let payload = ot_client::PairingPayload::parse(payload)?;
        let pairing =
            ot_client::connect_pairing(&self.tcp.to_string(), &payload.fingerprint).await?;
        Ok(pairing
            .pairing_complete(payload.secret, name.to_owned())
            .await?)
    }

    /// A TCP+TLS client authenticated with `token`.
    pub async fn tcp_as(&self, token: &str) -> anyhow::Result<Client> {
        Ok(ot_client::connect_tcp(&self.tcp.to_string(), &self.fingerprint, token).await?)
    }

    /// `kill -9`: no shutdown path runs.
    pub async fn kill9(mut self) -> anyhow::Result<()> {
        self.child.kill().await?;
        Ok(())
    }
}

impl Drop for Daemon {
    /// `kill -9`, then wait for otd to be gone. A test drops its daemon just before its temp
    /// folder, and an otd still alive then wrote its log pruning's `Error reading the log
    /// directory/files: No such file or directory` into the failure output of an unrelated
    /// assertion (OT plan 01a241c4). SIGKILL takes milliseconds; the wait is bounded anyway.
    fn drop(&mut self) {
        if self.child.start_kill().is_err() {
            return; // Already reaped (`kill9`, or a test that waited on it).
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Ok(Some(_)) | Err(_) => return,
            }
        }
    }
}

/// A child process's outcome for a failure message: how it exited (the signal, when one killed
/// it) and both streams. An `ot` killed under load leaves both empty, and a message of only its
/// stderr was a bare `Error: ` that hid why (OT plan 01a241c4).
pub fn report(output: &std::process::Output) -> String {
    use std::os::unix::process::ExitStatusExt as _;
    let status = match (output.status.code(), output.status.signal()) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(signal)) => format!("killed by signal {signal}"),
        (None, None) => output.status.to_string(),
    };
    let stream = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        if text.trim().is_empty() {
            "(empty)".to_owned()
        } else {
            text.trim_end().to_owned()
        }
    };
    format!(
        "{status}\n--- stderr\n{}\n--- stdout\n{}",
        stream(&output.stderr),
        stream(&output.stdout)
    )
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

/// Every plan's id, newest created first, walked through `plan.page`.
pub async fn plan_ids(client: &Client) -> anyhow::Result<Vec<PlanId>> {
    let mut ids = Vec::new();
    let mut after = None;
    loop {
        let page = client
            .plan_page(
                after,
                Some(ot_client::PLAN_PAGE_MAX),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await?;
        ids.extend(page.page.items.iter().map(|item| item.plan.id));
        match page.page.next {
            Some(next) => after = Some(next),
            None => return Ok(ids),
        }
    }
}

pub fn new_task(plan_id: PlanId, title: &str) -> NewTask {
    NewTask::new(plan_id, title)
}

/// Whether a client call failed with the API error `code`.
pub fn is_code<T: std::fmt::Debug>(result: &Result<T, ot_client::ClientError>, code: i32) -> bool {
    matches!(result, Err(ot_client::ClientError::Call(e)) if e.code() == code)
}

/// The first lines of a fake agent CLI script: answer the daemon's account probe (`--version`,
/// then `auth status`) at once and leave the login unknown, so a probe neither waits on the fake
/// nor counts as one of its runs, and an unknown login never blocks a run.
pub const FAKE_CLI_PROBE: &str =
    "case \"$1\" in --version) echo '0.0.0 (fake)'; exit 0;; auth) exit 1;; esac\n";

/// An executable `ot-mcp` stand-in that exits at once: the built-in MCP server resolves to it. It
/// lives in the temp dir, one per test process, never in a data folder (a test may need the daemon
/// to create that). A run that really starts it gets no tools from it.
pub fn fake_ot_mcp() -> anyhow::Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = std::env::temp_dir().join(format!("ot-fake-ot-mcp-{}", std::process::id()));
    if !path.is_file() {
        std::fs::write(&path, "#!/bin/sh\nexit 0\n")?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(path)
}
