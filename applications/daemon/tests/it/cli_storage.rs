//! `ot storage usage` and `ot settings set` on how long files are kept (OT plan 01a2bf4f): the real `ot`
//! binary against a real `otd`.

use std::process::Output;
use std::time::{Duration, SystemTime};

use ot_client::domain::ChatId;

use crate::common::{self, Daemon, Timing};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

async fn ot(otd: &Daemon, args: &[&str]) -> anyhow::Result<Output> {
    Ok(tokio::process::Command::new(common::bins::ot()?)
        .args(args)
        .arg("--socket")
        .arg(&otd.socket)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(std::process::Stdio::null())
        .output()
        .await?)
}

#[tokio::test]
async fn keeping_recordings_for_less_long_says_what_it_deletes_before_it_does() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let folder = dir.path().join("chats").join(ChatId::new_v7().to_string());
    let recording = folder.join("recordings/recording-20261101-090000.gif");
    std::fs::create_dir_all(folder.join("recordings"))?;
    std::fs::write(&recording, vec![0; 2_000_000])?;
    let file = std::fs::File::options().write(true).open(&recording)?;
    file.set_modified(SystemTime::now() - Duration::from_secs(31 * 24 * 60 * 60))?;
    drop(file);
    let otd = Daemon::start(dir.path(), FAST).await?;

    let usage = ot(&otd, &["storage", "usage"]).await?;
    let text = String::from_utf8_lossy(&usage.stdout).into_owned();
    assert!(
        text.contains("recordings:   2.0 MB, kept forever"),
        "{text}"
    );
    assert!(text.contains(", kept 7 days"), "{text}");

    let set = ["settings", "set", "captures.retentionDays", "30"];
    let refused = ot(&otd, &set).await?;
    let why = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(!refused.status.success());
    assert!(why.contains("deletes 1 file now (2.0 MB)"), "{why}");
    assert!(recording.exists());

    let done = ot(&otd, &[&set[..], &["--yes"]].concat()).await?;
    assert!(done.status.success(), "{done:?}");
    assert!(!recording.exists());
    otd.kill9().await
}
