//! `fs.listDirectories` through a real `otd`, on a temporary folder tree.

mod common;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{Daemon, Timing, is_code};
use ot_client::{OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A canonical temp tree (macOS temp dirs are symlinks) holding `data` for the daemon and
/// `tree` to browse.
fn layout(dir: &Path) -> anyhow::Result<(PathBuf, PathBuf)> {
    let dir = std::fs::canonicalize(dir)?;
    let data = dir.join("data");
    let tree = dir.join("tree");
    std::fs::create_dir_all(&data)?;
    std::fs::create_dir_all(&tree)?;
    Ok((data, tree))
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

async fn daemon(data: &Path, home: &Path) -> anyhow::Result<Daemon> {
    Daemon::start_with_env(data, FAST, &[], &[("HOME", home)]).await
}

#[tokio::test]
async fn no_path_starts_at_the_home_folder() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    std::fs::create_dir(tree.join("Documents"))?;
    let otd = daemon(&data, &tree).await?;
    let client = otd.unix().await?;

    let listing = client.fs_list_directories(None).await?;
    assert_eq!(listing.path, path_str(&tree));
    assert_eq!(
        listing.parent.as_deref(),
        tree.parent().map(path_str).as_deref()
    );
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].name, "Documents");
    assert_eq!(listing.entries[0].path, path_str(&tree.join("Documents")));
    assert!(!listing.truncated);
    Ok(())
}

#[tokio::test]
async fn children_are_sorted_flagged_and_directories_only() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    for name in ["beta", "Alpha", ".hidden", "alpha2"] {
        std::fs::create_dir(tree.join(name))?;
    }
    std::fs::write(tree.join("a-file"), "x")?;
    // A symlink to a folder is listed and flagged; a broken one is not.
    std::os::unix::fs::symlink(tree.join("beta"), tree.join("link"))?;
    std::os::unix::fs::symlink(tree.join("gone"), tree.join("broken"))?;
    let otd = daemon(&data, &tree).await?;
    let client = otd.unix().await?;

    let listing = client.fs_list_directories(Some(path_str(&tree))).await?;
    let names: Vec<_> = listing.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, [".hidden", "Alpha", "alpha2", "beta", "link"]);
    let flags: Vec<_> = listing
        .entries
        .iter()
        .map(|e| (e.hidden, e.is_symlink))
        .collect();
    assert_eq!(
        flags,
        [
            (true, false),
            (false, false),
            (false, false),
            (false, false),
            (false, true)
        ]
    );
    assert!(listing.entries.iter().all(|e| e.error.is_none()));
    Ok(())
}

#[tokio::test]
async fn git_folders_and_git_files_are_marked() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    let main = tree.join("main-checkout");
    std::fs::create_dir(&main)?;
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "a"]);
    // A linked worktree has a `.git` file.
    let linked = tree.join("linked");
    git(
        &main,
        &["worktree", "add", "-q", "-b", "feat", &path_str(&linked)],
    );
    assert!(linked.join(".git").is_file());
    std::fs::create_dir(tree.join("plain"))?;
    let otd = daemon(&data, &tree).await?;
    let client = otd.unix().await?;

    let listing = client.fs_list_directories(Some(path_str(&tree))).await?;
    let git_flags: Vec<_> = listing
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.is_git_repository))
        .collect();
    assert_eq!(
        git_flags,
        [("linked", true), ("main-checkout", true), ("plain", false)]
    );
    Ok(())
}

#[tokio::test]
async fn a_registered_checkout_is_marked_with_its_repository() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    let project = tree.join("project");
    std::fs::create_dir(&project)?;
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["commit", "-q", "--allow-empty", "-m", "a"]);
    std::fs::create_dir(tree.join("other"))?;
    let otd = daemon(&data, &tree).await?;
    let client = otd.unix().await?;

    let before = client.fs_list_directories(Some(path_str(&tree))).await?;
    assert!(
        before
            .entries
            .iter()
            .all(|e| e.registered_repository_id.is_none())
    );

    let added = client
        .repository_add_folder(path_str(&project), None)
        .await?;
    let after = client.fs_list_directories(Some(path_str(&tree))).await?;
    let marks: Vec<_> = after
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.registered_repository_id))
        .collect();
    assert_eq!(
        marks,
        [("other", None), ("project", Some(added.repository.id))]
    );
    Ok(())
}

#[tokio::test]
async fn an_unreadable_child_is_an_error_entry_not_a_failure() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    std::fs::create_dir(tree.join("open"))?;
    let locked = tree.join("locked");
    std::fs::create_dir(&locked)?;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))?;
    // root reads anything: nothing to test.
    let skip = std::fs::read_dir(&locked).is_ok();
    let result = async {
        if skip {
            return Ok(());
        }
        let otd = daemon(&data, &tree).await?;
        let client = otd.unix().await?;
        let listing = client.fs_list_directories(Some(path_str(&tree))).await?;
        assert_eq!(listing.entries.len(), 2);
        assert_eq!(listing.entries[0].name, "locked");
        assert!(listing.entries[0].error.is_some(), "{:?}", listing.entries);
        assert!(!listing.entries[0].is_git_repository);
        assert_eq!(listing.entries[1].name, "open");
        assert!(listing.entries[1].error.is_none());
        // Asking for the locked folder itself is a typed error.
        let direct = client.fs_list_directories(Some(path_str(&locked))).await;
        assert!(is_code(&direct, codes::INVALID), "{direct:?}");
        anyhow::Ok(())
    }
    .await;
    // Let the temp dir clean up.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))?;
    result
}

#[tokio::test]
async fn a_huge_folder_is_truncated() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    for n in 0..1005 {
        std::fs::create_dir(tree.join(format!("d{n:04}")))?;
    }
    let otd = daemon(&data, &tree).await?;
    let client = otd.unix().await?;

    let listing = client.fs_list_directories(Some(path_str(&tree))).await?;
    assert!(listing.truncated);
    assert_eq!(listing.entries.len(), 1000);
    assert_eq!(listing.entries[0].name, "d0000");
    assert_eq!(listing.entries[999].name, "d0999");
    Ok(())
}

#[tokio::test]
async fn a_bad_path_is_invalid() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    std::fs::write(tree.join("file"), "x")?;
    let otd = daemon(&data, &tree).await?;
    let client = otd.unix().await?;

    for bad in [
        path_str(&tree.join("missing")),
        path_str(&tree.join("file")),
        "relative/folder".to_owned(),
    ] {
        let result = client.fs_list_directories(Some(bad.clone())).await;
        assert!(is_code(&result, codes::INVALID), "{bad}: {result:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_paired_phone_can_browse() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (data, tree) = layout(dir.path())?;
    std::fs::create_dir(tree.join("Code"))?;
    let otd = daemon(&data, &tree).await?;
    let phone = otd.tcp().await?;

    let listing = phone.fs_list_directories(None).await?;
    assert_eq!(listing.path, path_str(&tree));
    assert_eq!(listing.entries[0].name, "Code");
    Ok(())
}
