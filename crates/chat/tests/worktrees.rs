//! A scheduled chat turn in a new worktree, and the cleanup of a schedule's old ones, on
//! temporary git repositories (plan 9be2c046, D5).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDecoder;
use ot_agents::{AgentDriver, CommandSpec, Decoder, DriverCapabilities, Drivers, RunRequest};
use ot_chat::worktrees::{cleanup_schedule_worktrees, create_turn_worktree};
use ot_chat::{ChatConfig, ChatRunner};
use ot_git::Git;
use ot_jobs::{Jobs, Worker, WorkerConfig};
use ot_store::Store;
use ot_store::domain::{
    ChatAccess, ChatTurn, CheckoutId, CheckoutKind, Destination, MisfirePolicy, NewCheckout,
    NewRepository, NewSchedule, RepositoryId, Schedule, ScheduleDraft, ScheduleRunTrigger,
    ScheduleSpec, TurnStatus, UnixMillis, Weekday, Workspace, WorktreeRequest,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Tuesday 2026-12-01 12:00 UTC.
const NOW: i64 = 1_796_126_400_000;

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn commit(dir: &Path, file: &str, message: &str) -> anyhow::Result<()> {
    std::fs::write(dir.join(file), message)?;
    git(dir, &["add", "-A"])?;
    git(dir, &["commit", "-m", message])?;
    Ok(())
}

struct World {
    dir: tempfile::TempDir,
    store: Store,
    git: Git,
    repository: RepositoryId,
    origin: PathBuf,
    primary: PathBuf,
    root: PathBuf,
}

impl World {
    /// A repository with a bare `origin` and a clone as its primary checkout. Without a remote
    /// when `remote` is false.
    async fn new(remote: bool) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let origin = base.join("origin.git");
        let primary = base.join("apex");
        std::fs::create_dir_all(&primary)?;
        git(&primary, &["init", "-q", "-b", "main"])?;
        commit(&primary, "a.txt", "first")?;
        if remote {
            std::fs::create_dir_all(&origin)?;
            git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
            git(
                &primary,
                &["remote", "add", "origin", origin.to_str().context("path")?],
            )?;
            git(&primary, &["push", "-q", "-u", "origin", "main"])?;
        }
        let store = Store::open(&base.join("otd.db")).await?;
        let repository = store
            .register_repository(NewRepository {
                id: None,
                name: "apex".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            root: base.join("worktrees"),
            dir,
            store,
            git: Git::new("git"),
            repository: repository.id,
            origin,
            primary,
        })
    }

    async fn schedule(&self, base_branch: Option<&str>) -> anyhow::Result<Schedule> {
        Ok(self
            .store
            .create_schedule(
                NewSchedule {
                    id: None,
                    draft: ScheduleDraft {
                        name: "Nightly triage".to_owned(),
                        prompt: "look".to_owned(),
                        driver: "claude".to_owned(),
                        model: None,
                        effort: None,
                        access: ChatAccess::FullAccess,
                        destination: Destination::NewChat,
                        workspace: Workspace::NewWorktree {
                            repository_id: self.repository,
                            base_branch: base_branch.map(str::to_owned),
                        },
                        spec: ScheduleSpec::AtTime {
                            time: "09:00".to_owned(),
                            weekdays: Weekday::WEEKDAYS.to_vec(),
                        },
                        timezone: "UTC".to_owned(),
                        misfire: MisfirePolicy::RunOnce,
                        timeout_minutes: 15,
                    },
                    enabled: true,
                    imported_cron: None,
                },
                UnixMillis(NOW),
            )
            .await?)
    }

    /// Fire the schedule `minutes` after `NOW`: the turn and the worktree request it carries.
    async fn fire(
        &self,
        schedule: &Schedule,
        minutes: i64,
    ) -> anyhow::Result<(ChatTurn, WorktreeRequest)> {
        let at = UnixMillis(NOW + minutes * 60_000);
        let fired = self
            .store
            .fire_schedule(schedule.id, ScheduleRunTrigger::RunNow, at, at)
            .await?;
        let request = self
            .store
            .chat_turn_worktree(fired.turn.id)
            .await?
            .context("the turn has no worktree request")?;
        Ok((fired.turn, request))
    }

    async fn make_worktree(
        &self,
        turn: &ChatTurn,
        request: &WorktreeRequest,
    ) -> anyhow::Result<ot_store::domain::Checkout> {
        Ok(create_turn_worktree(
            &self.store,
            &self.git,
            &self.root,
            turn.id,
            request,
            &CancellationToken::new(),
        )
        .await?)
    }
}

#[tokio::test]
async fn a_remote_base_is_fetched_and_the_worktree_registered_everywhere() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    // origin moves on after the clone: only a fetch finds it.
    let other = w.dir.path().canonicalize()?.join("other");
    git(
        w.dir.path(),
        &[
            "clone",
            "-q",
            w.origin.to_str().context("path")?,
            other.to_str().context("path")?,
        ],
    )?;
    commit(&other, "b.txt", "second")?;
    git(&other, &["push", "-q", "origin", "main"])?;
    let new_tip = git(&other, &["rev-parse", "HEAD"])?;
    ensure!(git(&w.primary, &["rev-parse", "origin/main"])? != new_tip);

    let schedule = w.schedule(None).await?;
    let (turn, request) = w.fire(&schedule, 0).await?;
    assert_eq!(request.branch, "schedule/nightly-triage/20261201-1200");
    let checkout = w.make_worktree(&turn, &request).await?;

    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    assert_eq!(checkout.branch.as_deref(), Some(request.branch.as_str()));
    assert!(Path::new(&checkout.path).starts_with(&w.root));
    assert_eq!(
        git(Path::new(&checkout.path), &["rev-parse", "HEAD"])?,
        new_tip
    );
    // The local main was not touched.
    assert_ne!(git(&w.primary, &["rev-parse", "main"])?, new_tip);

    // The turn's targets, its chat and the run snapshot carry the checkout.
    let turn = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    assert_eq!(turn.targets, vec![checkout.id]);
    let chat = w.store.get_chat(turn.chat_id).await?.context("chat")?;
    assert_eq!(chat.targets, vec![checkout.id]);
    let run = w
        .store
        .schedule_run_for_turn(turn.id)
        .await?
        .context("run")?;
    assert_eq!(run.checkout_id, Some(checkout.id));
    assert_eq!(run.checkout_path.as_deref(), Some(checkout.path.as_str()));
    Ok(())
}

#[tokio::test]
async fn a_local_base_branch_is_used_as_is() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    git(&w.primary, &["checkout", "-q", "-b", "develop"])?;
    commit(&w.primary, "d.txt", "develop work")?;
    let develop = git(&w.primary, &["rev-parse", "HEAD"])?;
    git(&w.primary, &["checkout", "-q", "main"])?;

    let schedule = w.schedule(Some("develop")).await?;
    let (turn, request) = w.fire(&schedule, 0).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    assert_eq!(
        git(Path::new(&checkout.path), &["rev-parse", "HEAD"])?,
        develop
    );
    Ok(())
}

#[tokio::test]
async fn no_remote_falls_back_to_the_local_default_and_a_taken_branch_gets_a_suffix()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let schedule = w.schedule(None).await?;
    let (first, request) = w.fire(&schedule, 0).await?;
    let (second, same) = w.fire(&schedule, 0).await?;
    assert_eq!(request.branch, same.branch);

    let one = w.make_worktree(&first, &request).await?;
    let two = w.make_worktree(&second, &same).await?;
    assert_eq!(
        one.branch.as_deref(),
        Some("schedule/nightly-triage/20261201-1200")
    );
    assert_eq!(
        two.branch.as_deref(),
        Some("schedule/nightly-triage/20261201-1200-2")
    );
    assert_ne!(one.path, two.path);
    let main = git(&w.primary, &["rev-parse", "main"])?;
    assert_eq!(git(Path::new(&two.path), &["rev-parse", "HEAD"])?, main);
    Ok(())
}

/// A driver that records the request it was given and then exits without a result.
#[derive(Debug, Default)]
struct Probe {
    requests: Mutex<Vec<RunRequest>>,
    /// Report that it can be asked (permission prompts and questions), as Claude does.
    prompts: bool,
}

impl AgentDriver for Probe {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "claude".to_owned(),
            name: "Probe".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 8,
            target_required: false,
            fork: false,
            permission_prompts: self.prompts,
            native_compact: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        self.requests
            .lock()
            .map_err(|e| e.to_string())?
            .push(request.clone());
        Ok(CommandSpec {
            program: "/usr/bin/true".into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

async fn run_turn(w: &World, probe: &Arc<Probe>, turn: &ChatTurn) -> anyhow::Result<ChatTurn> {
    let jobs = Jobs::new(w.store.pool().clone(), Duration::from_secs(30));
    let runner = ChatRunner::new(
        w.store.clone(),
        Drivers::default().with("claude", probe.clone()),
        ChatConfig {
            cancel_poll: Duration::from_millis(20),
            busy_poll: Duration::from_millis(20),
            worktrees_root: w.root.clone(),
            ..ChatConfig::default()
        },
    );
    let worker = Worker::new(
        jobs,
        Arc::new(runner),
        WorkerConfig {
            idle_poll: Duration::from_millis(20),
            retry_after: Duration::from_millis(50),
        },
    );
    let (shutdown, rx) = watch::channel(false);
    let handle = tokio::spawn(worker.run(rx));
    let deadline = Instant::now() + Duration::from_secs(20);
    let settled = loop {
        let now = w.store.get_chat_turn(turn.id).await?.context("turn gone")?;
        if now.status.is_settled() {
            break now;
        }
        ensure!(Instant::now() < deadline, "turn stuck {}", now.status);
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    shutdown.send(true)?;
    tokio::time::timeout(Duration::from_secs(10), handle).await??;
    Ok(settled)
}

/// A full-access scheduled turn has nobody to answer a question, so even on a driver that can be
/// asked it runs without prompts: the CLI refuses a question instead of waiting on it forever.
#[tokio::test]
async fn a_scheduled_full_access_turn_runs_without_prompts() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let (turn, _) = w.fire(&schedule, 0).await?;
    let probe = Arc::new(Probe {
        prompts: true,
        ..Probe::default()
    });
    run_turn(&w, &probe, &turn).await?;
    let requests = probe.requests.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
    ensure!(requests.len() == 1, "one run: {requests:?}");
    ensure!(
        !requests[0].permission_prompts,
        "a scheduled full-access turn must not prompt"
    );
    Ok(())
}

#[tokio::test]
async fn the_runner_creates_the_worktree_and_runs_the_agent_in_it() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let (turn, _) = w.fire(&schedule, 0).await?;
    let probe = Arc::new(Probe::default());
    // The probe ends without a result, so the turn fails; what matters is where it ran.
    run_turn(&w, &probe, &turn).await?;

    let turn = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    let [target] = turn.targets.as_slice() else {
        anyhow::bail!("expected one target, got {:?}", turn.targets);
    };
    let checkout = w.store.get_checkout(*target).await?.context("checkout")?;
    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    let requests = probe
        .requests
        .lock()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].cwd.as_deref(), Some(Path::new(&checkout.path)));
    Ok(())
}

#[tokio::test]
async fn an_invalid_branch_fails_the_turn_with_a_clear_message() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let (turn, mut request) = w.fire(&schedule, 0).await?;
    request.branch = "bad..name".to_owned();
    sqlx_set_worktree(&w, &turn, &request).await?;

    let probe = Arc::new(Probe::default());
    let settled = run_turn(&w, &probe, &turn).await?;
    assert_eq!(settled.status, TurnStatus::Failed);
    let outcome = settled.outcome.unwrap_or_default();
    assert!(
        outcome.contains("\"bad..name\" is not a valid branch name"),
        "{outcome}"
    );
    assert!(
        probe
            .requests
            .lock()
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .is_empty()
    );
    assert!(!w.root.exists() || std::fs::read_dir(&w.root)?.next().is_none());
    Ok(())
}

async fn sqlx_set_worktree(
    w: &World,
    turn: &ChatTurn,
    request: &WorktreeRequest,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE chat_turns SET worktree = ?2 WHERE id = ?1")
        .bind(turn.id.to_string())
        .bind(serde_json::to_string(request)?)
        .execute(w.store.pool())
        .await?;
    Ok(())
}

#[tokio::test]
async fn cleanup_keeps_the_newest_dirty_and_unpushed_worktrees() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let mut made = Vec::new();
    for minute in 1..=5 {
        let (turn, request) = w.fire(&schedule, minute).await?;
        let checkout = w.make_worktree(&turn, &request).await?;
        // Settle the run so its worktree is not "in use".
        w.store.start_chat_turn(turn.id).await?;
        w.store
            .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
            .await?;
        made.push(checkout);
    }
    let [clean, dirty, unpushed, pushed, newest] = made.as_slice() else {
        anyhow::bail!("five worktrees expected");
    };
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;
    let pushed_branch = pushed.branch.clone().context("branch")?;
    commit(Path::new(&pushed.path), "p.txt", "published")?;
    git(
        Path::new(&pushed.path),
        &["push", "-q", "origin", &pushed_branch],
    )?;

    let removed = cleanup_schedule_worktrees(&w.store, &w.git, schedule.id, 1).await?;
    let mut gone: Vec<CheckoutId> = removed.iter().map(|r| r.checkout_id).collect();
    gone.sort();
    let mut expected = vec![clean.id, pushed.id];
    expected.sort();
    assert_eq!(gone, expected);

    for checkout in [clean, pushed] {
        assert!(!Path::new(&checkout.path).exists());
        assert!(w.store.get_checkout(checkout.id).await?.is_none());
        let branch = checkout.branch.clone().context("branch")?;
        assert!(git(&w.primary, &["branch", "--list", &branch])?.is_empty());
    }
    for checkout in [dirty, unpushed, newest] {
        assert!(Path::new(&checkout.path).is_dir());
        assert!(w.store.get_checkout(checkout.id).await?.is_some());
    }
    Ok(())
}
