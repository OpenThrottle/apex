//! `repository.addFolder` through a real `otd`, on temporary git repositories.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository};
use ot_client::{ClientError, Conflict, OtApiClient, codes};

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

fn conflict<T: std::fmt::Debug>(result: &Result<T, ClientError>) -> Option<Conflict> {
    match result {
        Err(ClientError::Call(err)) => Conflict::from_error(err),
        _ => None,
    }
}

#[tokio::test]
async fn a_folder_without_a_remote_registers_once_by_its_path() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = repo(dir.path(), "plain", None);

    let added = client
        .repository_add_folder(path_str(&project), None)
        .await?;
    assert_eq!(added.repository.name, "plain");
    assert_eq!(added.repository.remote_url, None);
    assert_eq!(added.repository.default_branch.as_deref(), Some("main"));
    assert_eq!(added.checkout.kind, CheckoutKind::Primary);
    assert_eq!(added.checkout.path, path_str(&project));
    assert_eq!(added.checkout.branch.as_deref(), Some("main"));

    let again = client
        .repository_add_folder(path_str(&project), Some(false))
        .await?;
    assert_eq!(again, added);
    assert_eq!(client.repository_list(None).await?.len(), 1);
    assert_eq!(client.checkout_list(None).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_local_path_origin_registers_with_no_remote_and_says_why() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let absolute = path_str(&dir.path().join("abs/path"));
    for (name, origin) in [("relative", "../other"), ("absolute", absolute.as_str())] {
        let project = repo(dir.path(), name, Some(origin));

        let added = client
            .repository_add_folder(path_str(&project), None)
            .await?;
        assert_eq!(added.repository.name, name);
        assert_eq!(added.repository.remote_url, None);
        assert_eq!(added.local_origin.as_deref(), Some(origin));
        assert_eq!(added.checkout.path, path_str(&project));

        let again = client
            .repository_add_folder(path_str(&project), None)
            .await?;
        assert_eq!(again.repository.id, added.repository.id);
    }
    assert_eq!(client.repository_list(None).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_subfolder_resolves_to_its_toplevel() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = repo(dir.path(), "app", None);
    let sub = project.join("src/deep");
    std::fs::create_dir_all(&sub)?;

    let added = client.repository_add_folder(path_str(&sub), None).await?;
    assert_eq!(added.checkout.path, path_str(&project));
    assert_eq!(client.checkout_list(None).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_worktree_resolves_to_its_main_checkout() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let project = repo(dir.path(), "main-checkout", None);
    let wt = dir.path().join("linked");
    git(
        &project,
        &["worktree", "add", "-q", "-b", "feat", &path_str(&wt)],
    );

    let added = client.repository_add_folder(path_str(&wt), None).await?;
    assert_eq!(added.checkout.path, path_str(&project));
    assert_eq!(added.checkout.kind, CheckoutKind::Primary);
    assert_eq!(added.checkout.branch.as_deref(), Some("main"));
    assert_eq!(client.checkout_list(None).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_remote_that_matches_an_existing_repository_joins_it_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let existing = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("https://github.com/org/app".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let first = repo(dir.path(), "one", Some("git@github.com:org/app.git"));
    let second = repo(dir.path(), "two", Some("https://github.com/org/app.git"));

    let one = client.repository_add_folder(path_str(&first), None).await?;
    assert_eq!(one.repository.id, existing.id);
    assert_eq!(one.repository.default_branch.as_deref(), Some("main"));
    assert_eq!(one.checkout.kind, CheckoutKind::Primary);
    // A repository has one primary checkout: a second clone of it joins as a clone.
    let two = client
        .repository_add_folder(path_str(&second), None)
        .await?;
    assert_eq!(two.repository.id, existing.id);
    assert_eq!(two.checkout.kind, CheckoutKind::Clone);
    assert_eq!(two.checkout.path, path_str(&second));
    // Adding it again changes nothing.
    let again = client
        .repository_add_folder(path_str(&second), None)
        .await?;
    assert_eq!(again.checkout.id, two.checkout.id);
    assert_eq!(client.repository_list(None).await?.len(), 1);
    let mut kinds: Vec<_> = client
        .checkout_list(Some(existing.id))
        .await?
        .into_iter()
        .map(|c| (c.path, c.kind))
        .collect();
    kinds.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        kinds,
        [
            (one.checkout.path.clone(), CheckoutKind::Primary),
            (two.checkout.path.clone(), CheckoutKind::Clone),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_missing_path_and_a_path_owned_by_another_repository_are_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;

    let missing = client
        .repository_add_folder(path_str(&dir.path().join("nope")), None)
        .await;
    assert!(is_code(&missing, codes::INVALID), "{missing:?}");
    let relative = client
        .repository_add_folder("relative/path".to_owned(), None)
        .await;
    assert!(is_code(&relative, codes::INVALID), "{relative:?}");

    let project = repo(dir.path(), "owned", Some("https://github.com/org/mine.git"));
    let other = client
        .repository_register(NewRepository {
            name: "other".to_owned(),
            remote_url: Some("https://github.com/org/other".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: other.id,
            kind: CheckoutKind::Primary,
            path: path_str(&project),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let refused = client.repository_add_folder(path_str(&project), None).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert_eq!(client.repository_list(None).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_folder_that_is_not_a_repository_says_so_with_its_file_count() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let plain = dir.path().join("notes");
    std::fs::create_dir_all(plain.join("sub"))?;
    std::fs::write(plain.join("a.txt"), "a")?;
    std::fs::write(plain.join("sub/b.txt"), "b")?;
    let plain = ot_platform::files::canonicalize(plain)?;

    let result = client.repository_add_folder(path_str(&plain), None).await;
    assert!(is_code(&result, codes::NOT_A_REPOSITORY), "{result:?}");
    assert_eq!(
        conflict(&result),
        Some(Conflict::NotARepository {
            path: path_str(&plain),
            file_count: 2
        })
    );
    assert!(!plain.join(".git").exists());
    assert!(client.repository_list(None).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn initialising_commits_what_gitignore_allows_on_the_configured_branch() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "[init]\n\tdefaultBranch = trunk\n", true).await?;
    let client = otd.unix().await?;
    let plain = dir.path().join("fresh");
    std::fs::create_dir_all(&plain)?;
    let plain = ot_platform::files::canonicalize(plain)?;
    std::fs::write(plain.join("keep.txt"), "k")?;
    std::fs::write(plain.join("secret.env"), "s")?;
    std::fs::write(plain.join(".gitignore"), "*.env\n")?;

    let added = client
        .repository_add_folder(path_str(&plain), Some(true))
        .await?;
    assert_eq!(added.checkout.path, path_str(&plain));
    assert_eq!(added.checkout.branch.as_deref(), Some("trunk"));
    assert_eq!(added.repository.default_branch.as_deref(), Some("trunk"));
    let tracked = git(&plain, &["ls-files"]);
    let tracked: Vec<&str> = tracked.lines().collect();
    assert_eq!(tracked, [".gitignore", "keep.txt"]);
    assert_eq!(git(&plain, &["rev-list", "--count", "HEAD"]).trim(), "1");
    Ok(())
}

#[tokio::test]
async fn initialising_without_a_gitignore_commits_everything_on_main() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", true).await?;
    let client = otd.unix().await?;
    let plain = dir.path().join("fresh");
    std::fs::create_dir_all(&plain)?;
    let plain = ot_platform::files::canonicalize(plain)?;
    std::fs::write(plain.join("one"), "1")?;
    std::fs::write(plain.join("two"), "2")?;

    let added = client
        .repository_add_folder(path_str(&plain), Some(true))
        .await?;
    assert_eq!(added.checkout.branch.as_deref(), Some("main"));
    assert_eq!(git(&plain, &["ls-files"]).lines().count(), 2);
    Ok(())
}

#[tokio::test]
async fn initialising_without_a_git_identity_is_a_clear_error_and_leaves_the_folder_alone()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = daemon(dir.path(), "", false).await?;
    let client = otd.unix().await?;
    let plain = dir.path().join("fresh");
    std::fs::create_dir_all(&plain)?;
    std::fs::write(plain.join("one"), "1")?;
    let plain = ot_platform::files::canonicalize(plain)?;

    let result = client
        .repository_add_folder(path_str(&plain), Some(true))
        .await;
    match &result {
        Err(ClientError::Call(err)) => {
            assert_eq!(err.code(), codes::INVALID);
            assert!(err.message().contains("identity"), "{}", err.message());
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(!plain.join(".git").exists());
    assert!(client.repository_list(None).await?.is_empty());
    Ok(())
}
