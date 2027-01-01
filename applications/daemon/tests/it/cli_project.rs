//! `ot project folders …` and `ot thread changes|rewind` (OT plan a2a61f62): the real `ot` binary
//! against a real `otd`.

use crate::common;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common::{Daemon, Timing};
use anyhow::{Context, ensure};
use ot_client::OtApiClient;
use ot_client::domain::NewProject;
use serde_json::Value;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()?;
    ensure!(out.status.success(), "git {args:?}: {out:?}");
    Ok(())
}

fn repo(parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir)?;
    let dir = ot_platform::files::canonicalize(&dir)?;
    git(&dir, &["init", "-q", "-b", "main"])?;
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "a"])?;
    Ok(dir)
}

async fn ot(otd: &Daemon, cwd: &Path, args: &[&str]) -> anyhow::Result<Output> {
    Ok(tokio::process::Command::new(common::bins::ot()?)
        .args(args)
        .arg("--socket")
        .arg(&otd.socket)
        .current_dir(cwd)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(std::process::Stdio::null())
        .output()
        .await?)
}

fn json(output: &Output) -> anyhow::Result<Value> {
    serde_json::from_slice(&output.stdout).with_context(|| format!("not JSON: {output:?}"))
}

#[tokio::test]
async fn folders_are_added_listed_imported_rescanned_and_removed() -> anyhow::Result<()> {
    common::bins::ot()?;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let base = ot_platform::files::canonicalize(dir.path())?;
    let api = repo(&base, "api")?;

    // A relative path is resolved against the cwd; the project is named by its name.
    let added = ot(
        &otd,
        &base,
        &["project", "folders", "add", "apex", "api", "--json"],
    )
    .await?;
    assert!(added.status.success(), "{added:?}");
    let added = json(&added)?;
    assert_eq!(added["path"], ot_client::domain::stored_path(&api));
    assert_eq!(added["kind"], "external");
    let folder = added["id"].as_str().context("no id")?.to_owned();

    let listed = ot(
        &otd,
        &base,
        &["project", "folders", "list", &project.id.to_string()],
    )
    .await?;
    assert!(listed.status.success());
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&folder));

    // An import with refusals still exits 0 and reports them on stderr and in --json.
    std::fs::write(
        base.join("ws.code-workspace"),
        r#"{ "folders": [ { "path": "api" }, { "path": "nope" } ] }"#,
    )?;
    let imported = ot(
        &otd,
        &base,
        &["project", "folders", "import", "apex", "ws.code-workspace"],
    )
    .await?;
    assert!(imported.status.success(), "{imported:?}");
    let stderr = String::from_utf8_lossy(&imported.stderr);
    assert!(stderr.contains("nope: missing"), "{stderr}");
    let imported = ot(
        &otd,
        &base,
        &[
            "project",
            "folders",
            "import",
            "apex",
            "ws.code-workspace",
            "--json",
        ],
    )
    .await?;
    let imported = json(&imported)?;
    assert_eq!(imported["added"].as_array().map(Vec::len), Some(1));
    assert_eq!(imported["refused"][0]["reason"], "missing");

    let rescanned = ot(&otd, &base, &["project", "folders", "rescan", "apex"]).await?;
    assert!(rescanned.status.success(), "{rescanned:?}");

    let removed = ot(
        &otd,
        &base,
        &["project", "folders", "remove", "apex", &folder],
    )
    .await?;
    assert!(removed.status.success(), "{removed:?}");
    assert!(client.project_list_folders(project.id).await?.is_empty());

    let unknown = ot(&otd, &base, &["project", "folders", "list", "nobody"]).await?;
    assert!(!unknown.status.success());
    Ok(())
}

#[tokio::test]
async fn settings_take_a_project_by_name() -> anyhow::Result<()> {
    common::bins::ot()?;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Team".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    let run = async |args: &[&str]| ot(&otd, dir.path(), args).await;
    let key = "sourceControl.remote";

    let set = run(&["settings", "set", "--project", "team", key, "fork"]).await?;
    ensure!(set.status.success(), "{set:?}");
    let text = String::from_utf8(set.stdout)?;
    ensure!(
        text.contains(&format!("set for project {project}")),
        "{text}"
    );
    let list = json(&run(&["settings", "list", "--project", "Team", "--json"]).await?)?;
    let row = list
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["key"] == key))
        .context("the key is not listed")?;
    ensure!(
        row["value"] == "fork" && row["source"] == "project",
        "{row}"
    );
    let refused = run(&[
        "settings",
        "set",
        "--project",
        "Team",
        "forge.kind",
        "gitlab",
    ])
    .await?;
    ensure!(!refused.status.success(), "{refused:?}");
    let error = String::from_utf8(refused.stderr)?;
    ensure!(error.contains("forge.kind"), "{error}");

    let state = json(&run(&["worktree-settings", "--project", "Team", "--json"]).await?)?;
    ensure!(state["scope"]["kind"] == "project", "{state}");
    Ok(())
}
