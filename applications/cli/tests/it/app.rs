//! `ot app`: the link it opens for a folder, with a stand-in for `open`.

use anyhow::ensure;

use crate::bins;
use crate::loop_cmd::Daemon;

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_registered_folder_opens_a_new_thread_and_another_names_repo_add() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::process::Output;

    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path(), 20).await?;
    let opened = dir.path().join("opened");
    let fake = dir.path().join("fake-open");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", opened.display()),
    )?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;

    let repo = dir.path().join("Some Repo");
    let stranger = dir.path().join("stranger");
    std::fs::create_dir_all(repo.join("src"))?;
    std::fs::create_dir(&stranger)?;
    for folder in [&repo, &stranger] {
        let init = tokio::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(folder)
            .status()
            .await?;
        ensure!(init.success(), "git init");
    }

    let ot = async |args: &[&str], folder: &Path| -> anyhow::Result<Output> {
        Ok(tokio::process::Command::new(bins::ot()?)
            .args(args)
            .arg(folder)
            .env("HOME", dir.path())
            .env("OTD_SOCKET", &daemon.socket)
            .env_remove("OTD_DB")
            .env("OT_CALL_TIMEOUT_MS", "60000")
            .env("OT_OPEN_BIN", &fake)
            .output()
            .await?)
    };

    let refused = ot(&["app"], &stranger).await?;
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("ot repo add"), "{error}");
    assert!(!opened.exists(), "nothing is opened for an unknown folder");

    let init = ot(&["repo", "add"], &repo).await?;
    ensure!(init.status.success(), "ot repo add: {init:?}");
    let shown = ot(&["app"], &repo.join("src")).await?;
    ensure!(shown.status.success(), "ot app: {shown:?}");
    assert_eq!(
        std::fs::read_to_string(&opened)?,
        "-b ai.openthrottle.apex.dioxus openthrottle://new?repo=Some+Repo\n"
    );
    Ok(())
}
