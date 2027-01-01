//! `repository.create` through a real `otd --forge fake`: a new project with a README and a first
//! commit, optionally published to the fake forge, whose repositories are local bare ones.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{Daemon, Timing, file_url, is_code};
use ot_client::domain::{ForgeKind, NewProjectRemote, PublishStep, SettingKey, SettingsScope};
use ot_client::{Client, ClientError, Conflict, OtApiClient, codes};
use serde_json::json;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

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
    repos: PathBuf,
    ssh: PathBuf,
    daemon: Daemon,
    client: Client,
}

async fn fixture(identity: bool) -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let config = root.join("gitconfig");
    let user = if identity {
        "[user]\n\tname = Test\n\temail = test@example.com\n"
    } else {
        ""
    };
    std::fs::write(&config, user)?;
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
        ssh,
        daemon,
        client,
    })
}

fn path_str(path: &Path) -> String {
    ot_client::domain::stored_path(path)
}

fn github() -> NewProjectRemote {
    NewProjectRemote {
        kind: ForgeKind::GitHub,
        host: None,
        owner: None,
        private: None,
    }
}

#[tokio::test]
async fn a_new_project_lands_under_the_repositories_root_with_a_readme_and_one_commit()
-> anyhow::Result<()> {
    let f = fixture(true).await?;
    let created = f
        .client
        .repository_create("notes".to_owned(), None, None)
        .await?;
    let dir = f.repos.join("notes");
    assert_eq!(
        created.path,
        path_str(&ot_platform::files::canonicalize(&dir)?)
    );
    assert_eq!(created.checkout.path, created.path);
    assert_eq!(created.published, None);
    assert_eq!(created.repository.name, "notes");
    assert_eq!(created.repository.remote_url, None);
    assert_eq!(std::fs::read_to_string(dir.join("README.md"))?, "# notes\n");
    assert_eq!(git(&dir, &["rev-list", "--count", "HEAD"]).trim(), "1");
    assert_eq!(
        git(&dir, &["log", "-1", "--format=%s"]).trim(),
        "Initial commit"
    );
    assert_eq!(
        git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "main"
    );
    assert_eq!(created.checkout.branch.as_deref(), Some("main"));
    let listed = f.client.repository_list(None).await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.repository.id);
    Ok(())
}

#[tokio::test]
async fn an_explicit_destination_and_an_empty_existing_folder_are_used() -> anyhow::Result<()> {
    let f = fixture(true).await?;
    let elsewhere = f.root.join("deep").join("elsewhere");
    let created = f
        .client
        .repository_create("proj".to_owned(), Some(path_str(&elsewhere)), None)
        .await?;
    assert_eq!(
        created.path,
        path_str(&ot_platform::files::canonicalize(&elsewhere)?)
    );
    assert!(elsewhere.join("README.md").is_file());
    assert!(!f.repos.join("proj").exists());

    let empty = f.root.join("empty");
    std::fs::create_dir_all(&empty)?;
    let created = f
        .client
        .repository_create("again".to_owned(), Some(path_str(&empty)), None)
        .await?;
    assert_eq!(
        created.path,
        path_str(&ot_platform::files::canonicalize(&empty)?)
    );
    assert_eq!(
        std::fs::read_to_string(empty.join("README.md"))?,
        "# again\n"
    );

    let relative = f
        .client
        .repository_create("x".to_owned(), Some("relative/dir".to_owned()), None)
        .await;
    assert!(is_code(&relative, codes::INVALID), "{relative:?}");
    Ok(())
}

#[tokio::test]
async fn a_non_empty_destination_is_refused_and_left_alone() -> anyhow::Result<()> {
    let f = fixture(true).await?;
    let taken = f.root.join("taken");
    std::fs::create_dir_all(&taken)?;
    std::fs::write(taken.join("mine.txt"), "m")?;
    let result = f
        .client
        .repository_create("proj".to_owned(), Some(path_str(&taken)), None)
        .await;
    assert!(is_code(&result, codes::INVALID), "{result:?}");
    assert!(taken.join("mine.txt").is_file());
    assert!(!taken.join(".git").exists());
    assert!(f.client.repository_list(None).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn without_a_git_identity_nothing_is_created() -> anyhow::Result<()> {
    let f = fixture(false).await?;
    // Environments that carry an identity cannot exercise this.
    if ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
    {
        return Ok(());
    }
    let result = f
        .client
        .repository_create("proj".to_owned(), None, None)
        .await;
    match &result {
        Err(ClientError::Call(err)) => {
            assert_eq!(err.code(), codes::INVALID);
            assert!(err.message().contains("identity"), "{}", err.message());
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(!f.repos.exists());
    assert!(f.client.repository_list(None).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_remote_publishes_the_new_project_to_the_forge() -> anyhow::Result<()> {
    let f = fixture(true).await?;
    let bare_repo = bare(&f.ssh, "shipped");
    let created = f
        .client
        .repository_create("shipped".to_owned(), None, Some(github()))
        .await?;
    let published = created.published.expect("published");
    assert_eq!(
        published.steps,
        [
            PublishStep::CreateRemote,
            PublishStep::AddOrigin,
            PublishStep::Push,
            PublishStep::Register
        ]
    );
    let origin = format!("{}/fake-user/shipped.git", file_url(&f.ssh));
    assert_eq!(published.remote_url, origin);
    assert_eq!(
        created.repository.remote_url.as_deref(),
        Some(origin.trim_end_matches(".git"))
    );
    assert_eq!(created.repository.id, published.repository.id);
    assert_eq!(created.path, published.checkout.path);
    let dir = f.repos.join("shipped");
    assert_eq!(
        git(&bare_repo, &["rev-parse", "main"]),
        git(&dir, &["rev-parse", "main"])
    );
    assert_eq!(git(&dir, &["remote", "get-url", "origin"]).trim(), origin);
    assert_eq!(f.client.repository_list(None).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_failed_publish_keeps_the_local_project_and_says_where_it_is() -> anyhow::Result<()> {
    let f = fixture(true).await?;
    // The forge's bare repository does not exist, so the push fails after the remote is made.
    let result = f
        .client
        .repository_create("lonely".to_owned(), None, Some(github()))
        .await;
    assert!(is_code(&result, codes::PUBLISH_INCOMPLETE), "{result:?}");
    let Err(ClientError::Call(err)) = &result else {
        panic!("expected an error, got {result:?}");
    };
    let dir = ot_platform::files::canonicalize(f.repos.join("lonely"))?;
    assert!(err.message().contains(&path_str(&dir)), "{}", err.message());
    let Some(Conflict::PublishIncomplete {
        repository_id,
        failed,
        ..
    }) = Conflict::from_error(err)
    else {
        panic!("expected PublishIncomplete");
    };
    assert_eq!(failed, PublishStep::Push);
    let listed = f.client.repository_list(None).await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, repository_id);
    assert!(dir.join("README.md").is_file());
    Ok(())
}

#[tokio::test]
async fn an_agent_may_create_a_project_but_not_publish_it() -> anyhow::Result<()> {
    let f = fixture(true).await?;
    let agent = ot_client::connect_unix_as_agent(&f.daemon.socket, None).await?;
    let refused = agent
        .repository_create("sneaky".to_owned(), None, Some(github()))
        .await;
    match &refused {
        Err(ClientError::Call(err)) => {
            assert_eq!(err.code(), codes::INVALID);
            assert!(err.message().contains("publish"), "{}", err.message());
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(!f.repos.join("sneaky").exists());
    assert!(f.client.repository_list(None).await?.is_empty());

    let created = agent
        .repository_create("fine".to_owned(), None, None)
        .await?;
    assert!(Path::new(&created.path).join("README.md").is_file());
    assert_eq!(f.client.repository_list(None).await?.len(), 1);
    Ok(())
}
