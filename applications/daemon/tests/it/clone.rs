//! `repository.clone` through a real `otd`, cloning local bare repositories over `file://` into a
//! temporary repositories folder.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    CheckoutKind, CloneEvent, CloneStart, CloneState, CloneStatus, JobId, SettingKey, SettingsScope,
};
use ot_client::{Client, ClientError, OtApiClient, codes};
use serde_json::json;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// Run git with a fixed identity, so the test machine's configuration never matters.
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

/// A bare repository with one commit at `<parent>/<owner>/<name>.git`, and its `file://` URL.
fn bare(parent: &Path, owner: &str, name: &str) -> (PathBuf, String) {
    let work = parent.join(format!("work-{owner}-{name}"));
    std::fs::create_dir_all(&work).expect("mkdir");
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("a"), "a").expect("write");
    git(&work, &["add", "a"]);
    git(&work, &["commit", "-q", "-m", "a"]);
    let bare = parent.join(owner).join(format!("{name}.git"));
    std::fs::create_dir_all(bare.parent().expect("parent")).expect("mkdir");
    let out = Command::new("git")
        .args(["clone", "-q", "--bare"])
        .arg(&work)
        .arg(&bare)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "{out:?}");
    let bare = std::fs::canonicalize(&bare).expect("canonical");
    let url = format!("file://{}", bare.display());
    (bare, url)
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repos: PathBuf,
    daemon: Daemon,
    client: Client,
}

/// An `otd` whose git sees only `config` (and no user or system file), with the repositories
/// location pointed at a folder of the test's own. `ssh` is a stand-in for `ssh`.
async fn fixture(config: &str, ssh: Option<&str>) -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let root = std::fs::canonicalize(dir.path())?;
    let file = root.join("gitconfig");
    std::fs::write(&file, config)?;
    let script = root.join("fake-ssh");
    let mut env: Vec<(&str, &Path)> = vec![
        ("GIT_CONFIG_GLOBAL", file.as_path()),
        ("GIT_CONFIG_NOSYSTEM", Path::new("1")),
    ];
    if let Some(body) = ssh {
        std::fs::write(&script, format!("#!/bin/sh\n{body}\n"))?;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        env.push(("GIT_SSH_COMMAND", script.as_path()));
    }
    let daemon = Daemon::start_with_env(&root, FAST, &[], &env).await?;
    let client = daemon.unix().await?;
    let repos = root.join("repositories");
    client
        .settings_set(
            SettingsScope::Global,
            SettingKey::RepositoriesLocation,
            json!(repos.to_string_lossy()),
        )
        .await?;
    Ok(Fixture {
        _dir: dir,
        root,
        repos,
        daemon,
        client,
    })
}

async fn clone_url(
    client: &Client,
    url: &str,
    destination: Option<&Path>,
) -> Result<CloneStart, ClientError> {
    client
        .repository_clone(
            Some(url.to_owned()),
            None,
            None,
            None,
            None,
            destination.map(|path| path.to_string_lossy().into_owned()),
        )
        .await
}

fn started(start: CloneStart) -> anyhow::Result<(JobId, String)> {
    match start {
        CloneStart::Started {
            job_id,
            destination,
        } => Ok((job_id, destination)),
        other @ CloneStart::Already { .. } => anyhow::bail!("expected a started clone: {other:?}"),
    }
}

/// Poll until the job leaves `Queued`/`Running`.
async fn finished(client: &Client, job_id: JobId) -> anyhow::Result<CloneStatus> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let status = client.repository_clone_status(job_id).await?;
        if status.state.is_finished() {
            return Ok(status);
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "clone did not finish: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_pasted_url_clones_to_the_default_layout_and_registers() -> anyhow::Result<()> {
    let f = fixture("", None).await?;
    let (_, url) = bare(&f.root, "Octo", "Widget");
    let (job_id, destination) = started(clone_url(&f.client, &url, None).await?)?;
    // Followed live: a snapshot first, then events up to the end (the job may have run already).
    let mut events = f.client.repository_subscribe_clone(job_id).await?;
    let first = tokio::time::timeout(Duration::from_secs(10), events.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no snapshot"))??;
    assert!(matches!(first, CloneEvent::Snapshot { .. }), "{first:?}");
    let mut last = first;
    while !matches!(
        &last,
        CloneEvent::Finished { .. } | CloneEvent::Failed { .. } | CloneEvent::Cancelled
    ) {
        if let CloneEvent::Snapshot { status } = &last
            && status.state.is_finished()
        {
            break;
        }
        match tokio::time::timeout(Duration::from_secs(20), events.next()).await? {
            Some(event) => last = event?,
            None => break,
        }
    }

    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Completed, "{status:?}");
    // Owner lowercased, name as given, under the repositories location.
    let want = f.repos.join("octo").join("Widget");
    assert_eq!(destination, want.to_string_lossy());
    assert!(want.join("a").is_file());
    let result = status.result.clone().expect("a result");
    assert_eq!(result.checkout.path, want.to_string_lossy());
    assert_eq!(result.repository.name, "Widget");
    assert_eq!(
        result.repository.remote_url.as_deref(),
        Some(url.trim_end_matches(".git"))
    );
    // Git's progress reached the status.
    assert!(status.phase.is_some(), "{status:?}");
    assert_eq!(status.percent, Some(100));
    assert!(
        status
            .output
            .iter()
            .any(|line| line.starts_with("cloned into")),
        "{status:?}"
    );
    // And the registry has it.
    let repositories = f.client.repository_list(None).await?;
    assert!(repositories.iter().any(|r| r.id == result.repository.id));
    drop(f.daemon);
    Ok(())
}

#[tokio::test]
async fn an_explicit_destination_wins() -> anyhow::Result<()> {
    let f = fixture("", None).await?;
    let (_, url) = bare(&f.root, "octo", "app");
    let elsewhere = f.root.join("elsewhere").join("mine");
    let (job_id, destination) = started(clone_url(&f.client, &url, Some(&elsewhere)).await?)?;
    assert_eq!(destination, elsewhere.to_string_lossy());
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Completed, "{status:?}");
    assert!(elsewhere.join("a").is_file());
    assert!(!f.repos.exists(), "nothing went to the default root");
    assert_eq!(
        status.result.expect("result").checkout.path,
        elsewhere.to_string_lossy()
    );
    Ok(())
}

#[tokio::test]
async fn a_destination_that_is_not_empty_is_refused_and_an_empty_one_is_used() -> anyhow::Result<()>
{
    let f = fixture("", None).await?;
    let (_, url) = bare(&f.root, "octo", "app");
    let full = f.root.join("full");
    std::fs::create_dir_all(&full)?;
    std::fs::write(full.join("keep"), "mine")?;
    let refused = clone_url(&f.client, &url, Some(&full)).await;
    assert!(
        is_code(&refused, codes::INVALID),
        "a non-empty folder is INVALID"
    );
    assert!(full.join("keep").is_file(), "its files are untouched");
    let relative = f
        .client
        .repository_clone(
            Some(url.clone()),
            None,
            None,
            None,
            None,
            Some("rel/path".to_owned()),
        )
        .await;
    assert!(is_code(&relative, codes::INVALID));

    let empty = f.root.join("empty");
    std::fs::create_dir_all(&empty)?;
    let (job_id, _) = started(clone_url(&f.client, &url, Some(&empty)).await?)?;
    assert_eq!(
        finished(&f.client, job_id).await?.state,
        CloneState::Completed
    );
    Ok(())
}

#[tokio::test]
async fn a_registered_repository_with_its_folder_is_not_cloned_again() -> anyhow::Result<()> {
    let f = fixture("", None).await?;
    let (_, url) = bare(&f.root, "octo", "app");
    let (job_id, destination) = started(clone_url(&f.client, &url, None).await?)?;
    let done = finished(&f.client, job_id).await?.result.expect("result");

    // The same remote again, under another spelling of it: with no destination, with an empty
    // one, and with the primary's own folder.
    let spelled = url.trim_end_matches(".git").to_owned();
    let empty = f
        .client
        .repository_clone(
            Some(spelled.clone()),
            None,
            None,
            None,
            None,
            Some("  ".to_owned()),
        )
        .await?;
    let own = clone_url(&f.client, &spelled, Some(Path::new(&destination))).await?;
    for again in [clone_url(&f.client, &spelled, None).await?, empty, own] {
        match again {
            CloneStart::Already { result, path } => {
                assert_eq!(result.repository.id, done.repository.id);
                assert_eq!(result.checkout.id, done.checkout.id);
                assert_eq!(path, destination);
            }
            other @ CloneStart::Started { .. } => anyhow::bail!("expected already: {other:?}"),
        }
    }
    let checkouts = f.client.checkout_list(Some(done.repository.id)).await?;
    assert_eq!(checkouts.len(), 1, "nothing was cloned: {checkouts:?}");
    Ok(())
}

#[tokio::test]
async fn another_explicit_destination_makes_a_second_clone() -> anyhow::Result<()> {
    let f = fixture("", None).await?;
    let (_, url) = bare(&f.root, "octo", "app");
    let (job_id, _) = started(clone_url(&f.client, &url, None).await?)?;
    let done = finished(&f.client, job_id).await?.result.expect("result");

    let second = f.root.join("second").join("app");
    let (job_id, destination) = started(clone_url(&f.client, &url, Some(&second)).await?)?;
    assert_eq!(destination, second.to_string_lossy());
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Completed, "{status:?}");
    let result = status.result.expect("result");
    assert_eq!(result.repository.id, done.repository.id, "same repository");
    assert_ne!(result.checkout.id, done.checkout.id, "a new checkout");
    assert_eq!(result.checkout.kind, CheckoutKind::Clone);
    assert_eq!(result.checkout.path, second.to_string_lossy());
    assert!(second.join("a").is_file());

    let checkouts = f.client.checkout_list(Some(done.repository.id)).await?;
    assert_eq!(checkouts.len(), 2, "{checkouts:?}");
    let primary = checkouts
        .iter()
        .find(|checkout| checkout.kind == CheckoutKind::Primary)
        .expect("a primary");
    assert_eq!(
        primary.id, done.checkout.id,
        "the primary stays the primary"
    );
    Ok(())
}

#[tokio::test]
async fn a_registered_repository_whose_folder_is_gone_is_cloned_and_repointed() -> anyhow::Result<()>
{
    let f = fixture("", None).await?;
    let (_, url) = bare(&f.root, "octo", "app");
    let (job_id, destination) = started(clone_url(&f.client, &url, None).await?)?;
    let done = finished(&f.client, job_id).await?.result.expect("result");
    std::fs::remove_dir_all(&destination)?;

    let moved = f.root.join("moved").join("app");
    let (job_id, _) = started(clone_url(&f.client, &url, Some(&moved)).await?)?;
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Completed, "{status:?}");
    let result = status.result.expect("result");
    assert_eq!(result.repository.id, done.repository.id, "same repository");
    assert_eq!(result.checkout.id, done.checkout.id, "same checkout, moved");
    assert_eq!(result.checkout.path, moved.to_string_lossy());
    let checkouts = f.client.checkout_list(Some(done.repository.id)).await?;
    assert_eq!(checkouts.len(), 1, "{checkouts:?}");
    assert_eq!(checkouts[0].path, moved.to_string_lossy());
    assert!(moved.join("a").is_file());
    Ok(())
}

#[tokio::test]
async fn a_failed_clone_says_why_and_leaves_no_folder() -> anyhow::Result<()> {
    let f = fixture("", None).await?;
    let missing = format!("file://{}/nowhere.git", f.root.display());
    let (job_id, destination) = started(clone_url(&f.client, &missing, None).await?)?;
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Failed, "{status:?}");
    assert!(
        status.error.as_deref().is_some_and(|e| e.contains("fatal")),
        "{status:?}"
    );
    assert!(!Path::new(&destination).exists());
    Ok(())
}

#[tokio::test]
async fn a_failed_clone_removes_the_folders_it_created_but_not_older_ones() -> anyhow::Result<()> {
    let f = fixture("", None).await?;
    let missing = format!("file://{}/nowhere.git", f.root.display());

    let fresh = f.repos.join("newowner").join("name");
    let (job_id, _) = started(clone_url(&f.client, &missing, Some(&fresh)).await?)?;
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Failed, "{status:?}");
    assert!(!f.repos.join("newowner").exists());

    let old = f.repos.join("oldowner");
    std::fs::create_dir_all(&old)?;
    let (job_id, _) = started(clone_url(&f.client, &missing, Some(&old.join("name"))).await?)?;
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Failed, "{status:?}");
    assert!(old.is_dir(), "a folder that existed stays");
    assert!(!old.join("name").exists());
    Ok(())
}

/// An SSH that is refused is retried over HTTPS, once, and says so. Here the HTTPS URL is
/// rewritten (`insteadOf`) to a local bare repository, and `ssh` is a script that is refused.
#[tokio::test]
async fn an_ssh_refusal_is_retried_over_https() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (bare_path, _) = bare(dir.path(), "octo", "app");
    let config = format!(
        "[url \"file://{}\"]\n\tinsteadOf = https://example.test/octo/app.git\n",
        bare_path.display()
    );
    let f = fixture(
        &config,
        Some("echo 'git@example.test: Permission denied (publickey).' >&2; exit 255"),
    )
    .await?;
    let (job_id, destination) =
        started(clone_url(&f.client, "git@example.test:octo/app.git", None).await?)?;
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Completed, "{status:?}");
    assert!(
        status
            .output
            .iter()
            .any(|line| line.contains("retrying once over HTTPS")
                && line.contains("Permission denied (publickey)")),
        "{status:?}"
    );
    assert!(Path::new(&destination).join("a").is_file());
    Ok(())
}

#[tokio::test]
async fn cancelling_a_running_clone_removes_the_partial_folder() -> anyhow::Result<()> {
    // `ssh` that hangs: git has made the folder by then, and is waiting on it.
    let f = fixture("", Some("exec sleep 20")).await?;
    let dest = f.root.join("partial").join("app");
    let (job_id, _) =
        started(clone_url(&f.client, "git@example.test:octo/app.git", Some(&dest)).await?)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !dest.exists() {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "git never started cloning"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let status = f.client.repository_clone_cancel(job_id).await?;
    assert!(!status.state.is_finished() || status.state == CloneState::Cancelled);
    let status = finished(&f.client, job_id).await?;
    assert_eq!(status.state, CloneState::Cancelled, "{status:?}");
    assert!(!dest.exists(), "the partial clone is removed");
    // A job nobody knows is NOT_FOUND.
    let unknown = f.client.repository_clone_status(JobId::new_v7()).await;
    assert!(is_code(&unknown, codes::NOT_FOUND));
    Ok(())
}

#[tokio::test]
async fn the_request_must_name_one_source() -> anyhow::Result<()> {
    let f = fixture("", None).await?;
    let none = f
        .client
        .repository_clone(None, None, None, None, None, None)
        .await;
    assert!(is_code(&none, codes::INVALID));
    let both = f
        .client
        .repository_clone(
            Some("git@example.test:o/r.git".to_owned()),
            None,
            None,
            Some("o".to_owned()),
            Some("r".to_owned()),
            None,
        )
        .await;
    assert!(is_code(&both, codes::INVALID));
    let not_git = f
        .client
        .repository_clone(Some("hello".to_owned()), None, None, None, None, None)
        .await;
    assert!(is_code(&not_git, codes::INVALID));
    Ok(())
}
