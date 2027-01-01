//! `ot device …` (OT plan 01a2a1bd): the real `ot` against a real `otd` with made-up devices, from the
//! user's shell, and from an agent's that has no access to devices.

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use anyhow::{Context, ensure};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::bins;

/// The longest a test waits on the daemon or on `ot`. A passing test never pays it.
const PATIENCE: Duration = Duration::from_secs(60);
const IPHONE: &str = "ios:FAKE-IPHONE-17";

struct Daemon {
    dir: tempfile::TempDir,
    _otd: Child,
}

impl Daemon {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut otd = Command::new(bins::otd()?)
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
            .arg("--db")
            .arg(dir.path().join("otd.db"))
            .arg("--socket")
            .arg(dir.path().join("otd.sock"))
            .arg("--model-dir")
            .arg(dir.path().join("no-model"))
            .args(["--secrets", "memory", "--textgen", "off"])
            .args(["--devices", "fake", "--devices-log"])
            .arg(dir.path().join("devices.log"))
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = otd.stdout.take().context("no stdout")?;
        let ready = tokio::time::timeout(PATIENCE, BufReader::new(stdout).lines().next_line())
            .await
            .context("otd did not get ready in time")??
            .context("otd exited before it was ready")?;
        ensure!(ready.starts_with("otd ready"), "unexpected: {ready}");
        Ok(Self { dir, _otd: otd })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    async fn ot(&self, env: &[(&str, &str)], args: &[&str]) -> anyhow::Result<Output> {
        let mut command = Command::new(bins::ot()?);
        command
            .args(["device", "--socket"])
            .arg(self.path("otd.sock"))
            .args(args)
            .current_dir(self.dir.path())
            .env("OT_CALL_TIMEOUT_MS", "30000")
            .env_remove("OTD_DB");
        // This test may run in an agent's shell.
        for name in ["OT_CHAT_ID", "OT_RUN_ID", "OT_DEVICES_GRANT"] {
            command.env_remove(name);
        }
        let child = command
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        tokio::time::timeout(PATIENCE, child.wait_with_output())
            .await
            .context("ot did not finish in time")?
            .context("running ot")
    }

    /// What the command printed; it has to succeed.
    async fn done(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = self.ot(&[], args).await?;
        ensure!(
            out.status.success(),
            "ot device {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn told(&self) -> anyhow::Result<String> {
        Ok(std::fs::read_to_string(self.path("devices.log"))?)
    }
}

fn installable(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dir.join("My.app"))
}

#[tokio::test]
async fn every_verb_reaches_the_device() -> anyhow::Result<()> {
    let daemon = Daemon::start().await?;
    installable(daemon.dir.path())?;

    let list = daemon.done(&["list"]).await?;
    assert!(
        list.contains("ios:FAKE-IPHONE-17\tiPhone 17\t27.3\trunning"),
        "{list}"
    );
    assert!(
        list.contains("avd:Pixel_9") && list.contains("shut down"),
        "{list}"
    );
    let json = daemon.done(&["list", "--json"]).await?;
    assert!(serde_json::from_str::<serde_json::Value>(&json)?["devices"].is_array());

    let pro = "ios:FAKE-IPHONE-17-PRO";
    let opened = daemon.done(&["open", pro]).await?;
    assert!(opened.contains("is ready"), "{opened}");
    daemon.done(&["close", pro, "--shut-down"]).await?;

    for args in [
        &["tap", IPHONE, "0.5", "0.25"][..],
        &[
            "swipe",
            IPHONE,
            "0.5",
            "0.8",
            "0.5",
            "0.2",
            "--duration",
            "60",
        ],
        &["type", IPHONE, "hello there", "--submit"],
        &["press", IPHONE, "home"],
        &["press", IPHONE, "--key", "Backspace"],
        &["rotate", IPHONE, "left"],
        // Relative to where `ot` runs, not `otd`.
        &["install", IPHONE, "My.app"],
        &["launch", IPHONE, "com.example.app"],
        &["close", IPHONE],
    ] {
        assert_eq!(daemon.done(args).await?, "Done.\n", "{args:?}");
    }
    let told = daemon.told()?;
    for line in [
        "FAKE-IPHONE-17-PRO boot",
        "FAKE-IPHONE-17-PRO shutdown",
        if cfg!(windows) { r"\My.app" } else { "/My.app" },
        "FAKE-IPHONE-17 launch com.example.app",
    ] {
        assert!(told.contains(line), "{line}: {told}");
    }

    let seen = daemon.done(&["inspect", IPHONE]).await?;
    assert!(seen.starts_with("App in front: com.example.fake"), "{seen}");
    assert!(seen.contains("Button \"Red\" at 0.159, 0.595"), "{seen}");
    daemon
        .done(&["screenshot", IPHONE, "-o", "shot.img"])
        .await?;
    assert!(std::fs::metadata(daemon.path("shot.img"))?.len() > 100);
    Ok(())
}

#[tokio::test]
async fn what_cannot_be_done_is_said() -> anyhow::Result<()> {
    let daemon = Daemon::start().await?;
    let failed = async |env: &[(&str, &str)], args: &[&str]| {
        let out = daemon.ot(env, args).await?;
        ensure!(!out.status.success(), "ot device {args:?} worked");
        anyhow::Ok(String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let back = failed(&[], &["press", IPHONE, "back"]).await?;
    assert!(
        back.contains("no Back button") || back.contains("back button"),
        "{back}"
    );

    // In an agent's shell the call is the agent's, and this thread has no devices.
    let chat = [("OT_CHAT_ID", "01a2a1bd-0000-7000-8000-000000000000")];
    let refused = failed(&chat, &["list"]).await?;
    assert!(refused.contains("Devices switch"), "{refused}");
    let ended = failed(&[("OT_DEVICES_GRANT", "guess")], &["list"]).await?;
    assert!(ended.contains("is over"), "{ended}");

    // The help says who it is for, and that `ot devices` is something else.
    let help = daemon.done(&["--help"]).await?;
    assert!(
        help.contains("Antigravity, Grok") && help.contains("ot devices"),
        "{help}"
    );
    Ok(())
}
