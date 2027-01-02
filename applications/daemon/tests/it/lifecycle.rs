//! The daemon's lifecycle (ADR-12, ADR-21): self-report, graceful stop on `system.shutdown` and
//! SIGTERM, rotating log files, and `ot daemon` / `ot doctor` driving a real `otd`.

use crate::common;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::Duration;

use crate::common::{Daemon, Timing};
use anyhow::{Context, ensure};
use ot_client::domain::{RunStatus, WorkStatus};
use ot_client::{Base64Bytes, OtApiClient, TerminalStatus};
use serde_json::Value;

const TIMING: Timing = Timing {
    lease_ms: 1_000,
    stub_step_ms: 100,
};

async fn exit_status(daemon: &mut Daemon) -> anyhow::Result<std::process::ExitStatus> {
    tokio::time::timeout(common::PATIENCE, daemon.child.wait())
        .await
        .context("otd did not exit in time")?
        .context("waiting for otd")
}

#[tokio::test]
async fn info_reports_the_daemon_and_logs_go_to_files() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path(), TIMING).await?;
    let info = daemon.unix().await?.system_info().await?;

    assert_eq!(Some(info.pid), daemon.child.id());
    assert_eq!(info.version, ot_client::version::version());
    assert!(
        info.schema_version.is_some_and(|version| version >= 1),
        "{info:?}"
    );
    assert_eq!(info.data_dir, dir.path().display().to_string());
    let logs = dir.path().join("logs");
    assert_eq!(info.log_dir, Some(logs.display().to_string()));
    assert!(!info.model.present && !info.model.loaded, "{info:?}");
    assert!(info.model.idle_drop_ms > 0);
    // The account record names a login shell for the user running the tests.
    assert!(
        info.login_shell
            .as_deref()
            .is_some_and(|shell| shell.starts_with('/')),
        "{info:?}"
    );
    // The harness serves TCP, so pairing is on; nobody has paired yet.
    assert!(info.paired_devices.supported && info.paired_devices.count == 0);
    assert_eq!(
        info.paired_devices.fingerprint.as_deref(),
        Some(daemon.fingerprint.as_str())
    );

    // The log file is created at startup (the test's RUST_LOG=warn keeps it nearly empty).
    let file = std::fs::read_dir(&logs)?
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("otd."))
        .context("no otd.* log file")?;
    assert!(file.file_name().to_string_lossy().ends_with(".log"));
    daemon.kill9().await
}

/// A shell named `zsh` that prints a fixed PATH between the sentinels.
fn fake_zsh(dir: &std::path::Path, path: &str) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("shell").join("zsh");
    std::fs::create_dir_all(bin.parent().context("no parent")?)?;
    std::fs::write(
        &bin,
        format!("#!/bin/sh\nprintf '__OT_PATH_BEGIN__{path}__OT_PATH_END__'\n"),
    )?;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))?;
    Ok(bin)
}

#[tokio::test]
async fn resolve_path_takes_the_login_shells_path_and_reports_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let zsh = fake_zsh(dir.path(), "/login/shell/bin:/usr/bin")?;
    std::fs::write(
        dir.path().join("extra-path.json"),
        r#"{"paths":["/my/extra/bin"]}"#,
    )?;
    let daemon = Daemon::start_with_env(
        dir.path(),
        TIMING,
        &["--resolve-path"],
        &[("SHELL", zsh.as_path())],
    )
    .await?;
    let client = daemon.unix().await?;
    let info = client.system_info().await?;
    assert_eq!(info.path.source, ot_client::PathSource::LoginShell);
    // The well-known install folders follow the shell's PATH.
    assert!(
        info.path
            .effective
            .starts_with("/my/extra/bin:/login/shell/bin:/usr/bin:"),
        "{info:?}"
    );
    assert!(info.path.effective.contains("/usr/local/bin"), "{info:?}");
    assert!(info.path.extra_path_applied);
    assert_eq!(info.path.extra_path, ["/my/extra/bin"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("last-good-path"))?,
        "/login/shell/bin:/usr/bin"
    );

    // `ot path add` / `remove` go through the daemon and are saved for the next start.
    let after = client
        .path_set(ot_client::PathUpdate {
            add: vec!["/another/bin/".to_owned()],
            remove: vec!["/my/extra/bin".to_owned()],
        })
        .await?;
    assert_eq!(after.extra_path, ["/another/bin"]);
    // Live: the new folder leads the PATH now, the removed one is gone.
    assert!(
        after.effective.starts_with("/another/bin:/login/shell/bin"),
        "{after:?}"
    );
    assert!(!after.effective.contains("/my/extra/bin"), "{after:?}");
    assert!(after.extra_path_applied);
    assert_eq!(client.path_get().await?.extra_path, ["/another/bin"]);
    assert!(
        client
            .path_set(ot_client::PathUpdate {
                add: vec!["relative/bin".to_owned()],
                remove: Vec::new(),
            })
            .await
            .is_err()
    );
    daemon.kill9().await
}

/// The start `otd` gets on every launch but the first (plan 1859ca43): the shell answered before,
/// so the socket is up at once on that PATH while the shell is still being asked.
#[tokio::test]
async fn the_socket_answers_while_a_slow_login_shell_is_still_running() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    const SHELL_TAKES: Duration = Duration::from_secs(4);

    let dir = tempfile::tempdir()?;
    let zsh = dir.path().join("shell").join("zsh");
    std::fs::create_dir_all(zsh.parent().context("no parent")?)?;
    std::fs::write(
        &zsh,
        format!(
            "#!/bin/sh\n/bin/sleep {}\nprintf '__OT_PATH_BEGIN__/new/shell/bin:/usr/bin__OT_PATH_END__'\n",
            SHELL_TAKES.as_secs()
        ),
    )?;
    std::fs::set_permissions(&zsh, std::fs::Permissions::from_mode(0o755))?;
    std::fs::write(dir.path().join("last-good-path"), "/last/good/bin:/usr/bin")?;

    let started = std::time::Instant::now();
    let daemon = Daemon::start_with_env(
        dir.path(),
        TIMING,
        &["--resolve-path"],
        &[("SHELL", zsh.as_path())],
    )
    .await?;
    let client = daemon.unix().await?;
    let info = client.system_info().await?;
    ensure!(
        started.elapsed() < SHELL_TAKES,
        "otd answered only after {:?}: it waited for the shell",
        started.elapsed()
    );
    assert_eq!(info.path.source, ot_client::PathSource::LastGood);
    assert!(
        info.path.retry_pending,
        "the shell is being asked: {info:?}"
    );
    assert!(
        info.path.effective.starts_with("/last/good/bin:/usr/bin:"),
        "{info:?}"
    );

    // Anything that looks an agent CLI up waits for the shell rather than use the old PATH.
    client.agents_list().await?;
    ensure!(
        started.elapsed() >= SHELL_TAKES,
        "the agents were looked up after {:?}, before the shell answered",
        started.elapsed()
    );
    let info = client.system_info().await?;
    assert_eq!(info.path.source, ot_client::PathSource::LoginShell);
    assert!(!info.path.retry_pending, "{info:?}");
    assert!(
        info.path.effective.starts_with("/new/shell/bin:/usr/bin:"),
        "{info:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("last-good-path"))?,
        "/new/shell/bin:/usr/bin"
    );
    daemon.kill9().await
}

#[tokio::test]
async fn without_resolve_path_the_inherited_path_is_kept() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // A shell that would change PATH if asked: it must not be.
    let zsh = fake_zsh(dir.path(), "/login/shell/bin")?;
    let daemon =
        Daemon::start_with_env(dir.path(), TIMING, &[], &[("SHELL", zsh.as_path())]).await?;
    let info = daemon.unix().await?.system_info().await?;
    assert_eq!(info.path.source, ot_client::PathSource::Inherited);
    assert!(!info.path.extra_path_applied);
    assert!(
        !info.path.effective.contains("/login/shell/bin"),
        "{info:?}"
    );
    assert!(!dir.path().join("last-good-path").exists());
    daemon.kill9().await
}

#[tokio::test]
async fn resolve_path_falls_back_to_the_static_path_without_a_usable_shell() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start_with_env(
        dir.path(),
        TIMING,
        &["--resolve-path"],
        &[("SHELL", dir.path())],
    )
    .await?;
    let info = daemon.unix().await?.system_info().await?;
    assert_eq!(info.path.source, ot_client::PathSource::Static);
    // Why, over the API: the "shell" is a folder, which no supported shell is named.
    assert_eq!(
        info.path.shell_failure,
        Some(ot_client::ShellFailure::Unsupported)
    );
    assert!(info.path.shell_error.is_some(), "{info:?}");
    assert!(
        !info.path.retry_pending,
        "an unsupported shell is not retried"
    );
    assert!(
        info.path
            .effective
            .starts_with(&format!("{}:", ot_client::STATIC_PATH)),
        "{info:?}"
    );
    daemon.kill9().await
}

#[tokio::test]
async fn old_log_files_are_pruned_to_the_newest_seven() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs)?;
    for day in 1..=12 {
        std::fs::write(logs.join(format!("otd.2026-01-{day:02}.log")), "old\n")?;
    }
    // And one for each of the last twelve days, today's left for the daemon.
    let recent = |back: u64| log_name(back);
    for back in 1..=12 {
        std::fs::write(logs.join(recent(back)?), "recent\n")?;
    }
    let daemon = Daemon::start(dir.path(), TIMING).await?;
    let mut names: Vec<String> = std::fs::read_dir(&logs)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        // The trace files beside them are counted apart.
        .filter(|name| name.starts_with("otd."))
        .collect();
    names.sort();
    assert!(names.len() <= 7, "{names:?}");
    assert!(
        !names.contains(&"otd.2026-01-01.log".to_owned()),
        "the oldest went: {names:?}"
    );
    let mut newest = (0..7).map(recent).collect::<anyhow::Result<Vec<_>>>()?;
    newest.sort();
    assert_eq!(names, newest);
    daemon.kill9().await
}

/// The log file of the UTC day `back` days ago, as `date` names it.
fn log_name(back: u64) -> anyhow::Result<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let at = (now.as_secs() - back * 24 * 60 * 60).to_string();
    let of = |args: &[&str]| std::process::Command::new("date").args(args).output();
    let mut out = of(&["-u", "-r", &at, "+%Y-%m-%d"])?;
    if !out.status.success() {
        // GNU's spelling: its `-r` names a file.
        out = of(&["-u", "-d", &format!("@{at}"), "+%Y-%m-%d"])?;
    }
    ensure!(out.status.success(), "date: {out:?}");
    Ok(format!("otd.{}.log", String::from_utf8(out.stdout)?.trim()))
}

#[tokio::test]
async fn an_explicit_log_file_count_wins_over_the_retention_setting() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs)?;
    for day in 1..=12 {
        std::fs::write(logs.join(format!("otd.2026-01-{day:02}.log")), "old\n")?;
    }
    let daemon = Daemon::start_with(dir.path(), TIMING, &["--log-files", "9"]).await?;
    // The trace files beside them are counted apart, and one may be there already.
    let mut kept = 0;
    for entry in std::fs::read_dir(&logs)? {
        kept += usize::from(entry?.file_name().to_string_lossy().starts_with("otd."));
    }
    assert_eq!(kept, 9);
    let usage = daemon.unix().await?.storage_usage().await?;
    assert_eq!(usage.retention.and_then(|kept| kept.log_files), Some(9));
    daemon.kill9().await
}

#[tokio::test]
async fn shutdown_over_the_api_stops_it_cleanly() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut daemon = Daemon::start(dir.path(), TIMING).await?;
    daemon.unix().await?.system_shutdown().await?;
    let status = exit_status(&mut daemon).await?;
    assert!(status.success(), "{status}");
    assert!(!daemon.socket.exists(), "the socket file is removed");
    Ok(())
}

#[tokio::test]
async fn sigterm_stops_it_cleanly_for_launchd() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut daemon = Daemon::start(dir.path(), TIMING).await?;
    let pid = daemon.child.id().context("no pid")?;
    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    ensure!(sent.success(), "kill failed");
    let status = exit_status(&mut daemon).await?;
    assert!(status.success(), "SIGTERM exits 0, not by signal: {status}");
    assert!(!daemon.socket.exists());
    Ok(())
}

/// An open shell must not hold the daemon up: its PTY reader blocks for as long as the shell lives.
#[tokio::test]
async fn sigterm_stops_it_and_its_open_shell() -> anyhow::Result<()> {
    let (dir, home) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let mut daemon =
        Daemon::start_with_env(dir.path(), TIMING, &[], &[("HOME", home.path())]).await?;
    let client = daemon.unix().await?;
    let shell = client.terminals_open(None, None).await?;
    assert_eq!(shell.status, TerminalStatus::Running);
    // The shell says who it is, so the test can see it go.
    let pid_file = home.path().join("shell.pid");
    let line = format!("echo $$ > '{}'\n", pid_file.display());
    client
        .terminals_input(shell.id, Base64Bytes(line.into_bytes()))
        .await?;
    let shell_pid = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match std::fs::read_to_string(&pid_file) {
                Ok(text) if text.ends_with('\n') => break text.trim().to_owned(),
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
    .await
    .context("the shell never wrote its pid")?;

    let pid = daemon.child.id().context("no pid")?;
    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    ensure!(sent.success(), "kill failed");
    let status = tokio::time::timeout(Duration::from_secs(15), daemon.child.wait())
        .await
        .context("otd did not exit within 15 s of SIGTERM while a shell was open")??;
    assert!(status.success(), "SIGTERM exits 0, not by signal: {status}");
    assert!(!daemon.socket.exists());
    let alive = Command::new("kill")
        .args(["-0", &shell_pid])
        .stderr(std::process::Stdio::null())
        .status()?;
    assert!(!alive.success(), "the shell is stopped with the daemon");
    Ok(())
}

/// A plan run under way (it can take hours) and a paired phone that follows it must not hold the
/// daemon up: a process left behind keeps `otd.lock`, so the next otd refuses to start. The run is
/// left as a crash leaves it, and the next start claims it again.
#[tokio::test]
async fn sigterm_stops_it_mid_run_with_a_subscribed_phone_connected() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let timing = Timing {
        stub_step_ms: 600_000,
        ..TIMING
    };
    let mut daemon = Daemon::start(dir.path(), timing).await?;
    let phone = daemon.tcp().await?;
    // What the app follows from the moment it connects.
    let mut tasks = phone.task_subscribe_status(None, None).await?;
    let _entities = phone.entity_subscribe_changes(None).await?;
    let _chats = phone.chat_subscribe_list(None).await?;
    let _terminals = phone.terminals_subscribe().await?;
    let _notices = phone.host_subscribe_notices().await?;
    let _host = phone.host_subscribe().await?;

    let local = daemon.unix().await?;
    let (plan, _) = common::plan_with_tasks(&local, 1).await?;
    let run = local
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;
    tokio::time::timeout(common::PATIENCE, async {
        loop {
            let event = tasks.next().await.context("the task stream ended")??;
            if event.status == WorkStatus::InProgress {
                return anyhow::Ok(());
            }
        }
    })
    .await
    .context("the run never started its task")??;

    let pid = daemon.child.id().context("no pid")?;
    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    ensure!(sent.success(), "kill failed");
    let status = tokio::time::timeout(Duration::from_secs(15), daemon.child.wait())
        .await
        .context("otd did not exit within 15 s of SIGTERM during a run")??;
    assert!(status.success(), "SIGTERM exits 0, not by signal: {status}");
    assert!(!daemon.socket.exists());

    // The lock is free, and the run goes on where it was.
    let next = Daemon::start(dir.path(), timing).await?;
    let client = next.unix().await?;
    tokio::time::timeout(common::PATIENCE, async {
        loop {
            let run = client.run_get(run.id).await?.context("run gone")?;
            ensure!(run.status == RunStatus::InProgress, "settled: {run:?}");
            if run.attempts == 2 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .context("the next start never claimed the run")??;
    next.kill9().await
}

#[tokio::test]
async fn a_fatal_startup_error_exits_non_zero() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // The "database" is a folder: opening it fails, and launchd should see a failure and retry.
    let db = dir.path().join("db-is-a-dir");
    std::fs::create_dir(&db)?;
    let out = Command::new(env!("CARGO_BIN_EXE_otd"))
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
        .arg("--db")
        .arg(&db)
        .args(["--model-dir"])
        .arg(dir.path().join("none"))
        .env("RUST_LOG", "warn")
        .output()?;
    assert!(!out.status.success(), "{out:?}");
    Ok(())
}

/// `ot` pointed at a scratch data folder; stops any daemon it started when dropped.
struct Ot {
    ot: PathBuf,
    dir: tempfile::TempDir,
}

impl Ot {
    fn new() -> anyhow::Result<Self> {
        Ok(Self {
            ot: common::bins::ot()?,
            dir: tempfile::tempdir()?,
        })
    }

    fn run(&self, args: &[&str]) -> anyhow::Result<Output> {
        Ok(Command::new(&self.ot)
            .args(args)
            .arg("--db")
            .arg(self.dir.path().join("otd.db"))
            .env("HOME", self.dir.path())
            .env_remove("OTD_SOCKET")
            .env_remove("OTD_DB")
            .output()?)
    }

    fn start(&self) -> anyhow::Result<Output> {
        let no_model = self.dir.path().join("no-model");
        let otd = env!("CARGO_BIN_EXE_otd");
        let db = self.dir.path().join("otd.db");
        Ok(Command::new(&self.ot)
            .args(["daemon", "start", "--otd", otd, "--db"])
            .arg(db)
            .args(["--", "--forge", "fake", "--model-dir"])
            .arg(no_model)
            .env("HOME", self.dir.path())
            .env_remove("OTD_SOCKET")
            .env_remove("OTD_DB")
            .output()?)
    }
}

impl Drop for Ot {
    fn drop(&mut self) {
        let _ = self.run(&["daemon", "stop"]);
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn pid_in(output: &str) -> Option<&str> {
    output
        .split_whitespace()
        .find_map(|word| word.strip_prefix("pid="))
}

#[test]
fn ot_daemon_start_status_doctor_and_stop() -> anyhow::Result<()> {
    let ot = Ot::new()?;

    // Nothing running: status exits 3, doctor is unhealthy.
    let status = ot.run(&["daemon", "status"])?;
    assert_eq!(status.status.code(), Some(3), "{}", text(&status));
    let doctor = ot.run(&["doctor"])?;
    assert_eq!(doctor.status.code(), Some(1), "{}", text(&doctor));
    assert!(text(&doctor).contains("UNHEALTHY"));
    let json: Value = serde_json::from_slice(&ot.run(&["doctor", "--json"])?.stdout)?;
    assert_eq!(json["ok"], false);
    assert!(json["daemon"].is_null());

    // Start: prints pid and socket.
    let started = ot.start()?;
    let started_text = text(&started);
    assert!(started.status.success(), "{started_text}");
    assert!(started_text.starts_with("started:"), "{started_text}");
    let pid = pid_in(&started_text).context("no pid printed")?.to_owned();
    assert!(started_text.contains("otd.sock"), "{started_text}");

    // A second start is a no-op success naming the same pid.
    let again = ot.start()?;
    let again_text = text(&again);
    assert!(again.status.success(), "{again_text}");
    assert!(again_text.starts_with("already running:"), "{again_text}");
    assert_eq!(pid_in(&again_text), Some(pid.as_str()));

    let status = ot.run(&["daemon", "status"])?;
    assert!(status.status.success(), "{}", text(&status));
    assert!(text(&status).contains(&format!("pid={pid}")));

    // Doctor: healthy, with everything ADR-21 lists.
    let doctor = ot.run(&["doctor"])?;
    let report = text(&doctor);
    assert!(doctor.status.success(), "{report}");
    for needle in [
        "running",
        "migration",
        "model cache:",
        "embedder:       not loaded",
        "phone access:   off",
        "paired devices: 0 (phones cannot connect while phone access is off)",
        "logs:",
        "healthy",
    ] {
        assert!(report.contains(needle), "missing {needle:?} in:\n{report}");
    }
    let json: Value = serde_json::from_slice(&ot.run(&["doctor", "--json"])?.stdout)?;
    assert_eq!(json["ok"], true);
    assert_eq!(json["daemon"]["pid"].to_string(), pid);
    assert!(json["daemon"]["schemaVersion"].is_i64());
    assert_eq!(json["daemon"]["model"]["loaded"], false);
    assert!(
        json["warnings"][0]
            .as_str()
            .is_some_and(|w| w.contains("model"))
    );

    // Stop, twice: the second finds nothing running and still succeeds.
    let stopped = ot.run(&["daemon", "stop"])?;
    assert!(stopped.status.success(), "{}", text(&stopped));
    assert!(text(&stopped).starts_with("stopped:"), "{}", text(&stopped));
    let stopped = ot.run(&["daemon", "stop"])?;
    assert!(stopped.status.success());
    assert!(text(&stopped).starts_with("not running"));
    assert_eq!(ot.run(&["daemon", "status"])?.status.code(), Some(3));
    Ok(())
}
