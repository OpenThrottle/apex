//! `ot repo add|list|clone|new|publish`: run through the real `ot` binary against a real `otd` on a scratch socket.

use crate::common;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{Daemon, Timing, report};
use anyhow::ensure;
use ot_client::OtApiClient;
use ot_client::domain::{SettingKey, SettingsScope};
use serde_json::json;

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

/// A repository with one commit, at a canonical path (macOS temp dirs are symlinks).
fn repo(parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir)?;
    let dir = std::fs::canonicalize(&dir)?;
    git(&dir, &["init", "-q", "-b", "main"])?;
    std::fs::write(dir.join("a"), "a")?;
    git(&dir, &["add", "a"])?;
    git(&dir, &["commit", "-q", "-m", "a"])?;
    Ok(dir)
}

/// A git identity for every process the tests spawn.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Test"),
    ("GIT_AUTHOR_EMAIL", "test@example.com"),
    ("GIT_COMMITTER_NAME", "Test"),
    ("GIT_COMMITTER_EMAIL", "test@example.com"),
];

/// A bare repository with one commit at `<parent>/<owner>/<name>.git`; its `file://` URL.
fn bare(parent: &Path, owner: &str, name: &str) -> anyhow::Result<String> {
    let work = repo(parent, &format!("work-{owner}-{name}"))?;
    let bare = parent.join(owner).join(format!("{name}.git"));
    std::fs::create_dir_all(bare.parent().ok_or_else(|| anyhow::anyhow!("no parent"))?)?;
    let out = Command::new("git")
        .args(["clone", "-q", "--bare"])
        .arg(&work)
        .arg(&bare)
        .output()?;
    ensure!(out.status.success(), "{out:?}");
    Ok(format!(
        "file://{}",
        std::fs::canonicalize(&bare)?.display()
    ))
}

/// An empty bare repository where the fake forge's repository `name` lives under `base`.
fn forge_bare(base: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let dir = base.join("fake-user").join(format!("{name}.git"));
    std::fs::create_dir_all(&dir)?;
    let out = Command::new("git")
        .args(["init", "-q", "--bare"])
        .arg(&dir)
        .output()?;
    ensure!(out.status.success(), "{out:?}");
    Ok(dir)
}

struct Fixture {
    otd: Daemon,
    dir: tempfile::TempDir,
    /// The repositories folder `repositories.location` points at.
    repos: PathBuf,
    /// Where the fake forge's SSH clone URLs point.
    forge_ssh: PathBuf,
}

impl Fixture {
    async fn start() -> anyhow::Result<Self> {
        common::bins::ot()?;
        let dir = tempfile::tempdir()?;
        // A git identity the machine does not supply, for `--init`'s commit.
        let config = dir.path().join("gitconfig");
        std::fs::write(
            &config,
            "[user]\n\tname = Test\n\temail = test@example.com\n",
        )?;
        let forge_ssh = dir.path().join("remote-ssh");
        let ssh_url = format!("file://{}", forge_ssh.display());
        let https_url = format!("file://{}", dir.path().join("remote-https").display());
        let mut env: Vec<(&str, &Path)> = vec![
            ("GIT_CONFIG_GLOBAL", config.as_path()),
            ("GIT_CONFIG_NOSYSTEM", Path::new("1")),
            ("OT_FAKE_FORGE_SSH_BASE", Path::new(&ssh_url)),
            ("OT_FAKE_FORGE_HTTPS_BASE", Path::new(&https_url)),
        ];
        env.extend(IDENTITY.iter().map(|(k, v)| (*k, Path::new(*v))));
        let otd = Daemon::start_with_env(dir.path(), FAST, &["--forge", "fake"], &env).await?;
        let repos = dir.path().join("repositories");
        otd.unix()
            .await?
            .settings_set(
                SettingsScope::Global,
                SettingKey::RepositoriesLocation,
                json!(repos.to_string_lossy()),
            )
            .await?;
        Ok(Self {
            otd,
            dir,
            repos,
            forge_ssh,
        })
    }

    /// Run `ot repo <args>` in `cwd` with stdin closed (so never a terminal).
    async fn ot(&self, cwd: &Path, args: &[&str]) -> anyhow::Result<std::process::Output> {
        Ok(tokio::process::Command::new(common::bins::ot()?)
            .arg("repo")
            .args(args)
            .arg("--socket")
            .arg(&self.otd.socket)
            .current_dir(cwd)
            .env_remove("OTD_SOCKET")
            .env_remove("OTD_DB")
            .envs(IDENTITY)
            .stdin(std::process::Stdio::null())
            .output()
            .await?)
    }
}

fn out(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test]
async fn add_registers_the_current_folder_and_list_shows_it() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let project = repo(f.dir.path(), "widgets")?;

    let empty = f.ot(f.dir.path(), &["list"]).await?;
    ensure!(empty.status.success(), "{}", report(&empty));
    ensure!(
        out(&empty).contains("No repositories"),
        "{}",
        report(&empty)
    );

    // No path: the current folder, and a relative path resolves against it too.
    let added = f.ot(&project, &["add"]).await?;
    ensure!(added.status.success(), "{}", report(&added));
    let text = out(&added);
    ensure!(text.contains("widgets"), "{text}");
    ensure!(
        text.contains(&project.to_string_lossy().into_owned()),
        "{text}"
    );
    ensure!(text.contains("no remote"), "{text}");
    let again = f.ot(f.dir.path(), &["add", "widgets"]).await?;
    ensure!(again.status.success(), "{}", report(&again));

    let client = f.otd.unix().await?;
    ensure!(client.repository_list(None).await?.len() == 1);

    let listed = f.ot(f.dir.path(), &["list"]).await?;
    ensure!(listed.status.success(), "{}", report(&listed));
    ensure!(out(&listed).contains("widgets"), "{}", report(&listed));
    ensure!(
        out(&listed).contains(&project.to_string_lossy().into_owned()),
        "{}",
        report(&listed)
    );

    let json = f.ot(f.dir.path(), &["list", "--json"]).await?;
    let parsed: serde_json::Value = serde_json::from_slice(&json.stdout)?;
    ensure!(parsed[0]["name"] == "widgets", "{parsed}");
    Ok(())
}

#[tokio::test]
async fn a_plain_folder_is_refused_until_init_and_yes() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let plain = f.dir.path().join("plain");
    std::fs::create_dir_all(&plain)?;
    let plain = std::fs::canonicalize(&plain)?;
    std::fs::write(plain.join("a.txt"), "a")?;
    std::fs::write(plain.join("b.txt"), "b")?;

    let refused = f.ot(&plain, &["add"]).await?;
    ensure!(!refused.status.success());
    ensure!(err(&refused).contains("2 files"), "{}", report(&refused));
    ensure!(err(&refused).contains("--init"), "{}", report(&refused));
    ensure!(!plain.join(".git").exists());

    // --init without a terminal needs --yes.
    let no_tty = f.ot(&plain, &["add", "--init"]).await?;
    ensure!(!no_tty.status.success());
    ensure!(err(&no_tty).contains("--yes"), "{}", report(&no_tty));
    ensure!(!plain.join(".git").exists());

    let done = f.ot(&plain, &["add", "--init", "--yes"]).await?;
    ensure!(done.status.success(), "{}", report(&done));
    ensure!(plain.join(".git").exists());
    ensure!(out(&done).contains("plain"), "{}", report(&done));
    Ok(())
}

#[tokio::test]
async fn clone_follows_the_job_into_the_default_folder_and_then_reports_already()
-> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let url = bare(f.dir.path(), "acme", "widgets")?;

    let cloned = f.ot(f.dir.path(), &["clone", &url]).await?;
    ensure!(cloned.status.success(), "{}", report(&cloned));
    let folder = std::fs::canonicalize(f.repos.join("acme").join("widgets"))?;
    ensure!(folder.join("a").exists());
    let text = out(&cloned);
    ensure!(text.contains("widgets"), "{text}");
    ensure!(
        text.contains(&folder.to_string_lossy().into_owned()),
        "{text}"
    );
    ensure!(text.contains("acme/widgets"), "{text}");
    // Before anything is made, a person is told which repositories folder it goes to and why.
    let said = err(&cloned);
    ensure!(said.contains("Repositories folder: "), "{said}");
    ensure!(
        said.contains("ot settings set repositories.location <dir>"),
        "{said}"
    );
    ensure!(said.contains("Cloning into "), "{said}");

    let again = f.ot(f.dir.path(), &["clone", &url]).await?;
    ensure!(again.status.success(), "{}", report(&again));
    ensure!(
        out(&again).contains("Already cloned at"),
        "{}",
        report(&again)
    );
    ensure!(out(&again).contains("widgets"), "{}", report(&again));

    let client = f.otd.unix().await?;
    ensure!(client.repository_list(None).await?.len() == 1);
    Ok(())
}

#[tokio::test]
async fn clone_to_a_destination_prints_json() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let url = bare(f.dir.path(), "acme", "gadgets")?;
    let dest = f.dir.path().join("elsewhere");

    let cloned = f
        .ot(
            f.dir.path(),
            &["clone", &url, "--dest", &dest.to_string_lossy(), "--json"],
        )
        .await?;
    ensure!(cloned.status.success(), "{}", report(&cloned));
    let parsed: serde_json::Value = serde_json::from_slice(&cloned.stdout)?;
    ensure!(parsed["repository"]["name"] == "gadgets", "{parsed}");
    ensure!(
        parsed["checkout"]["path"] == std::fs::canonicalize(&dest)?.to_string_lossy().as_ref(),
        "{parsed}"
    );
    ensure!(dest.join("a").exists());
    ensure!(
        !err(&cloned).contains("Repositories folder"),
        "--dest and --json say nothing about the default: {}",
        err(&cloned)
    );
    Ok(())
}

/// A child killed with no output, the way `ot` died under full-workspace load (OT plan 01a241c4),
/// is reported by how it died, never as an empty message.
#[test]
fn a_killed_child_is_reported_by_its_signal() -> anyhow::Result<()> {
    let killed = Command::new("sh").args(["-c", "kill -9 $$"]).output()?;
    let said = report(&killed);
    ensure!(said.starts_with("killed by signal 9"), "{said}");
    ensure!(said.contains("--- stderr\n(empty)"), "{said}");
    Ok(())
}

#[tokio::test]
async fn clone_of_something_that_is_not_a_repository_fails() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let missing = format!("file://{}/nope/missing.git", f.dir.path().display());
    let failed = f.ot(f.dir.path(), &["clone", &missing]).await?;
    ensure!(!failed.status.success());
    ensure!(err(&failed).contains("clone failed"), "{}", report(&failed));
    ensure!(!f.repos.join("nope").join("missing").exists());
    Ok(())
}

#[tokio::test]
async fn new_makes_a_local_project_and_refuses_remote_options_without_remote() -> anyhow::Result<()>
{
    let f = Fixture::start().await?;
    let made = f.ot(f.dir.path(), &["new", "sketch"]).await?;
    ensure!(made.status.success(), "{}", report(&made));
    let folder = f.repos.join("sketch");
    ensure!(folder.join("README.md").exists());
    ensure!(out(&made).contains("sketch"), "{}", report(&made));
    ensure!(out(&made).contains("no remote"), "{}", report(&made));
    let said = err(&made);
    ensure!(said.contains("Repositories folder: "), "{said}");
    ensure!(
        said.contains("Creating ") && said.contains("/sketch"),
        "{said}"
    );

    let refused = f.ot(f.dir.path(), &["new", "other", "--public"]).await?;
    ensure!(!refused.status.success());
    ensure!(err(&refused).contains("--remote"), "{}", report(&refused));
    ensure!(!f.repos.join("other").exists());
    Ok(())
}

#[tokio::test]
async fn new_with_remote_publishes_to_the_fake_forge() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let remote = forge_bare(&f.forge_ssh, "shipped")?;
    let made = f
        .ot(
            f.dir.path(),
            &["new", "shipped", "--remote", "github", "--json"],
        )
        .await?;
    ensure!(made.status.success(), "{}", report(&made));
    let parsed: serde_json::Value = serde_json::from_slice(&made.stdout)?;
    ensure!(
        parsed["published"]["webUrl"] == "https://fake.invalid/fake-user/shipped",
        "{parsed}"
    );
    let head = Command::new("git")
        .arg("-C")
        .arg(&remote)
        .args(["rev-parse", "main"])
        .output()?;
    ensure!(head.status.success(), "{head:?}");

    let text = f
        .ot(f.dir.path(), &["new", "second", "--remote", "github"])
        .await?;
    // No bare repository for it on the forge: the push fails, the local project stays.
    ensure!(!text.status.success());
    let message = err(&text);
    ensure!(message.contains("Publishing failed at push"), "{message}");
    ensure!(message.contains("Done: created the remote"), "{message}");
    ensure!(message.contains("added origin"), "{message}");
    ensure!(
        message.contains("To retry, run `ot repo publish` in"),
        "{message}"
    );
    ensure!(!message.contains("Finished:"), "{message}");
    ensure!(!message.contains("ErrorObject"), "{message}");
    ensure!(f.repos.join("second").join("README.md").exists());
    Ok(())
}

#[tokio::test]
async fn publish_works_from_a_subfolder_and_a_second_publish_is_refused() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let remote = forge_bare(&f.forge_ssh, "local")?;
    let project = repo(f.dir.path(), "local")?;
    let added = f.ot(&project, &["add"]).await?;
    ensure!(added.status.success(), "{}", report(&added));
    let sub = project.join("deep").join("er");
    std::fs::create_dir_all(&sub)?;

    let published = f.ot(&sub, &["publish", "--public"]).await?;
    ensure!(published.status.success(), "{}", report(&published));
    let text = out(&published);
    ensure!(
        text.contains("https://fake.invalid/fake-user/local"),
        "{text}"
    );
    ensure!(text.contains("main"), "{text}");
    ensure!(text.contains("/fake-user/local.git"), "{text}");
    let head = Command::new("git")
        .arg("-C")
        .arg(&remote)
        .args(["rev-parse", "main"])
        .output()?;
    ensure!(head.status.success(), "{head:?}");

    let again = f.ot(&sub, &["publish"]).await?;
    ensure!(!again.status.success());
    ensure!(
        err(&again).to_lowercase().contains("remote"),
        "{}",
        report(&again)
    );
    Ok(())
}

#[tokio::test]
async fn publish_outside_a_registered_repository_is_refused() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let refused = f.ot(f.dir.path(), &["publish"]).await?;
    ensure!(!refused.status.success());
    ensure!(
        err(&refused).contains("ot repo add"),
        "{}",
        report(&refused)
    );
    Ok(())
}

#[tokio::test]
async fn rpc_errors_print_their_message_alone() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let missing = f.dir.path().join("nope");
    let refused = f
        .ot(f.dir.path(), &["add", &missing.to_string_lossy()])
        .await?;
    ensure!(!refused.status.success());
    let message = err(&refused);
    ensure!(!message.contains("ErrorObject"), "{message}");
    ensure!(!message.contains("Caused by"), "{message}");
    ensure!(!message.contains("invalid input:"), "{message}");

    let taken = f.repos.join("taken");
    std::fs::create_dir_all(&taken)?;
    std::fs::write(taken.join("file"), "x")?;
    let refused = f.ot(f.dir.path(), &["new", "taken"]).await?;
    ensure!(!refused.status.success());
    let message = err(&refused);
    ensure!(!message.contains("ErrorObject"), "{message}");
    ensure!(!message.contains("Caused by"), "{message}");

    let project = repo(f.dir.path(), "again")?;
    forge_bare(&f.forge_ssh, "again")?;
    ensure!(f.ot(&project, &["add"]).await?.status.success());
    ensure!(f.ot(&project, &["publish"]).await?.status.success());
    let second = f.ot(&project, &["publish"]).await?;
    ensure!(!second.status.success());
    let message = err(&second);
    ensure!(!message.contains("ErrorObject"), "{message}");
    ensure!(!message.contains("Caused by"), "{message}");
    Ok(())
}

#[tokio::test]
async fn add_from_a_subfolder_says_which_root_it_registered() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let project = repo(f.dir.path(), "rooted")?;
    let sub = project.join("deep");
    std::fs::create_dir_all(&sub)?;
    let added = f.ot(&sub, &["add"]).await?;
    ensure!(added.status.success(), "{}", report(&added));
    let text = out(&added);
    ensure!(
        text.contains(&format!(
            "Registered the repository at {} (contains {})",
            project.display(),
            sub.display()
        )),
        "{text}"
    );
    let plain = f.ot(&project, &["add"]).await?;
    ensure!(
        !out(&plain).contains("Registered the repository at"),
        "{}",
        report(&plain)
    );
    Ok(())
}
