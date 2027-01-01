//! `project.addFolder`, `project.importWorkspace`, `project.listFolders` and `project.removeFolder` through a real `otd`, on
//! temporary git repositories.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{Daemon, Timing};
use ot_client::OtApiClient;
use ot_client::domain::{NewProject, PROJECT_FOLDER_CAP, ProjectFolderKind, RefusedFolderReason};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// Run git with a fixed identity, so the test machine's configuration never matters.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A repository with one commit on `main`, in a canonical path (macOS temp dirs are symlinks).
fn repo(parent: &Path, name: &str, remote: Option<&str>) -> PathBuf {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let dir = ot_platform::files::canonicalize(&dir).expect("canonical");
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a"), "a").expect("write");
    git(&dir, &["add", "a"]);
    git(&dir, &["commit", "-q", "-m", "a"]);
    if let Some(url) = remote {
        git(&dir, &["remote", "add", "origin", url]);
    }
    dir
}

/// An `otd` whose git sees no user or system configuration, plus a global file with `config`
/// (and an identity when `identity`).
async fn daemon(dir: &Path, config: &str, identity: bool) -> anyhow::Result<Daemon> {
    let file = dir.join("gitconfig");
    let user = if identity {
        "[user]\n\tname = Test\n\temail = test@example.com\n"
    } else {
        ""
    };
    std::fs::write(&file, format!("{user}{config}"))?;
    Daemon::start_with_env(
        dir,
        FAST,
        &[],
        &[
            ("GIT_CONFIG_GLOBAL", file.as_path()),
            ("GIT_CONFIG_NOSYSTEM", Path::new("1")),
        ],
    )
    .await
}

fn path_str(path: &Path) -> String {
    ot_client::domain::stored_path(path)
}

#[tokio::test]
async fn otd_decides_whether_a_folder_is_external_or_a_root() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let repository = repo(dir.path(), "solo", None);
    let plain = dir.path().join("code");
    std::fs::create_dir_all(plain.join("nested"))?;
    let plain = ot_platform::files::canonicalize(plain)?;

    let external = client
        .project_add_folder(project.id, path_str(&repository))
        .await?;
    assert_eq!(external.kind, ProjectFolderKind::External);
    assert_eq!(external.path, path_str(&repository));
    let root = client
        .project_add_folder(project.id, path_str(&plain))
        .await?;
    assert_eq!(root.kind, ProjectFolderKind::Root);
    // A subfolder of a repository is not itself one.
    let inside = repository.join("src");
    std::fs::create_dir_all(&inside)?;
    let subfolder = client
        .project_add_folder(project.id, path_str(&inside))
        .await?;
    assert_eq!(subfolder.kind, ProjectFolderKind::Root);

    // The external folder's repository is registered and linked to the project; the root's is not.
    let summary = client
        .project_get(project.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("project"))?;
    assert_eq!(summary.repository_ids.len(), 1);
    assert_eq!(client.repository_list(None).await?.len(), 1);
    // `repository.activity` counts the external folder's primary checkout.
    let activity = client.repository_activity().await?;
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0].checkout_count, 1);
    assert_eq!(activity[0].plans.open, 0);
    // Adding it again returns the same folder.
    let again = client
        .project_add_folder(project.id, path_str(&repository))
        .await?;
    assert_eq!(again, external);
    assert_eq!(client.project_list_folders(project.id).await?.len(), 3);

    // Removing the external folder unlinks its repository and leaves the others.
    let summary = client
        .project_remove_folder(project.id, external.id)
        .await?;
    assert!(summary.repository_ids.is_empty());
    let left = client.project_list_folders(project.id).await?;
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|f| !f.missing), "every folder is on disk");
    // A folder deleted from disk lists as missing, and is still listed.
    std::fs::remove_dir_all(&inside)?;
    let after = client.project_list_folders(project.id).await?;
    assert_eq!(after.len(), 2);
    assert_eq!(
        after
            .iter()
            .filter(|f| f.missing)
            .map(|f| f.id)
            .collect::<Vec<_>>(),
        [subfolder.id]
    );
    assert!(
        client
            .project_add_folder(project.id, "/no/such/folder".to_owned())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn a_root_is_scanned_on_add_and_on_rescan() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let code = dir.path().join("code");
    std::fs::create_dir_all(code.join("plain"))?;
    let code = ot_platform::files::canonicalize(code)?;
    repo(&code, "alpha", Some("https://example.com/o/alpha.git"));

    let root = client
        .project_add_folder(project.id, path_str(&code))
        .await?;
    assert_eq!(root.kind, ProjectFolderKind::Root);
    let summary = client
        .project_get(project.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("project"))?;
    assert_eq!(summary.repository_ids.len(), 1, "found on add");

    repo(&code, "beta", Some("https://example.com/o/beta.git"));
    let reports = client.project_rescan_folders(project.id).await?;
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].folder_id, Some(root.id));
    assert_eq!(
        (reports[0].registered, reports[0].linked),
        (1, 1),
        "{reports:?}"
    );
    let summary = client
        .project_get(project.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("project"))?;
    assert_eq!(summary.repository_ids.len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_external_folder_outside_any_root_is_added_by_add_folder() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let code = dir.path().join("code");
    std::fs::create_dir_all(&code)?;
    let code = ot_platform::files::canonicalize(code)?;
    let root = client
        .project_add_folder(project.id, path_str(&code))
        .await?;
    // A sibling of the root, not inside it.
    let sibling = repo(dir.path(), "sibling", None);
    let external = client
        .project_add_folder(project.id, path_str(&sibling))
        .await?;
    assert_eq!(root.kind, ProjectFolderKind::Root);
    assert_eq!(external.kind, ProjectFolderKind::External);
    let summary = client
        .project_get(project.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("project"))?;
    assert_eq!(summary.repository_ids.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_external_folder_whose_origin_is_a_local_path_links_with_no_remote() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let absolute = path_str(&dir.path().join("abs/path"));
    for (name, origin) in [("relative", "../other"), ("absolute", absolute.as_str())] {
        let repository = repo(dir.path(), name, Some(origin));
        let folder = client
            .project_add_folder(project.id, path_str(&repository))
            .await?;
        assert_eq!(folder.kind, ProjectFolderKind::External);
    }
    let summary = client
        .project_get(project.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("project"))?;
    assert_eq!(summary.repository_ids.len(), 2);
    let repositories = client.repository_list(None).await?;
    assert_eq!(repositories.len(), 2);
    assert!(repositories.iter().all(|r| r.remote_url.is_none()));
    Ok(())
}

#[tokio::test]
async fn a_workspace_file_is_imported_and_its_refusals_reported() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws)?;
    let ws = ot_platform::files::canonicalize(ws)?;
    let relative = repo(&ws, "relative", None);
    let absolute = repo(dir.path(), "absolute", None);
    let plain = ws.join("plain");
    std::fs::create_dir_all(&plain)?;
    let file = ws.join("apex.code-workspace");
    std::fs::write(
        &file,
        format!(
            r#"{{
  // folders of the workspace
  "folders": [
    {{ "path": "relative", "name": "Rel" }},
    {{ "path": "{}" }},
    {{ "path": "plain" }},
    {{ "path": "gone" }},
    {{ "uri": "vscode-remote://ssh-remote+box/home/me/x" }}, /* remote */
  ],
  "settings": {{ "editor.tabSize": 2, }},
}}"#,
            path_str(&absolute)
        ),
    )?;

    let import = client
        .project_import_workspace(project.id, path_str(&file))
        .await?;
    let added: Vec<_> = import
        .added
        .iter()
        .map(|f| (f.path.clone(), f.kind))
        .collect();
    assert_eq!(
        added,
        vec![
            (path_str(&relative), ProjectFolderKind::External),
            (path_str(&absolute), ProjectFolderKind::External),
            (
                path_str(&ot_platform::files::canonicalize(&plain)?),
                ProjectFolderKind::Root
            ),
        ]
    );
    let refused: Vec<_> = import.refused.iter().map(|r| r.reason).collect();
    assert_eq!(
        refused,
        vec![
            RefusedFolderReason::Missing,
            RefusedFolderReason::Unsupported
        ]
    );
    assert_eq!(client.project_list_folders(project.id).await?.len(), 3);

    // Importing again changes nothing.
    let again = client
        .project_import_workspace(project.id, path_str(&file))
        .await?;
    assert_eq!(again, import);
    assert_eq!(client.project_list_folders(project.id).await?.len(), 3);

    // A file that is missing, not JSON or without folders is invalid as a whole.
    let empty = ws.join("empty.code-workspace");
    std::fs::write(&empty, "{}")?;
    for bad in [path_str(&empty), path_str(&ws.join("none.code-workspace"))] {
        assert!(
            client
                .project_import_workspace(project.id, bad)
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_import_skips_a_repository_a_root_folder_already_covers() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws)?;
    let ws = ot_platform::files::canonicalize(ws)?;
    let api = repo(&ws, "api", Some("https://example.com/o/api.git"));
    let elsewhere = repo(
        dir.path(),
        "elsewhere",
        Some("https://example.com/o/elsewhere.git"),
    );
    let root = client.project_add_folder(project.id, path_str(&ws)).await?;
    assert_eq!(root.kind, ProjectFolderKind::Root);

    let file = dir.path().join("apex.code-workspace");
    std::fs::write(
        &file,
        format!(
            r#"{{ "folders": [{{ "path": "{}" }}, {{ "path": "{}" }}] }}"#,
            path_str(&api),
            path_str(&elsewhere)
        ),
    )?;
    let import = client
        .project_import_workspace(project.id, path_str(&file))
        .await?;
    let added: Vec<_> = import.added.iter().map(|f| f.path.clone()).collect();
    assert_eq!(added, vec![path_str(&elsewhere)]);
    assert_eq!(import.refused.len(), 1, "{import:?}");
    assert_eq!(import.refused[0].path, path_str(&api));
    assert_eq!(import.refused[0].reason, RefusedFolderReason::CoveredByRoot);
    // The root and the one external folder; the covered repository is linked through the root.
    assert_eq!(client.project_list_folders(project.id).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_import_at_the_folder_cap_reports_the_rest_as_folder_cap() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = client
        .project_create(NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let filler = dir.path().join("filler");
    for n in 0..PROJECT_FOLDER_CAP {
        let one = filler.join(n.to_string());
        std::fs::create_dir_all(&one)?;
        client
            .project_add_folder(
                project.id,
                path_str(&ot_platform::files::canonicalize(one)?),
            )
            .await?;
    }
    let first = repo(dir.path(), "first", None);
    let second = repo(dir.path(), "second", None);
    let file = dir.path().join("cap.code-workspace");
    std::fs::write(
        &file,
        format!(
            r#"{{"folders": [{{"path": "{}"}}, {{"path": "{}"}}, {{"path": "/no/such"}}]}}"#,
            path_str(&first),
            path_str(&second)
        ),
    )?;
    let import = client
        .project_import_workspace(project.id, path_str(&file))
        .await?;
    assert!(import.added.is_empty());
    let refused: Vec<_> = import.refused.iter().map(|r| r.reason).collect();
    assert_eq!(
        refused,
        vec![
            RefusedFolderReason::FolderCap,
            RefusedFolderReason::FolderCap,
            RefusedFolderReason::FolderCap,
        ]
    );
    Ok(())
}
