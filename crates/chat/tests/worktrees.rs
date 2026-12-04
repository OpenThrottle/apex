//! A scheduled chat turn in a new worktree, and the cleanup of a schedule's old ones, on
//! temporary git repositories (plan 9be2c046, D5).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDecoder;
use ot_agents::{AgentDriver, CommandSpec, Decoder, DriverCapabilities, Drivers, RunRequest};
use ot_chat::scheduled_worktrees::{self, KeepPolicy, cleanup_schedule};
use ot_chat::worktrees::create_turn_worktree;
use ot_chat::{ChatConfig, ChatRunner};
use ot_git::Git;
use ot_jobs::{Jobs, Worker, WorkerConfig};
use ot_store::Store;
use ot_store::domain::{
    BranchNaming, ChatAccess, ChatTurn, CheckoutId, CheckoutKind, Destination, MisfirePolicy,
    NewCheckout, NewRepository, NewSchedule, Patch, RepositoryId, Schedule, ScheduleDraft,
    ScheduleRunTrigger, ScheduleSpec, SettingsScope, TurnStatus, UnixMillis, Weekday, Workspace,
    WorktreeRequest, WorktreeSettingsPatch,
};
use ot_textgen::{FakeGenerator, TextGen, TextKind};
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
                        notify_on_success: false,
                        allowed_commands: Vec::new(),
                        keep_worktrees: 5,
                        keep_days: None,
                    },
                    enabled: true,
                    imported_cron: None,
                    idempotency_key: None,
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
    /// Report that it takes `allowed_commands`, as Claude does.
    allowed: bool,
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
            allowed_commands: self.allowed,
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
    run_turn_with(w, probe, turn, TextGen::disabled()).await
}

async fn run_turn_with(
    w: &World,
    probe: &Arc<Probe>,
    turn: &ChatTurn,
    textgen: TextGen,
) -> anyhow::Result<ChatTurn> {
    let jobs = Jobs::new(w.store.pool().clone(), Duration::from_secs(30));
    let runner = ChatRunner::new(
        w.store.clone(),
        Drivers::default().with("claude", probe.clone()),
        ChatConfig {
            cancel_poll: Duration::from_millis(20),
            busy_poll: Duration::from_millis(20),
            worktrees_root: w.root.clone(),
            textgen,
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

/// The commands a schedule allows travel with its turn into the run request, and a driver that
/// cannot take them refuses the run rather than run it blocked.
#[tokio::test]
async fn a_scheduled_turns_allowed_commands_reach_the_run_request() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let mut draft = schedule.draft.clone();
    draft.allowed_commands = vec!["pnpm run social:x-post *".to_owned()];
    w.store
        .update_schedule(schedule.id, draft, UnixMillis(NOW))
        .await?;
    let (turn, _) = w.fire(&schedule, 0).await?;
    let probe = Arc::new(Probe {
        allowed: true,
        ..Probe::default()
    });
    run_turn(&w, &probe, &turn).await?;
    {
        let requests = probe.requests.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        ensure!(requests.len() == 1, "one run: {requests:?}");
        assert_eq!(requests[0].allowed_commands, ["pnpm run social:x-post *"]);
    }

    let (second, _) = w.fire(&schedule, 1).await?;
    let blind = Arc::new(Probe::default());
    let settled = run_turn(&w, &blind, &second).await?;
    assert_eq!(settled.status, TurnStatus::Failed);
    assert!(
        settled
            .outcome
            .as_deref()
            .is_some_and(|o| o.contains("cannot allow shell commands")),
        "{:?}",
        settled.outcome
    );
    ensure!(
        blind
            .requests
            .lock()
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .is_empty(),
        "the agent must not run"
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

    let policy = KeepPolicy {
        keep: 1,
        keep_days: None,
        now: UnixMillis(NOW + 3_600_000),
    };
    let removed = cleanup_schedule(&w.store, &w.git, schedule.id, policy).await?;
    let mut gone: Vec<CheckoutId> = removed.iter().map(|r| r.checkout_id).collect();
    gone.sort();
    let mut expected = vec![clean.id, pushed.id];
    expected.sort();
    assert_eq!(gone, expected);

    for checkout in [clean, pushed] {
        assert!(!Path::new(&checkout.path).exists());
        assert!(w.store.get_checkout(checkout.id).await?.is_none());
    }
    // Nothing was committed on the clean one: its branch goes. The pushed one has commits main
    // lacks, so its branch stays even though its worktree is gone.
    let clean_branch = clean.branch.clone().context("branch")?;
    assert!(git(&w.primary, &["branch", "--list", &clean_branch])?.is_empty());
    assert!(!git(&w.primary, &["branch", "--list", &pushed_branch])?.is_empty());
    for checkout in [dirty, unpushed, newest] {
        assert!(Path::new(&checkout.path).is_dir());
        assert!(w.store.get_checkout(checkout.id).await?.is_some());
    }
    Ok(())
}

/// A settled run's worktree, `minute` minutes after `NOW`.
async fn settled(
    w: &World,
    schedule: &Schedule,
    minute: i64,
) -> anyhow::Result<ot_store::domain::Checkout> {
    let (turn, request) = w.fire(schedule, minute).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    w.store.start_chat_turn(turn.id).await?;
    w.store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    Ok(checkout)
}

fn branch_exists(w: &World, branch: &str) -> anyhow::Result<bool> {
    Ok(!git(&w.primary, &["branch", "--list", branch])?.is_empty())
}

async fn set_run_time(
    w: &World,
    checkout: &ot_store::domain::Checkout,
    at: i64,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE schedule_runs SET started_at = ?2 WHERE checkout_id = ?1")
        .bind(checkout.id.to_string())
        .bind(at)
        .execute(w.store.pool())
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_age_limit_removes_old_clean_worktrees_within_the_count_but_never_dirty_ones()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let old_clean = settled(&w, &schedule, 1).await?;
    let old_dirty = settled(&w, &schedule, 2).await?;
    let young = settled(&w, &schedule, 3).await?;
    let day = 24 * 3_600_000;
    set_run_time(&w, &old_clean, NOW - 40 * day).await?;
    set_run_time(&w, &old_dirty, NOW - 41 * day).await?;
    set_run_time(&w, &young, NOW - day).await?;
    std::fs::write(Path::new(&old_dirty.path).join("scratch.txt"), "wip")?;

    // Plenty of room by count, but 30 days is the limit.
    let policy = KeepPolicy {
        keep: 10,
        keep_days: Some(30),
        now: UnixMillis(NOW),
    };
    let removed = cleanup_schedule(&w.store, &w.git, schedule.id, policy).await?;
    let gone: Vec<CheckoutId> = removed.iter().map(|r| r.checkout_id).collect();
    assert_eq!(gone, vec![old_clean.id]);
    assert!(
        Path::new(&old_dirty.path).is_dir(),
        "dirty stays however old"
    );
    assert!(Path::new(&young.path).is_dir());

    // No age limit: nothing more goes by count.
    let policy = KeepPolicy {
        keep: 10,
        keep_days: None,
        now: UnixMillis(NOW),
    };
    assert!(
        cleanup_schedule(&w.store, &w.git, schedule.id, policy)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn listing_reports_state_size_and_the_run_of_each_worktree() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let clean = settled(&w, &schedule, 1).await?;
    let dirty = settled(&w, &schedule, 2).await?;
    let unpushed = settled(&w, &schedule, 3).await?;
    let missing = settled(&w, &schedule, 4).await?;
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;
    std::fs::remove_dir_all(&missing.path)?;

    let listed = scheduled_worktrees::list(&w.store, &w.git, Some(schedule.id)).await?;
    let state = |id: CheckoutId| listed.iter().find(|x| x.checkout_id == id);
    use ot_api::ScheduledWorktreeState as S;
    assert_eq!(listed.len(), 4);
    assert_eq!(state(clean.id).map(|x| x.state), Some(S::Clean));
    let dirty_row = state(dirty.id).context("dirty")?;
    assert!(dirty_row.dirty && !dirty_row.unpushed && dirty_row.state == S::Dirty);
    let unpushed_row = state(unpushed.id).context("unpushed")?;
    assert!(!unpushed_row.dirty && unpushed_row.unpushed && unpushed_row.state == S::Unpushed);
    assert_eq!(state(missing.id).map(|x| x.state), Some(S::Missing));
    assert_eq!(
        state(clean.id).and_then(|x| x.schedule_name.as_deref()),
        Some("Nightly triage")
    );
    let summary = ot_api::summarize_scheduled_worktrees(&listed, &[]);
    assert_eq!((summary.total, summary.dirty, summary.unpushed), (4, 1, 1));

    let sizes = scheduled_worktrees::sizes(&w.store, &[clean.id, missing.id]).await?;
    assert_eq!(sizes.len(), 2);
    assert!(sizes[0].bytes.is_some_and(|b| b > 0) && !sizes[0].capped);
    assert_eq!(sizes[1].bytes, None, "a folder that is gone has no size");
    Ok(())
}

#[tokio::test]
async fn removing_needs_force_for_work_that_exists_nowhere_else() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let dirty = settled(&w, &schedule, 1).await?;
    let unpushed = settled(&w, &schedule, 2).await?;
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;

    let report =
        scheduled_worktrees::remove(&w.store, &w.git, &[dirty.id, unpushed.id], false).await?;
    assert!(report.removed.is_empty());
    assert_eq!(report.kept.len(), 2);
    assert!(
        report.kept[0].reason.contains("uncommitted"),
        "{:?}",
        report.kept
    );
    assert!(
        report.kept[1].reason.contains("not pushed"),
        "{:?}",
        report.kept
    );
    assert!(Path::new(&dirty.path).is_dir() && Path::new(&unpushed.path).is_dir());

    // Confirmed, one at a time: the folder goes, but the branch holding unpushed commits stays.
    let report = scheduled_worktrees::remove(&w.store, &w.git, &[unpushed.id], true).await?;
    assert_eq!(report.removed.len(), 1);
    assert!(!report.removed[0].branch_deleted);
    assert!(!Path::new(&unpushed.path).exists());
    assert!(branch_exists(
        &w,
        unpushed.branch.as_deref().context("branch")?
    )?);

    let report = scheduled_worktrees::remove(&w.store, &w.git, &[dirty.id], true).await?;
    assert_eq!(report.removed.len(), 1);
    assert!(
        report.removed[0].branch_deleted,
        "nothing committed beyond its base"
    );
    assert!(!Path::new(&dirty.path).exists());
    assert!(w.store.get_checkout(dirty.id).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn remove_clean_leaves_everything_that_needs_a_confirm() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let clean = settled(&w, &schedule, 1).await?;
    let dirty = settled(&w, &schedule, 2).await?;
    let unpushed = settled(&w, &schedule, 3).await?;
    let other = settled(&w, &schedule, 4).await?;
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;

    let report = scheduled_worktrees::remove_clean(&w.store, &w.git, Some(schedule.id)).await?;
    let mut gone: Vec<CheckoutId> = report.removed.iter().map(|r| r.checkout_id).collect();
    gone.sort();
    let mut expected = vec![clean.id, other.id];
    expected.sort();
    assert_eq!(gone, expected);
    assert!(report.kept.is_empty(), "dirty ones are not even tried");
    assert!(Path::new(&dirty.path).is_dir() && Path::new(&unpushed.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn a_running_worktree_is_never_removed_even_with_force() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let (turn, request) = w.fire(&schedule, 1).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    w.store.start_chat_turn(turn.id).await?;
    let report = scheduled_worktrees::remove(&w.store, &w.git, &[checkout.id], true).await?;
    assert!(report.removed.is_empty());
    assert!(report.kept[0].reason.contains("run is working"));
    assert!(Path::new(&checkout.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn pruning_deletes_only_merged_or_empty_branches_and_never_pushed_unmerged_ones()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    // Four leftover branches whose worktrees are long gone.
    git(&w.primary, &["branch", "schedule/empty/20261201-0900"])?;
    git(&w.primary, &["branch", "schedule/merged/20261201-0900"])?;
    git(&w.primary, &["branch", "schedule/pushed/20261201-0900"])?;
    git(&w.primary, &["branch", "schedule/local/20261201-0900"])?;
    // An unrelated branch is never looked at.
    git(&w.primary, &["branch", "feature/mine"])?;

    for (branch, file, push) in [
        ("schedule/merged/20261201-0900", "m.txt", false),
        ("schedule/pushed/20261201-0900", "p.txt", true),
        ("schedule/local/20261201-0900", "l.txt", false),
    ] {
        let dir = w.dir.path().join(format!("tmp-{file}"));
        git(
            &w.primary,
            &[
                "worktree",
                "add",
                "-q",
                dir.to_str().context("path")?,
                branch,
            ],
        )?;
        commit(&dir, file, "work")?;
        if push {
            git(&dir, &["push", "-q", "origin", branch])?;
        }
        git(
            &w.primary,
            &[
                "worktree",
                "remove",
                "--force",
                dir.to_str().context("path")?,
            ],
        )?;
    }
    // Merge one branch into main and publish main.
    git(
        &w.primary,
        &["merge", "-q", "--no-edit", "schedule/merged/20261201-0900"],
    )?;
    git(&w.primary, &["push", "-q", "origin", "main"])?;

    let report = scheduled_worktrees::prune_branches(&w.store, &w.git).await?;
    let deleted: Vec<&str> = report
        .iter()
        .filter(|b| b.deleted)
        .map(|b| b.branch.as_str())
        .collect();
    let mut deleted = deleted;
    deleted.sort_unstable();
    assert_eq!(
        deleted,
        [
            "schedule/empty/20261201-0900",
            "schedule/merged/20261201-0900"
        ]
    );
    assert!(
        branch_exists(&w, "schedule/pushed/20261201-0900")?,
        "pushed and unmerged"
    );
    assert!(
        branch_exists(&w, "schedule/local/20261201-0900")?,
        "never pushed but has commits"
    );
    assert!(branch_exists(&w, "feature/mine")?);
    let kept: Vec<_> = report.iter().filter(|b| !b.deleted).collect();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().any(|b| b.reason.contains("pushed commits")));
    assert!(kept.iter().any(|b| b.reason.contains("never pushed")));
    Ok(())
}

#[tokio::test]
async fn pruning_leaves_the_branch_of_a_worktree_that_still_exists() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let schedule = w.schedule(None).await?;
    let checkout = settled(&w, &schedule, 1).await?;
    let report = scheduled_worktrees::prune_branches(&w.store, &w.git).await?;
    assert!(report.is_empty());
    assert!(branch_exists(
        &w,
        checkout.branch.as_deref().context("branch")?
    )?);
    Ok(())
}

/// A chat started in a new worktree (plan 01a2344c, not a schedule) gets it when its first turn
/// starts, and keeps it as its working directory for every later turn.
#[tokio::test]
async fn a_chat_started_in_a_new_worktree_works_there() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let chat = w
        .store
        .create_chat(ot_store::domain::NewChat {
            id: None,
            title: "Fix the flaky test".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let request = WorktreeRequest {
        repository_id: w.repository,
        base: None,
        branch: "chat/flaky".to_owned(),
    };
    let turn = w
        .store
        .send_chat_turn_in_worktree(
            ot_store::domain::NewChatTurn {
                chat_id: chat.id,
                prompt: "fix it".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
            },
            &request,
        )
        .await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &turn).await?;

    let chat = w.store.get_chat(chat.id).await?.context("chat")?;
    let [target] = chat.targets.as_slice() else {
        anyhow::bail!("expected one target, got {:?}", chat.targets);
    };
    let checkout = w.store.get_checkout(*target).await?.context("checkout")?;
    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    assert_eq!(checkout.branch.as_deref(), Some("chat/flaky"));
    let requests = probe
        .requests
        .lock()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].cwd.as_deref(), Some(Path::new(&checkout.path)));
    Ok(())
}

/// A new worktree on the chat's default branch is named for the prompt when a generator answers,
/// unless the repository's branch naming is `staticPrefix` (OT plan f2995bf7), which never asks it.
#[tokio::test]
async fn a_default_chat_branch_is_named_for_the_prompt() -> anyhow::Result<()> {
    for naming in BranchNaming::ALL {
        default_chat_branch(naming).await?;
    }
    Ok(())
}

async fn default_chat_branch(naming: BranchNaming) -> anyhow::Result<()> {
    let w = World::new(true).await?;
    w.store
        .set_worktree_settings(
            SettingsScope::Repository(w.repository),
            WorktreeSettingsPatch {
                branch_naming: Patch::Set(naming),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let chat = w
        .store
        .create_chat(ot_store::domain::NewChat {
            id: None,
            title: "New thread".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let id = chat.id.to_string();
    let request = WorktreeRequest {
        repository_id: w.repository,
        base: None,
        branch: format!("chat/{}", &id[..8]),
    };
    let turn = w
        .store
        .send_chat_turn_in_worktree(
            ot_store::domain::NewChatTurn {
                chat_id: chat.id,
                prompt: "fix the flaky test".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
            },
            &request,
        )
        .await?;
    let probe = Arc::new(Probe::default());
    let fake = Arc::new(FakeGenerator::new([
        Ok("feat/Fix Flaky Test".to_owned()),
        Ok("Flaky test".to_owned()),
    ]));
    run_turn_with(&w, &probe, &turn, TextGen::new(fake.clone())).await?;
    let asked_for_branch = fake
        .prompts()
        .iter()
        .any(|p| p.kind == TextKind::BranchName);
    assert_eq!(asked_for_branch, naming == BranchNaming::Generated);

    let chat = w.store.get_chat(chat.id).await?.context("chat")?;
    let [target] = chat.targets.as_slice() else {
        anyhow::bail!("expected one target, got {:?}", chat.targets);
    };
    let checkout = w.store.get_checkout(*target).await?.context("checkout")?;
    let expected = match naming {
        BranchNaming::Generated => format!("chat/fix-flaky-test-{}", &id[..8]),
        BranchNaming::StaticPrefix => format!("chat/{}", &id[..8]),
    };
    assert_eq!(checkout.branch.as_deref(), Some(expected.as_str()));
    Ok(())
}
