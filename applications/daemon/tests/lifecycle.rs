//! The daemon's lifecycle (ADR-12, ADR-21): self-report, graceful stop on `system.shutdown` and
//! SIGTERM, rotating log files, and `ot daemon` / `ot doctor` driving a real `otd`.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use anyhow::{Context, ensure};
use common::{Daemon, Timing};
use ot_client::OtApiClient;
use serde_json::Value;

const TIMING: Timing = Timing {
    lease_ms: 1_000,
    stub_step_ms: 100,
};

async fn exit_status(daemon: &mut Daemon) -> anyhow::Result<std::process::ExitStatus> {
    tokio::time::timeout(Duration::from_secs(20), daemon.child.wait())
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
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert!(
        info.schema_version.is_some_and(|version| version >= 1),
        "{info:?}"
    );
    assert_eq!(info.data_dir, dir.path().display().to_string());
    let logs = dir.path().join("logs");
    assert_eq!(info.log_dir, Some(logs.display().to_string()));
    assert!(!info.model.present && !info.model.loaded, "{info:?}");
    assert!(info.model.idle_drop_ms > 0);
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

#[tokio::test]
async fn old_log_files_are_pruned_to_the_newest_seven() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs)?;
    for day in 1..=12 {
        std::fs::write(logs.join(format!("otd.2026-01-{day:02}.log")), "old\n")?;
    }
    let daemon = Daemon::start(dir.path(), TIMING).await?;
    let mut names: Vec<String> = std::fs::read_dir(&logs)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(names.len() <= 7, "{names:?}");
    assert!(
        !names.contains(&"otd.2026-01-01.log".to_owned()),
        "the oldest went: {names:?}"
    );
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

#[tokio::test]
async fn a_fatal_startup_error_exits_non_zero() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // The "database" is a folder: opening it fails, and launchd should see a failure and retry.
    let db = dir.path().join("db-is-a-dir");
    std::fs::create_dir(&db)?;
    let out = Command::new(env!("CARGO_BIN_EXE_otd"))
        .arg("--db")
        .arg(&db)
        .args(["--model-dir"])
        .arg(dir.path().join("none"))
        .env("RUST_LOG", "warn")
        .output()?;
    assert!(!out.status.success(), "{out:?}");
    Ok(())
}

fn ot_bin() -> anyhow::Result<PathBuf> {
    // Always built (a no-op when fresh): a leftover `ot` from an older checkout would lack the
    // subcommands under test.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = Command::new(cargo)
        .args(["build", "-q", "-p", "ot", "--bin", "ot"])
        .current_dir(root)
        .status()?;
    ensure!(status.success(), "building ot failed");
    Ok(Path::new(env!("CARGO_BIN_EXE_otd")).with_file_name("ot"))
}

/// `ot` pointed at a scratch data folder; stops any daemon it started when dropped.
struct Ot {
    ot: PathBuf,
    dir: tempfile::TempDir,
}

impl Ot {
    fn new() -> anyhow::Result<Self> {
        Ok(Self {
            ot: ot_bin()?,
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
