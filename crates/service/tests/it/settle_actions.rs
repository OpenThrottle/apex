//! What a thread's settling does in its checkouts (plan 01a2bf50): `stopOnSettle` terminals stop,
//! `runOnSettle` actions run once, one at a time, and only where they may.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ot_api::domain::{
    Chat, ChatAccess, ChatBulkAction, ChatId, Checkout, CheckoutKind, NewChat, NewChatTurn,
    NewCheckout, NewProjectAction, NewRepository, ProjectAction, RepositoryId, TurnStatus,
    UnixMillis,
};
use ot_api::{HostNoticeKind, OtApiServer as _, TerminalStatus};
use ot_loop::PullRequestState;
use ot_service::{Config, ForgeChoice, Service};
use ot_store::{SETTLE_SCRIPT_JOB, SettleScript};
use serde_json::json;
use tokio::sync::watch;

const HOUR: Duration = Duration::from_secs(60 * 60);
/// Long enough for a script that should not run to have run.
const QUIET: Duration = Duration::from_millis(400);

struct Fixture {
    dir: tempfile::TempDir,
    service: Service,
    repository: RepositoryId,
    primary: Checkout,
    worktree: Checkout,
    shutdown: watch::Sender<bool>,
}

fn config(dir: &Path) -> Config {
    Config {
        model_dir: dir.join("no-model"),
        worktrees_root: dir.join("worktrees"),
        forge: ForgeChoice::Fake(None),
        run_scheduler: false,
        auto_settle_idle_every: HOUR,
        auto_settle_pr_every: HOUR,
        ..Config::default()
    }
}

async fn checkout(
    service: &Service,
    repository: RepositoryId,
    path: PathBuf,
    managed: bool,
) -> anyhow::Result<Checkout> {
    std::fs::create_dir_all(&path)?;
    Ok(service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository,
            kind: if managed {
                CheckoutKind::Worktree
            } else {
                CheckoutKind::Primary
            },
            path: path.display().to_string(),
            branch: managed.then(|| "ot/thread".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed,
        })
        .await?)
}

impl Fixture {
    /// A repository with a primary checkout and a managed worktree; no worker yet.
    async fn new(tune: impl FnOnce(&mut Config)) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let mut config = config(dir.path());
        tune(&mut config);
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let repository = service
            .store()
            .register_repository(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?
            .id;
        let primary = checkout(&service, repository, dir.path().join("repo"), false).await?;
        let worktree = checkout(&service, repository, dir.path().join("wt/one"), true).await?;
        Ok(Self {
            dir,
            service,
            repository,
            primary,
            worktree,
            shutdown: watch::channel(false).0,
        })
    }

    async fn started() -> anyhow::Result<Self> {
        let fixture = Self::new(|_| {}).await?;
        fixture.work().await?;
        Ok(fixture)
    }

    async fn work(&self) -> anyhow::Result<()> {
        self.service.spawn_worker(self.shutdown.subscribe()).await?;
        Ok(())
    }

    async fn action(&self, name: &str, command: &str, run: bool) -> anyhow::Result<ProjectAction> {
        Ok(self
            .service
            .actions_create(NewProjectAction {
                repository_id: self.repository,
                name: name.to_owned(),
                command: command.to_owned(),
                shortcut: None,
                run_on_settle: run,
                stop_on_settle: !run,
                preview_url: None,
                open_preview: false,
            })
            .await?)
    }

    /// A `runOnSettle` action that adds `name` to the log.
    async fn logs(&self, name: &str) -> anyhow::Result<ProjectAction> {
        let log = self.dir.path().join("log");
        self.action(name, &format!("echo {name} >> '{}'", log.display()), true)
            .await
    }

    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    async fn thread(&self, title: &str, targets: &[&Checkout]) -> anyhow::Result<ChatId> {
        Ok(self
            .service
            .store()
            .create_chat(NewChat {
                id: None,
                title: title.to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: targets.iter().map(|checkout| checkout.id).collect(),
            })
            .await?
            .id)
    }

    /// Start a turn no worker runs, and return how to end it.
    async fn turn(&self, chat: ChatId) -> anyhow::Result<ot_api::domain::ChatTurnId> {
        let store = self.service.store();
        let turn = store
            .append_turn(NewChatTurn {
                chat_id: chat,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        store.start_chat_turn(turn.id).await?;
        Ok(turn.id)
    }

    async fn end(&self, turn: ot_api::domain::ChatTurnId) -> anyhow::Result<()> {
        self.service
            .store()
            .finish_chat_turn(turn, TurnStatus::Completed, Some("done"), None)
            .await?;
        Ok(())
    }

    async fn settle(&self, chat: ChatId) -> anyhow::Result<Chat> {
        Ok(self.service.chat_settle(chat, None).await?)
    }

    /// The log once it holds `lines`, and nothing more a moment later.
    async fn logged(&self, lines: &[&str]) -> anyhow::Result<()> {
        until("the log is complete", || self.log().len() >= lines.len()).await?;
        tokio::time::sleep(QUIET).await;
        assert_eq!(self.log(), lines);
        Ok(())
    }

    fn failures(&self) -> Vec<ot_api::HostNotice> {
        self.service
            .host_notices()
            .into_iter()
            .filter(|notice| notice.kind == HostNoticeKind::SettleScript)
            .collect()
    }

    async fn running(&self) -> anyhow::Result<usize> {
        Ok(self
            .service
            .terminals_list()
            .await?
            .iter()
            .filter(|terminal| terminal.status == TerminalStatus::Running)
            .count())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

async fn until(what: &str, holds: impl Fn() -> bool) -> anyhow::Result<()> {
    for _ in 0..1000 {
        if holds() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("timed out: {what}")
}

#[tokio::test]
async fn settling_by_hand_runs_the_actions_once_in_list_order() -> anyhow::Result<()> {
    let app = Fixture::started().await?;
    app.logs("first").await?;
    app.logs("second").await?;
    app.action("Never", "echo never >> ../../log", false)
        .await?;
    let chat = app.thread("t", &[&app.worktree]).await?;
    app.settle(chat).await?;
    // Settled already: nothing happens again.
    app.settle(chat).await?;
    app.logged(&["first", "second"]).await?;
    assert!(
        app.service.terminals_list().await?.is_empty(),
        "success closes the terminal"
    );
    // Brought back and settled again is another change.
    app.service.chat_unsettle(chat, None).await?;
    app.settle(chat).await?;
    app.logged(&["first", "second", "first", "second"]).await
}

#[tokio::test]
async fn bulk_and_offline_settles_run_the_actions_once() -> anyhow::Result<()> {
    let app = Fixture::started().await?;
    app.logs("ran").await?;
    let other = checkout(
        &app.service,
        app.repository,
        app.dir.path().join("wt/two"),
        true,
    )
    .await?;
    let bulk = app.thread("bulk", &[&app.worktree]).await?;
    let offline = app.thread("offline", &[&other]).await?;
    app.service
        .chat_bulk(vec![bulk], ChatBulkAction::Settle, None, None, None)
        .await?;
    app.logged(&["ran"]).await?;
    let since = Some(UnixMillis::now());
    app.service.chat_settle(offline, since).await?;
    // The repeat of an action whose answer was lost.
    app.service.chat_settle(offline, since).await?;
    app.logged(&["ran", "ran"]).await
}

#[tokio::test]
async fn an_idle_settle_runs_the_actions_once() -> anyhow::Result<()> {
    let app = Fixture::new(|config| {
        config.auto_settle_idle_after = Duration::from_millis(1);
        config.auto_settle_idle_every = Duration::from_millis(50);
    })
    .await?;
    app.logs("ran").await?;
    app.thread("t", &[&app.worktree]).await?;
    app.work().await?;
    app.logged(&["ran"]).await
}

#[tokio::test]
async fn a_merged_pull_request_settle_runs_the_actions_once() -> anyhow::Result<()> {
    let app = Fixture::new(|config| {
        config.auto_settle_pr_every = Duration::from_millis(50);
    })
    .await?;
    app.logs("ran").await?;
    let chat = app.thread("t", &[&app.worktree]).await?;
    app.service
        .store()
        .upsert_chat_pull_request(
            chat,
            app.repository,
            "https://github.com/o/r/pull/7",
            Some(7),
        )
        .await?;
    app.service
        .fake_forge()
        .ok_or_else(|| anyhow::anyhow!("no fake forge"))?
        .set_pull_request_state(7, PullRequestState::Merged);
    app.work().await?;
    app.logged(&["ran"]).await
}

#[tokio::test]
async fn nothing_runs_in_a_primary_checkout_or_beside_another_active_thread() -> anyhow::Result<()>
{
    let app = Fixture::started().await?;
    app.logs("ran").await?;
    let primary = app.thread("primary", &[&app.primary]).await?;
    app.settle(primary).await?;
    let first = app.thread("first", &[&app.worktree]).await?;
    let second = app.thread("second", &[&app.worktree]).await?;
    app.settle(first).await?;
    tokio::time::sleep(QUIET).await;
    assert!(app.log().is_empty(), "the second thread still works there");
    // The last one to leave runs them.
    app.settle(second).await?;
    app.logged(&["ran"]).await
}

#[tokio::test]
async fn a_shared_action_runs_only_as_approved() -> anyhow::Result<()> {
    let app = Fixture::started().await?;
    let file = PathBuf::from(&app.primary.path).join(".openthrottle");
    std::fs::create_dir_all(&file)?;
    let write = |word: &str| {
        let command = format!("echo {word} >> '{}'", app.dir.path().join("log").display());
        let actions = json!([{ "name": "Clean", "command": command, "runOnSettle": true }]);
        std::fs::write(
            file.join("project.json"),
            json!({ "actions": actions }).to_string(),
        )
    };
    let resettle = |chat: ChatId| {
        let service = app.service.clone();
        async move {
            service.chat_unsettle(chat, None).await?;
            service.chat_settle(chat, None).await?;
            tokio::time::sleep(QUIET).await;
            anyhow::Ok(())
        }
    };
    write("one")?;
    let chat = app.thread("t", &[&app.worktree]).await?;
    resettle(chat).await?;
    assert!(app.log().is_empty(), "not approved");
    let shared = app.service.actions_list(app.repository).await?;
    let hash = shared[0].shared.clone().map(|shared| shared.hash);
    app.service
        .actions_approve_shared(app.repository, "Clean".to_owned(), hash.unwrap_or_default())
        .await?;
    resettle(chat).await?;
    app.logged(&["one"]).await?;
    write("two")?;
    resettle(chat).await?;
    app.logged(&["one"]).await
}

#[tokio::test]
async fn a_thread_settled_mid_turn_runs_them_after_it_unless_it_came_back() -> anyhow::Result<()> {
    let app = Fixture::started().await?;
    app.logs("ran").await?;
    let chat = app.thread("t", &[&app.worktree]).await?;
    let turn = app.turn(chat).await?;
    app.settle(chat).await?;
    app.service.chat_unsettle(chat, None).await?;
    app.end(turn).await?;
    tokio::time::sleep(QUIET).await;
    assert!(app.log().is_empty(), "reactivated before the turn ended");

    let turn = app.turn(chat).await?;
    app.settle(chat).await?;
    tokio::time::sleep(QUIET).await;
    assert!(app.log().is_empty(), "the turn is still running");
    app.end(turn).await?;
    app.logged(&["ran"]).await
}

#[tokio::test]
async fn only_the_settled_threads_own_terminals_stop() -> anyhow::Result<()> {
    let app = Fixture::started().await?;
    let mut mine = Vec::new();
    let mut others = Vec::new();
    let chat = app.thread("mine", &[&app.worktree]).await?;
    let other = app.thread("other", &[&app.primary]).await?;
    for (name, from) in [("Dev", Some(chat)), ("Web", Some(other)), ("Db", None)] {
        let action = app.action(name, "sleep 60", false).await?;
        let started = app
            .service
            .actions_run(action.id, app.worktree.id, from)
            .await?;
        if from == Some(chat) {
            mine.push(started.id);
        } else {
            others.push(started.id);
        }
    }
    // One that is not stopped on settle.
    let plain = app.action("Plain", "sleep 60", true).await?;
    let plain = app
        .service
        .actions_run(plain.id, app.primary.id, Some(chat))
        .await?;
    others.push(plain.id);
    app.settle(chat).await?;
    let stopped = || async {
        let list = app.service.terminals_list().await?;
        anyhow::Ok(
            list.into_iter()
                .filter(|t| t.status != TerminalStatus::Running)
                .map(|t| t.id)
                .collect::<Vec<_>>(),
        )
    };
    for _ in 0..500 {
        if !stopped().await?.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(QUIET).await;
    assert_eq!(stopped().await?, mine);
    app.service.stop_terminals().await;
    Ok(())
}

#[tokio::test]
async fn a_stop_waits_until_no_other_active_thread_uses_the_checkout() -> anyhow::Result<()> {
    let app = Fixture::started().await?;
    let dev = app.action("Dev", "sleep 60", false).await?;
    let chat = app.thread("mine", &[&app.primary]).await?;
    let other = app.thread("other", &[&app.primary]).await?;
    app.service
        .actions_run(dev.id, app.primary.id, Some(chat))
        .await?;
    app.settle(chat).await?;
    tokio::time::sleep(QUIET).await;
    assert_eq!(app.running().await?, 1);
    app.settle(other).await?;
    for _ in 0..500 {
        if app.running().await? == 0 {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("it never stopped")
}

#[tokio::test]
async fn two_threads_settled_together_run_one_after_the_other() -> anyhow::Result<()> {
    let app = Fixture::started().await?;
    let log = app.dir.path().join("log");
    let command = format!(
        "echo in >> '{0}'; sleep 0.3; echo out >> '{0}'",
        log.display()
    );
    app.action("Slow", &command, true).await?;
    let two = app.dir.path().join("wt/two");
    let two = checkout(&app.service, app.repository, two, true).await?;
    let a = app.thread("a", &[&app.worktree]).await?;
    let b = app.thread("b", &[&two]).await?;
    app.service
        .chat_bulk(vec![a, b], ChatBulkAction::Settle, None, None, None)
        .await?;
    app.logged(&["in", "out", "in", "out"]).await
}

#[tokio::test]
async fn a_failure_or_a_timeout_keeps_the_terminal_and_raises_one_notice() -> anyhow::Result<()> {
    let app = Fixture::new(|config| {
        config.settle_script_timeout = Duration::from_millis(1500);
    })
    .await?;
    app.work().await?;
    app.action("Broken", "exit 3", true).await?;
    app.action("Endless", "sleep 60", true).await?;
    let chat = app.thread("Tidy up", &[&app.worktree]).await?;
    app.settle(chat).await?;
    until("both failed", || app.failures().len() == 2).await?;
    tokio::time::sleep(QUIET).await;
    let failures = app.failures();
    assert_eq!(failures.len(), 2);
    assert_eq!(failures[0].title, "Broken failed");
    assert!(
        failures[0].text.contains("“Tidy up”") && failures[0].text.contains("exit code 3"),
        "{}",
        failures[0].text
    );
    assert_eq!(failures[1].title, "Endless failed");
    assert!(
        failures[1].text.contains("longer than 1 second"),
        "{}",
        failures[1].text
    );
    assert!(failures.iter().all(|notice| notice.chat_id == Some(chat)));
    let kept = app.service.terminals_list().await?;
    assert_eq!(kept.len(), 2);
    assert_eq!(app.running().await?, 0);
    let after = app.service.store().get_chat(chat).await?;
    assert!(after.is_some_and(|chat| chat.settled_at.is_some()));
    // Dismissing a terminal ends its notice.
    app.service.terminals_dismiss(kept[0].id.clone()).await?;
    app.service.store().set_chat_unread(chat, false).await?;
    until("its notice ended", || app.failures().len() == 1).await
}

#[tokio::test]
async fn a_script_stopped_by_a_shutdown_is_reported_by_the_next_start() -> anyhow::Result<()> {
    let app = Fixture::new(|_| {}).await?;
    let command = "echo x >> ../../runs; sleep 60";
    app.action("Long", command, true).await?;
    let worker = app.service.spawn_worker(app.shutdown.subscribe()).await?;
    let chat = app.thread("t", &[&app.worktree]).await?;
    app.settle(chat).await?;
    let runs = app.dir.path().join("runs");
    until("it runs", || runs.exists()).await?;
    // As the daemon stops: the signal, the terminals, then the worker.
    app.shutdown.send(true)?;
    app.service.stop_terminals().await;
    ot_service::stop_worker(worker).await?;
    assert!(app.failures().is_empty(), "nobody is left to see it");

    let next = Service::open(&app.dir.path().join("otd.db"), config(app.dir.path())).await?;
    let (stop, shutdown) = watch::channel(false);
    next.spawn_worker(shutdown).await?;
    // Only the script's notices: a nearly full disk on this machine raises one of its own.
    let reported = || -> Vec<String> {
        next.host_notices()
            .into_iter()
            .filter(|notice| notice.kind == HostNoticeKind::SettleScript)
            .map(|notice| notice.title)
            .collect()
    };
    until("it is reported", || !reported().is_empty()).await?;
    tokio::time::sleep(QUIET).await;
    let titles = reported();
    assert_eq!(titles, ["Long failed"]);
    assert_eq!(std::fs::read_to_string(&runs)?.lines().count(), 1);
    stop.send(true)?;
    Ok(())
}

/// Both halves of a restart: a settle nobody acted on yet, and a script cut off.
#[tokio::test]
async fn a_restart_runs_what_waited_and_reports_what_it_cut_off() -> anyhow::Result<()> {
    let app = Fixture::new(|_| {}).await?;
    let waiting = app.logs("waited").await?;
    let cut = app.logs("cut").await?;
    let chat = app.thread("t", &[&app.worktree]).await?;
    app.settle(chat).await?;
    let store = app.service.store();
    let due = store.due_settles().await?;
    let scripts = [&cut, &waiting].map(|action| SettleScript {
        checkout_id: app.worktree.id,
        action_id: action.id,
        action_name: action.name.clone(),
    });
    assert!(store.claim_settle(due[0], &scripts).await?);
    assert!(!store.claim_settle(due[0], &scripts).await?, "only once");
    // The daemon died with the first one under way.
    let jobs = ot_jobs::Jobs::new(store.pool().clone(), Duration::from_secs(30));
    let kinds = ot_jobs::KindFilter::Only(vec![SETTLE_SCRIPT_JOB.to_owned()]);
    let lease = jobs
        .claim_kinds("dead", &kinds)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no job"))?;
    store
        .mark_settle_script_started(lease.job.id.into())
        .await?;

    app.work().await?;
    app.logged(&["waited"]).await?;
    let failures = app.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].title, "cut failed");
    assert!(failures[0].text.contains("not run again"));
    Ok(())
}
