//! `repository.publish` through a real `otd --forge fake`: the fake forge's created repositories
//! point at local bare repositories over `file://`, so the push lands there.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    CheckoutKind, ForgeKind, NewCheckout, NewPlan, NewRepository, PublishStep, PublishedRepository,
};
use ot_client::{Client, ClientError, Conflict, OtApiClient, codes};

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

/// A repository with one commit on `main`, at a canonical path.
fn repo(parent: &Path, name: &str, remote: Option<&str>) -> PathBuf {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let dir = std::fs::canonicalize(&dir).expect("canonical");
    git(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a"), "a").expect("write");
    git(&dir, &["add", "a"]);
    git(&dir, &["commit", "-q", "-m", "a"]);
    if let Some(url) = remote {
        git(&dir, &["remote", "add", "origin", url]);
    }
    dir
}

/// `<base>/fake-user/<name>.git` as an empty bare repository: where the fake forge's repository
/// of that name lives.
fn bare(base: &Path, name: &str) -> PathBuf {
    let dir = base.join("fake-user").join(format!("{name}.git"));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let out = Command::new("git")
        .args(["init", "-q", "--bare"])
        .arg(&dir)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "{out:?}");
    dir
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    /// Where the fake forge's SSH clone URLs point.
    ssh: PathBuf,
    /// Where its HTTPS clone URLs point.
    https: PathBuf,
    daemon: Daemon,
    client: Client,
}

fn file_url(base: &Path) -> String {
    format!("file://{}", base.display())
}

async fn fixture() -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let root = std::fs::canonicalize(dir.path())?;
    let config = root.join("gitconfig");
    std::fs::write(&config, "")?;
    let ssh = root.join("remote-ssh");
    let https = root.join("remote-https");
    let (ssh_url, https_url) = (file_url(&ssh), file_url(&https));
    let daemon = Daemon::start_with_env(
        &root,
        FAST,
        &["--forge", "fake"],
        &[
            ("GIT_CONFIG_GLOBAL", config.as_path()),
            ("GIT_CONFIG_NOSYSTEM", Path::new("1")),
            ("OT_FAKE_FORGE_SSH_BASE", Path::new(&ssh_url)),
            ("OT_FAKE_FORGE_HTTPS_BASE", Path::new(&https_url)),
        ],
    )
    .await?;
    let client = daemon.unix().await?;
    Ok(Fixture {
        _dir: dir,
        root,
        ssh,
        https,
        daemon,
        client,
    })
}

async fn publish(
    client: &Client,
    id: ot_client::domain::RepositoryId,
) -> Result<PublishedRepository, ClientError> {
    client
        .repository_publish(id, ForgeKind::GitHub, None, None, None, None)
        .await
}

fn conflict<T: std::fmt::Debug>(result: &Result<T, ClientError>) -> Option<Conflict> {
    match result {
        Err(ClientError::Call(err)) => Conflict::from_error(err),
        _ => None,
    }
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[tokio::test]
async fn a_local_repository_is_created_pushed_and_registered_with_its_remote() -> anyhow::Result<()>
{
    let f = fixture().await?;
    let bare_repo = bare(&f.ssh, "proj");
    let project = repo(&f.root, "proj", None);
    let added = f
        .client
        .repository_add_folder(path_str(&project), None)
        .await?;
    assert_eq!(added.repository.remote_url, None);

    let published = publish(&f.client, added.repository.id).await?;
    assert_eq!(
        published.steps,
        [
            PublishStep::CreateRemote,
            PublishStep::AddOrigin,
            PublishStep::Push,
            PublishStep::Register
        ]
    );
    assert_eq!(published.repository.id, added.repository.id);
    assert_eq!(published.merged_from, None);
    assert_eq!(published.branch, "main");
    assert_eq!(
        published.web_url.as_deref(),
        Some("https://fake.invalid/fake-user/proj")
    );
    let origin = format!("{}/fake-user/proj.git", file_url(&f.ssh));
    assert_eq!(published.remote_url, origin);
    assert_eq!(
        published.repository.remote_url.as_deref(),
        Some(origin.trim_end_matches(".git"))
    );
    assert_eq!(published.repository.default_branch.as_deref(), Some("main"));
    assert_eq!(published.checkout.id, added.checkout.id);

    // The branch is on the remote, and the local one tracks it.
    assert_eq!(
        git(&bare_repo, &["rev-parse", "main"]),
        git(&project, &["rev-parse", "main"])
    );
    assert_eq!(
        git(&project, &["rev-parse", "--abbrev-ref", "main@{upstream}"]).trim(),
        "origin/main"
    );
    assert_eq!(
        git(&project, &["remote", "get-url", "origin"]).trim(),
        origin
    );
    assert_eq!(
        f.client
            .repository_get(added.repository.id)
            .await?
            .and_then(|repository| repository.remote_url)
            .as_deref(),
        Some(origin.trim_end_matches(".git"))
    );
    Ok(())
}

#[tokio::test]
async fn a_repository_with_a_remote_is_refused() -> anyhow::Result<()> {
    let f = fixture().await?;
    let project = repo(
        &f.root,
        "has-remote",
        Some("https://example.com/o/has-remote.git"),
    );
    let added = f
        .client
        .repository_add_folder(path_str(&project), None)
        .await?;
    assert!(added.repository.remote_url.is_some());
    let refused = publish(&f.client, added.repository.id).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    // Nothing was touched.
    assert_eq!(
        git(&project, &["remote", "get-url", "origin"]).trim(),
        "https://example.com/o/has-remote.git"
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_push_names_the_finished_steps_and_a_retry_completes() -> anyhow::Result<()> {
    let f = fixture().await?;
    let project = repo(&f.root, "retry", None);
    let added = f
        .client
        .repository_add_folder(path_str(&project), None)
        .await?;
    let id = added.repository.id;

    // Neither remote exists yet: the forge "created" it, but nothing can be pushed there.
    let failed = publish(&f.client, id).await;
    assert!(is_code(&failed, codes::PUBLISH_INCOMPLETE), "{failed:?}");
    let Some(Conflict::PublishIncomplete {
        repository_id,
        finished,
        failed: step,
        message,
        web_url,
        remote_url,
    }) = conflict(&failed)
    else {
        anyhow::bail!("expected PublishIncomplete: {failed:?}");
    };
    assert_eq!(repository_id, id);
    assert_eq!(
        finished,
        [PublishStep::CreateRemote, PublishStep::AddOrigin]
    );
    assert_eq!(step, PublishStep::Push);
    assert_eq!(
        web_url.as_deref(),
        Some("https://fake.invalid/fake-user/retry")
    );
    assert!(remote_url.is_some_and(|url| url.ends_with("/fake-user/retry.git")));
    assert!(!message.is_empty());
    let Err(ClientError::Call(call)) = &failed else {
        anyhow::bail!("expected a call error");
    };
    assert!(
        call.message().starts_with(
            "remote created at https://fake.invalid/fake-user/retry, origin added, push failed"
        ),
        "{}",
        call.message()
    );
    // The local state stays: origin is added, and there is still no remote on the repository.
    assert!(git(&project, &["remote"]).contains("origin"));
    assert_eq!(
        f.client.repository_get(id).await?.expect("row").remote_url,
        None
    );

    // The remote appears (a permission fixed, a network back); asking again resumes.
    let bare_repo = bare(&f.ssh, "retry");
    let published = publish(&f.client, id).await?;
    assert_eq!(published.steps, [PublishStep::Push, PublishStep::Register]);
    assert_eq!(
        git(&bare_repo, &["rev-parse", "main"]),
        git(&project, &["rev-parse", "main"])
    );
    assert!(published.repository.remote_url.is_some());
    // A third ask is a repository with a remote: refused.
    assert!(is_code(&publish(&f.client, id).await, codes::INVALID));
    Ok(())
}

#[tokio::test]
async fn an_ssh_push_that_cannot_read_the_remote_falls_back_to_https() -> anyhow::Result<()> {
    let f = fixture().await?;
    // Only the HTTPS side exists.
    let bare_repo = bare(&f.https, "fallback");
    let project = repo(&f.root, "fallback", None);
    let added = f
        .client
        .repository_add_folder(path_str(&project), None)
        .await?;
    let published = publish(&f.client, added.repository.id).await?;
    assert_eq!(published.steps.len(), 4);
    let https = format!("{}/fake-user/fallback.git", file_url(&f.https));
    assert_eq!(published.remote_url, https);
    assert_eq!(
        git(&project, &["remote", "get-url", "origin"]).trim(),
        https
    );
    assert_eq!(
        git(&bare_repo, &["rev-parse", "main"]),
        git(&project, &["rev-parse", "main"])
    );
    Ok(())
}

#[tokio::test]
async fn publishing_onto_a_remote_another_row_has_keeps_that_row() -> anyhow::Result<()> {
    let f = fixture().await?;
    let bare_repo = bare(&f.ssh, "dup");
    let origin = format!("{}/fake-user/dup.git", file_url(&f.ssh));
    // The same remote, registered another way earlier (say, a clone elsewhere).
    let existing = f
        .client
        .repository_register(NewRepository {
            id: None,
            name: "dup".to_owned(),
            remote_url: Some(origin.clone()),
            default_branch: None,
        })
        .await?;
    let project = repo(&f.root, "dup", None);
    let added = f
        .client
        .repository_add_folder(path_str(&project), None)
        .await?;
    assert_ne!(added.repository.id, existing.id);

    let published = publish(&f.client, added.repository.id).await?;
    assert_eq!(
        published.repository.id, existing.id,
        "the row with the remote survives"
    );
    assert_eq!(published.merged_from, Some(added.repository.id));
    assert_eq!(published.repository.default_branch.as_deref(), Some("main"));
    assert_eq!(published.checkout.repository_id, existing.id);
    assert_eq!(published.checkout.id, added.checkout.id);
    assert_eq!(
        git(&bare_repo, &["rev-parse", "main"]),
        git(&project, &["rev-parse", "main"])
    );

    // The checkout moved; the published row is archived, not deleted.
    let checkouts = f.client.checkout_list(Some(existing.id)).await?;
    assert!(
        checkouts
            .iter()
            .any(|checkout| checkout.id == added.checkout.id)
    );
    let old = f
        .client
        .repository_get(added.repository.id)
        .await?
        .expect("kept");
    assert!(old.archived_at.is_some());
    assert_eq!(old.remote_url, None);
    let visible = f.client.repository_list(None).await?;
    assert_eq!(
        visible.iter().map(|r| r.id).collect::<Vec<_>>(),
        [existing.id]
    );
    Ok(())
}

#[tokio::test]
async fn publishing_onto_a_registered_remote_keeps_one_primary_checkout() -> anyhow::Result<()> {
    let f = fixture().await?;
    bare(&f.ssh, "both");
    let origin = format!("{}/fake-user/both.git", file_url(&f.ssh));
    // Repository A has the remote and a primary checkout on disk (a clone made earlier).
    let a = f
        .client
        .repository_register(NewRepository {
            id: None,
            name: "both".to_owned(),
            remote_url: Some(origin.clone()),
            default_branch: Some("main".to_owned()),
        })
        .await?;
    let clone = repo(&f.root, "clone", Some(&origin));
    let a_primary = f
        .client
        .checkout_register(NewCheckout {
            repository_id: a.id,
            kind: CheckoutKind::Primary,
            path: path_str(&clone),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    // Repository B is local-only, with its own primary, and is published to the same remote.
    let local = repo(&f.root, "both", None);
    let b = f
        .client
        .repository_add_folder(path_str(&local), None)
        .await?;

    let published = publish(&f.client, b.repository.id).await?;
    assert_eq!(published.repository.id, a.id, "A survives");
    assert_eq!(published.merged_from, Some(b.repository.id));
    // Both folders are on disk, so A's own primary wins and B's folder stays as a clone.
    assert_eq!(
        published
            .demoted_checkout
            .as_ref()
            .map(|c| (c.id, c.kind, c.repository_id)),
        Some((b.checkout.id, CheckoutKind::Clone, a.id))
    );
    assert_eq!(published.checkout.id, a_primary.id);
    assert!(local.is_dir(), "the demoted folder is untouched");
    let b_row = f
        .client
        .repository_get(b.repository.id)
        .await?
        .expect("kept");
    assert!(b_row.archived_at.is_some(), "B is archived");

    let primaries: Vec<_> = f
        .client
        .checkout_list(Some(a.id))
        .await?
        .into_iter()
        .filter(|checkout| checkout.kind == CheckoutKind::Primary)
        .map(|checkout| checkout.id)
        .collect();
    assert_eq!(primaries, [a_primary.id], "exactly one primary");

    // A plan on A resolves to A, whose one primary is what its runs branch from.
    let plan = f
        .client
        .plan_create(NewPlan {
            title: "Work on both".to_owned(),
            author: "visormatt".to_owned(),
            category: "implementation".to_owned(),
            repository_id: Some(a.id.to_string()),
            ..NewPlan::default()
        })
        .await?;
    let target = f.client.plan_run_target(plan.id).await?;
    assert_eq!(target.repository.id, a.id);
    Ok(())
}

#[tokio::test]
async fn an_agent_cannot_publish() -> anyhow::Result<()> {
    let f = fixture().await?;
    let project = repo(&f.root, "agent", None);
    let added = f
        .client
        .repository_add_folder(path_str(&project), None)
        .await?;
    let agent = ot_client::connect_unix_as_agent(&f.daemon.socket, None).await?;
    let refused = publish(&agent, added.repository.id).await;
    // Not registered for an agent at all: method not found.
    assert!(is_code(&refused, -32601), "{refused:?}");
    assert!(git(&project, &["remote"]).trim().is_empty());
    Ok(())
}
