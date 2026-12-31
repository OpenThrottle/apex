//! Keeping default branches up to date (OT plan 01a2bf4f, decision 15): the automatic pass and
//! `repository.pullNow` through a service with its worker running, on real git repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ot_api::domain::{
    AutomationRunId, AutomationRunStatus, AutomationRunTrigger, ChatAccess, CheckoutKind, NewChat,
    NewChatTurn, NewCheckout, NewProject, NewRepository, ProjectId, RepositoryId, SettingKey,
    SettingsScope, TurnStatus, UnixMillis,
};
use ot_api::{OtApiServer as _, PullOutcome, PullResult, RepositoryPullStatus};
use ot_service::{Config, Service, stop_worker};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;

/// How long a test waits for something that is bound to happen. It only bounds a real failure, so it
/// is far longer than a loaded machine needs.
const PATIENCE: Duration = Duration::from_secs(2 * 60);

/// A fetch timeout that cannot fire during a test: longer than nextest lets one run.
const NEVER: Duration = Duration::from_secs(10 * 60);

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// A remote, the registered checkout that follows it, and a clone upstream work comes from.
struct Repo {
    id: RepositoryId,
    mine: PathBuf,
    theirs: PathBuf,
}

impl Repo {
    fn publish(&self, file: &str) -> anyhow::Result<String> {
        std::fs::write(self.theirs.join(file), file)?;
        git(&self.theirs, &["add", "--", file])?;
        git(&self.theirs, &["commit", "-q", "-m", file])?;
        git(&self.theirs, &["push", "-q", "origin", "main"])?;
        git(&self.theirs, &["rev-parse", "HEAD"])
    }

    fn head(&self) -> anyhow::Result<String> {
        git(&self.mine, &["rev-parse", "HEAD"])
    }
}

async fn repo(service: &Service, root: &Path, name: &str) -> anyhow::Result<Repo> {
    let base = root.join(name);
    let (origin, mine, theirs) = (base.join("origin"), base.join("mine"), base.join("theirs"));
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    let url = origin.display().to_string();
    git(&base, &["clone", "-q", &url, "theirs"])?;
    git(&theirs, &["checkout", "-q", "-B", "main"])?;
    git(&theirs, &["commit", "-q", "--allow-empty", "-m", "first"])?;
    git(&theirs, &["push", "-q", "-u", "origin", "main"])?;
    git(&base, &["clone", "-q", &url, "mine"])?;
    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: name.to_owned(),
            remote_url: Some(format!("https://example.com/t/{name}.git")),
            default_branch: Some("main".to_owned()),
        })
        .await?;
    service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: mine.display().to_string(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(Repo {
        id: repository.id,
        mine,
        theirs,
    })
}

fn config(dir: &Path) -> Config {
    Config {
        model_dir: dir.join("no-model"),
        run_scheduler: false,
        pull_first: Duration::from_millis(50),
        pull_every: Duration::from_millis(400),
        ..Config::default()
    }
}

async fn wait_for(
    service: &Service,
    id: RepositoryId,
    what: &str,
    wanted: impl Fn(&RepositoryPullStatus) -> bool,
) -> anyhow::Result<RepositoryPullStatus> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = service.repository_pull_status(id).await?;
        if wanted(&status) {
            return Ok(status);
        }
        anyhow::ensure!(Instant::now() < deadline, "{what}: {status:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Press Pull now and wait for its result.
async fn pulled(service: &Service, id: RepositoryId) -> anyhow::Result<PullResult> {
    let before = service.repository_pull_status(id).await?.last;
    service.repository_pull_now(id).await?;
    let status = wait_for(service, id, "no result", |status| {
        !status.running && status.last.is_some() && status.last != before
    })
    .await?;
    status.last.ok_or_else(|| anyhow::anyhow!("no result"))
}

async fn auto_pull(service: &Service, scope: SettingsScope, on: bool) -> anyhow::Result<()> {
    service
        .settings_set(scope, SettingKey::SourceControlAutoPull, json!(on))
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_setting_keeps_a_clean_checkout_up_to_date() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = Service::open(&dir.path().join("otd.db"), config(dir.path())).await?;
    let on = repo(&service, dir.path(), "on").await?;
    let off = repo(&service, dir.path(), "off").await?;
    let archived = repo(&service, dir.path(), "archived").await?;
    service.store().archive_repository(archived.id).await?;
    for repo in [&on, &off, &archived] {
        repo.publish("a")?;
    }
    let (stop, shutdown) = watch::channel(false);
    let worker = service.spawn_worker(shutdown).await?;

    // Off by default: several passes go by and nothing is pulled.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let status = service.repository_pull_status(on.id).await?;
    assert_eq!((status.automatic, status.last), (false, None));

    // On for all, off again for one repository.
    auto_pull(&service, SettingsScope::Repository(off.id), false).await?;
    auto_pull(&service, SettingsScope::Global, true).await?;
    let updated = |status: &RepositoryPullStatus| {
        status
            .last
            .as_ref()
            .map(|last| (last.outcome, last.commits))
            == Some((PullOutcome::Updated, 1))
    };
    // A later pass may have said "up to date" already, so the commit itself is the proof.
    let tip = git(&on.theirs, &["rev-parse", "HEAD"])?;
    wait_for(&service, on.id, "never pulled", |status| {
        updated(status) || on.head().is_ok_and(|head| head == tip)
    })
    .await?;
    let tip = on.publish("b")?;
    wait_for(&service, on.id, "not pulled again", |_| {
        on.head().is_ok_and(|head| head == tip)
    })
    .await?;
    assert!(!off.mine.join("a").exists());
    assert!(!archived.mine.join("a").exists());
    assert_eq!(service.repository_pull_status(off.id).await?.last, None);

    stop.send(true)?;
    stop_worker(worker).await?;
    Ok(())
}

#[tokio::test]
async fn the_setting_follows_the_repository_its_project_and_all_of_them() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = Service::open(&dir.path().join("otd.db"), config(dir.path())).await?;
    let repo = repo(&service, dir.path(), "one").await?;
    let project: ProjectId = service
        .store()
        .create_project(NewProject {
            name: "p".to_owned(),
            ..Default::default()
        })
        .await?
        .project
        .id;
    service.store().link_repository(project, repo.id).await?;
    let automatic = async || -> anyhow::Result<bool> {
        Ok(service.repository_pull_status(repo.id).await?.automatic)
    };
    assert!(!automatic().await?);
    auto_pull(&service, SettingsScope::Global, true).await?;
    assert!(automatic().await?);
    auto_pull(&service, SettingsScope::Project(project), false).await?;
    assert!(!automatic().await?);
    auto_pull(&service, SettingsScope::Repository(repo.id), true).await?;
    assert!(automatic().await?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skip_says_why_and_pull_now_follows_the_same_rules() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = Service::open(&dir.path().join("otd.db"), config(dir.path())).await?;
    let repo = repo(&service, dir.path(), "one").await?;
    let head = repo.head()?;
    repo.publish("a")?;

    std::fs::write(repo.mine.join("notes.txt"), "mine")?;
    let result = pulled(&service, repo.id).await?;
    assert_eq!(result.outcome, PullOutcome::Skipped);
    assert_eq!(result.reason.as_deref(), Some("untracked files"));
    std::fs::remove_file(repo.mine.join("notes.txt"))?;

    // A turn waiting to run in it counts as work in it.
    let checkout = service.store().list_checkouts(Some(repo.id)).await?[0].id;
    let chat = service
        .store()
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![checkout],
        })
        .await?;
    let turn = service
        .store()
        .append_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![checkout],
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?
        .id;
    service.store().start_chat_turn(turn).await?;
    let result = pulled(&service, repo.id).await?;
    assert_eq!(result.reason.as_deref(), Some("a thread is working in it"));
    service
        .store()
        .finish_chat_turn(turn, TurnStatus::Completed, None, None)
        .await?;

    // So does an automation command, which has no thread.
    let new = serde_json::from_value(json!({
        "name": "Build",
        "action": {"kind": "command", "command": "make"},
        "workspace": {"kind": "checkout", "repositoryId": repo.id, "checkoutId": checkout},
        "spec": {"kind": "interval", "every": 30, "unit": "minutes"},
        "timezone": "UTC",
        "enabled": true,
    }))?;
    let now = UnixMillis::now();
    let automation = service.store().create_automation(new, now).await?;
    let run = AutomationRunId::new_v7();
    let trigger = AutomationRunTrigger::RunNow;
    service
        .store()
        .fire_command(automation.id, run, trigger, now, now)
        .await?;
    let result = pulled(&service, repo.id).await?;
    assert_eq!(
        result.reason.as_deref(),
        Some("an automation command is running in it")
    );
    let end = ot_store::CommandEnd {
        status: AutomationRunStatus::Completed,
        exit_code: Some(0),
        outcome: None,
    };
    service.store().settle_command_run(run, &end, now).await?;
    assert_eq!(repo.head()?, head, "nothing moved so far");

    service.store().archive_repository(repo.id).await?;
    let result = pulled(&service, repo.id).await?;
    assert_eq!(result.reason.as_deref(), Some("the repository is archived"));
    service.store().unarchive_repository(repo.id).await?;

    let result = pulled(&service, repo.id).await?;
    assert_eq!((result.outcome, result.commits), (PullOutcome::Updated, 1));
    assert!(repo.mine.join("a").exists());

    std::fs::rename(&repo.mine, repo.mine.with_extension("moved"))?;
    let result = pulled(&service, repo.id).await?;
    assert_eq!(result.reason.as_deref(), Some("its folder is missing"));
    assert!(
        service
            .repository_pull_now(RepositoryId::new_v7())
            .await
            .is_err()
    );
    Ok(())
}

/// Point the repository at a remote that takes the connection and never answers, for as long as the
/// listener, and any connection accepted from it, lives.
async fn hang(repo: &Repo) -> anyhow::Result<TcpListener> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/repo.git", listener.local_addr()?);
    git(&repo.mine, &["remote", "set-url", "origin", &url])?;
    Ok(listener)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hung_remote_holds_up_nobody() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // The hung fetch never ends, so the others arrive only if they did not wait for it.
    let config = Config {
        pull_fetch_timeout: NEVER,
        ..config(dir.path())
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    // Named to be first in the pass.
    let hung = repo(&service, dir.path(), "a-hung").await?;
    let fine = repo(&service, dir.path(), "b-fine").await?;
    let also = repo(&service, dir.path(), "c-fine").await?;
    let listener = hang(&hung).await?;
    let tips = [fine.publish("a")?, also.publish("a")?];
    auto_pull(&service, SettingsScope::Global, true).await?;
    let (stop, shutdown) = watch::channel(false);
    let worker = service.spawn_worker(shutdown).await?;

    for (repo, tip) in [&fine, &also].into_iter().zip(&tips) {
        wait_for(&service, repo.id, "held up", |_| {
            repo.head().is_ok_and(|head| head == *tip)
        })
        .await?;
    }
    // Kept open and never answered: the hung fetch has started and cannot end.
    let _connection = tokio::time::timeout(PATIENCE, listener.accept()).await??;
    let status = service.repository_pull_status(hung.id).await?;
    assert_eq!((status.last, status.running), (None, true));

    // Stopping drops the fetch rather than waiting for its timeout.
    stop.send(true)?;
    stop_worker(worker).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hung_remote_is_given_up_on_and_backed_off() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("otd.db");
    // The backoff is twice this, so it outlasts the test.
    let pull_every = Duration::from_secs(60 * 60);
    // Only the hung repository is pulled under the short timeout.
    let short = Config {
        pull_every,
        pull_fetch_timeout: Duration::from_secs(1),
        ..config(dir.path())
    };
    let service = Service::open(&db, short).await?;
    let hung = repo(&service, dir.path(), "a-hung").await?;
    let _listener = hang(&hung).await?;
    auto_pull(&service, SettingsScope::Repository(hung.id), true).await?;
    let (stop, shutdown) = watch::channel(false);
    let worker = service.spawn_worker(shutdown).await?;

    let failed = wait_for(&service, hung.id, "never gave up", |status| {
        status.last.is_some()
    })
    .await?;
    let last = failed
        .last
        .clone()
        .ok_or_else(|| anyhow::anyhow!("no result"))?;
    assert_eq!(last.outcome, PullOutcome::Failed);
    assert_eq!(last.reason.as_deref(), Some("no answer within 1 seconds"));
    assert!(failed.retry_at.is_some_and(|at| at > last.at));
    stop.send(true)?;
    stop_worker(worker).await?;
    drop(service);

    // The backoff is in the database, so a pass after a restart leaves the repository alone and
    // pulls another. Were the hung one tried again, it would now stay running.
    let patient = Config {
        pull_every,
        pull_fetch_timeout: NEVER,
        ..config(dir.path())
    };
    let service = Service::open(&db, patient).await?;
    let fine = repo(&service, dir.path(), "b-fine").await?;
    let tip = fine.publish("a")?;
    auto_pull(&service, SettingsScope::Repository(fine.id), true).await?;
    let (stop, shutdown) = watch::channel(false);
    let worker = service.spawn_worker(shutdown).await?;
    wait_for(&service, fine.id, "not pulled", |_| {
        fine.head().is_ok_and(|head| head == tip)
    })
    .await?;
    let after = service.repository_pull_status(hung.id).await?;
    assert_eq!((after.last, after.running), (Some(last), false));

    stop.send(true)?;
    stop_worker(worker).await?;
    Ok(())
}
