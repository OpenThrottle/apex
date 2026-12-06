//! The loop queue's runner end to end: `otd`'s job worker and the queue runner over a temporary
//! git repository (with a bare clone as its remote), the real plan runner, a stand-in agent CLI
//! behind a `ClaudeDriver` that writes a file per task, and the fake forge, whose log records
//! every draft pull request's base. Nothing is pushed and no real agent runs.
//!
//! A task's title picks what the stand-in does: `MODE_FAIL` exits with an error (the run fails),
//! `MODE_HANG` sleeps (the run stays open until cancelled), `MODE_SLOW` succeeds after a second,
//! anything else succeeds at once.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDriver;
use ot_api::LoopQueue;
use ot_api::domain::{
    CheckoutKind, LoopQueueState, NewCheckout, NewPlan, NewRepository, NewTask, OnFailure, Patch,
    PlanId, QueueEntryState, RunStatus,
};
use ot_api::{LoopQueueItem, LoopQueueSettingsPatch};
use ot_power::FakePower;
use ot_service::{Config, Drivers, ForgeChoice, STOPPED_REASON, Service, UsageSources};
use tokio::sync::watch;

/// The longest a test waits for the queue to reach a state. Generous on purpose: a passing test
/// never pays it, and a loaded machine can stall spawning the stand-in CLI for seconds.
const PATIENCE: Duration = Duration::from_secs(90);

const SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s","total_cost_usd":0}"#;

fn git_in(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The stand-in `claude`: every call is logged; a prompt with `MODE_FAIL` fails, one with
/// `MODE_HANG` sleeps, any other writes a file (only inside a run's worktree) and succeeds,
/// `MODE_SLOW` after a second.
fn stand_in(base: &Path) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let script = base.join("fake-claude");
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in\n  *MODE_FAIL*) exit 3 ;;\n  *MODE_HANG*) exec sleep 120 ;;\n  *MODE_SLOW*) sleep 1 ;;\nesac\ncase \"$PWD\" in\n  */worktrees/*) printf 'work by %s\\n' \"$$\" > \"work-$$.txt\" ;;\nesac\nprintf '%s\\n' '{SUCCESS}'\n",
        log = base.join("calls.log").display(),
    );
    std::fs::write(&script, body)?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(script)
}

struct Rig {
    _dir: tempfile::TempDir,
    base: PathBuf,
    service: Service,
    power: FakePower,
    shutdown: watch::Sender<bool>,
}

impl Rig {
    /// A data folder with a repository (`work`, on `main`, with `remote.git` as `origin`).
    async fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let work = base.join("work");
        std::fs::create_dir_all(&work)?;
        git_in(&work, &["init", "-q", "-b", "main"])?;
        std::fs::write(work.join("README.md"), "apex\n")?;
        git_in(&work, &["add", "-A"])?;
        git_in(&work, &["commit", "-q", "-m", "chore: start"])?;
        let remote = base.join("remote.git");
        git_in(
            &base,
            &["clone", "-q", "--bare", "work", &remote.to_string_lossy()],
        )?;
        git_in(
            &work,
            &["remote", "add", "origin", &remote.to_string_lossy()],
        )?;
        git_in(&work, &["fetch", "-q", "origin"])?;
        let power = FakePower::default();
        let service = Self::open(&base, &power).await?;
        let repository = service
            .store()
            .register_repository(NewRepository {
                id: None,
                name: "apex".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: work.display().to_string(),
                branch: Some("main".to_owned()),
                display_name: Some("work".to_owned()),
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            _dir: dir,
            base,
            service,
            power,
            shutdown: watch::channel(false).0,
        })
    }

    /// A service over the data folder, as `otd` opens it at startup.
    async fn open(base: &Path, power: &FakePower) -> anyhow::Result<Service> {
        let program = stand_in(base)?;
        let config = Config {
            model_dir: base.join("no-model"),
            worktrees_root: base.join("worktrees"),
            worktrees_override: Some(base.join("worktrees")),
            forge: ForgeChoice::Fake(Some(base.join("prs.jsonl"))),
            usage: UsageSources::Roots {
                claude: Vec::new(),
                codex: Vec::new(),
            },
            pr_watch_every: None,
            power: Arc::new(power.clone()),
            drivers: Some(Drivers::default().with(
                "claude",
                Arc::new(ClaudeDriver {
                    program: program.into(),
                }),
            )),
            run_scheduler: false,
            worker: ot_jobs::WorkerConfig {
                idle_poll: Duration::from_millis(20),
                ..ot_jobs::WorkerConfig::default()
            },
            loop_queue_poll: Duration::from_millis(50),
            ..Config::default()
        };
        Ok(Service::open(&base.join("otd.db"), config).await?)
    }

    fn work(&self) -> PathBuf {
        self.base.join("work")
    }

    /// Run the job workers and the queue runner in the background.
    async fn start_workers(&self) -> anyhow::Result<()> {
        self.service.spawn_worker(self.shutdown.subscribe()).await?;
        Ok(())
    }

    /// A plan in the repository with one task titled `task`.
    async fn plan(&self, title: &str, task: &str) -> anyhow::Result<PlanId> {
        let repository = self
            .service
            .store()
            .list_repositories(false)
            .await?
            .into_iter()
            .next()
            .context("no repository")?;
        let plan = self
            .service
            .store()
            .create_plan(NewPlan {
                title: title.to_owned(),
                author: "visormatt".to_owned(),
                category: "feature".to_owned(),
                repository_id: Some(repository.id.to_string()),
                ..NewPlan::default()
            })
            .await?;
        let mut new = NewTask::new(plan.id, task);
        new.category = Some("feature".to_owned());
        self.service.store().create_task(new).await?;
        Ok(plan.id)
    }

    async fn queue(
        &self,
        plans: &[PlanId],
        stack: bool,
        on_failure: OnFailure,
    ) -> anyhow::Result<()> {
        let store = self.service.store();
        store.loop_queue_add(plans).await?;
        store
            .loop_queue_update_settings(LoopQueueSettingsPatch {
                stack: Some(stack),
                on_failure: Some(on_failure),
                effort: Patch::Set("high".to_owned()),
                ..LoopQueueSettingsPatch::default()
            })
            .await?;
        Ok(())
    }

    /// Wait until `done` holds for the queue, and return it.
    async fn wait_until(
        &self,
        what: &str,
        done: impl Fn(&LoopQueue) -> bool,
    ) -> anyhow::Result<LoopQueue> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let queue = self.service.store().loop_queue().await?;
            if done(&queue) {
                return Ok(queue);
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}: {queue:#?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// The draft pull requests the fake forge opened, in order: `(branch, base, draft)`.
    fn pull_requests(&self) -> anyhow::Result<Vec<(String, String, bool)>> {
        let path = self.base.join("prs.jsonl");
        if !path.exists() {
            return Ok(Vec::new());
        }
        std::fs::read_to_string(path)?
            .lines()
            .map(|line| {
                let pr: serde_json::Value = serde_json::from_str(line)?;
                Ok((
                    pr["branch"].as_str().context("no branch")?.to_owned(),
                    pr["base"].as_str().context("no base")?.to_owned(),
                    pr["draft"].as_bool().context("no draft")?,
                ))
            })
            .collect()
    }

    /// Wait until the fake power holds `n` keep-awake assertions (the runner updates its hold
    /// at the end of the step that changed the queue).
    async fn wait_holds(&self, n: usize) -> anyhow::Result<()> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        while self.power.holds() != n {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "holds are {}, expected {n}",
                self.power.holds()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    fn rev(&self, rev: &str) -> anyhow::Result<String> {
        git_in(&self.work(), &["rev-parse", rev])
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.base.join("calls.log")).unwrap_or_default()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

fn entry(queue: &LoopQueue, plan: PlanId) -> anyhow::Result<&LoopQueueItem> {
    queue
        .entries
        .iter()
        .find(|item| item.entry.plan_id == plan)
        .context("no such entry")
}

fn state(queue: &LoopQueue, plan: PlanId) -> Option<QueueEntryState> {
    entry(queue, plan).ok().map(|item| item.entry.state)
}

fn branch(queue: &LoopQueue, plan: PlanId) -> anyhow::Result<String> {
    entry(queue, plan)?
        .entry
        .branch
        .clone()
        .context("entry has no branch")
}

#[tokio::test]
async fn stacked_plans_branch_and_target_the_previous_completed_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let main = rig.rev("main")?;
    let remote_main = git_in(&rig.base.join("remote.git"), &["rev-parse", "main"])?;
    let a = rig.plan("First", "Write the first file").await?;
    let b = rig.plan("Second", "Write the second file").await?;
    let c = rig.plan("Third", "Write the third file").await?;
    rig.queue(&[a, b, c], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().loop_queue_start().await?;
    let queue = rig
        .wait_until("the queue to drain", |q| q.state == LoopQueueState::Idle)
        .await?;

    let (ba, bb, bc) = (branch(&queue, a)?, branch(&queue, b)?, branch(&queue, c)?);
    for (plan, base_plan, base_branch, number) in [
        (a, None, "main", 1),
        (b, Some(a), ba.as_str(), 2),
        (c, Some(b), bb.as_str(), 3),
    ] {
        let item = entry(&queue, plan)?;
        assert_eq!(item.entry.state, QueueEntryState::Done, "{item:#?}");
        assert!(item.entry.run_id.is_some());
        assert_eq!(item.entry.pr_number, Some(number));
        // The run's draft PR address reaches the entry as the run settles, so the panel can link
        // it (the fake forge's addresses).
        assert_eq!(
            item.entry.pr_url,
            Some(format!("https://fake.invalid/pull/{number}"))
        );
        assert_eq!(item.entry.base_plan_id, base_plan);
        assert_eq!(item.entry.base_branch.as_deref(), Some(base_branch));
        assert_eq!(item.run_status, Some(RunStatus::Completed));
    }
    // Each branch is one commit on the previous entry's head (the first on main's).
    assert_eq!(rig.rev(&format!("{ba}~1"))?, main);
    assert_eq!(rig.rev(&format!("{bb}~1"))?, rig.rev(&ba)?);
    assert_eq!(rig.rev(&format!("{bc}~1"))?, rig.rev(&bb)?);
    // Each draft pull request targets the previous entry's branch; the first targets main.
    assert_eq!(
        rig.pull_requests()?,
        vec![
            (ba.clone(), "main".to_owned(), true),
            (bb.clone(), ba, true),
            (bc, bb, true),
        ]
    );
    // main moved nowhere, here or on the remote.
    assert_eq!(rig.rev("main")?, main);
    assert_eq!(
        git_in(&rig.base.join("remote.git"), &["rev-parse", "main"])?,
        remote_main
    );
    // The queue's effort reached every turn; the Mac is let go once the queue is idle.
    assert_eq!(rig.calls().matches("--effort high").count(), 3);
    rig.wait_holds(0).await?;
    Ok(())
}

#[tokio::test]
async fn unstacked_plans_all_start_from_and_target_main() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let main = rig.rev("main")?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    rig.queue(&[a, b], false, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().loop_queue_start().await?;
    let queue = rig
        .wait_until("the queue to drain", |q| q.state == LoopQueueState::Idle)
        .await?;
    for plan in [a, b] {
        let item = entry(&queue, plan)?;
        assert_eq!(item.entry.state, QueueEntryState::Done);
        assert_eq!(item.entry.base_plan_id, None);
        assert_eq!(item.entry.base_branch.as_deref(), Some("main"));
        assert_eq!(rig.rev(&format!("{}~1", branch(&queue, plan)?))?, main);
    }
    let bases: Vec<String> = rig.pull_requests()?.into_iter().map(|pr| pr.1).collect();
    assert_eq!(bases, ["main", "main"]);
    Ok(())
}

#[tokio::test]
async fn a_failure_under_stop_stops_the_loop_there() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "MODE_FAIL this one").await?;
    let c = rig.plan("Third", "Write three").await?;
    rig.queue(&[a, b, c], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().loop_queue_start().await?;
    let queue = rig
        .wait_until("the loop to stop", |q| q.state == LoopQueueState::Stopped)
        .await?;
    assert_eq!(state(&queue, a), Some(QueueEntryState::Done));
    let failed = entry(&queue, b)?;
    assert_eq!(failed.entry.state, QueueEntryState::Failed);
    assert!(failed.entry.failure_reason.is_some());
    assert_eq!(state(&queue, c), Some(QueueEntryState::Queued));
    assert_eq!(queue.stop_requested_at, None);
    // Give the runner a few polls: nothing more starts.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let later = rig.service.store().loop_queue().await?;
    assert_eq!(state(&later, c), Some(QueueEntryState::Queued));
    assert_eq!(rig.service.store().list_runs(c).await?.len(), 0);
    rig.wait_holds(0).await?;
    Ok(())
}

#[tokio::test]
async fn a_failure_under_skip_goes_on_stacking_on_the_last_completed_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "MODE_FAIL this one").await?;
    let c = rig.plan("Third", "Write three").await?;
    rig.queue(&[a, b, c], true, OnFailure::Skip).await?;
    rig.start_workers().await?;
    rig.service.store().loop_queue_start().await?;
    let queue = rig
        .wait_until("the queue to drain", |q| q.state == LoopQueueState::Idle)
        .await?;
    assert_eq!(state(&queue, a), Some(QueueEntryState::Done));
    assert_eq!(state(&queue, b), Some(QueueEntryState::Failed));
    let third = entry(&queue, c)?;
    assert_eq!(third.entry.state, QueueEntryState::Done);
    let ba = branch(&queue, a)?;
    assert_eq!(third.entry.base_plan_id, Some(a));
    assert_eq!(third.entry.base_branch.as_deref(), Some(ba.as_str()));
    let bc = branch(&queue, c)?;
    assert_eq!(rig.rev(&format!("{bc}~1"))?, rig.rev(&ba)?);
    let prs = rig.pull_requests()?;
    assert_eq!(
        prs,
        vec![(ba.clone(), "main".to_owned(), true), (bc, ba, true)]
    );
    Ok(())
}

#[tokio::test]
async fn pause_after_this_plan_lets_the_run_finish_then_holds() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_SLOW write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    rig.queue(&[a, b], true, OnFailure::Stop).await?;
    let store = rig.service.store();
    rig.start_workers().await?;
    store.loop_queue_start().await?;
    rig.wait_until("the first entry to run", |q| {
        state(q, a) == Some(QueueEntryState::Running)
    })
    .await?;
    rig.wait_holds(1).await?;
    let pausing = store.loop_queue_pause().await?;
    assert_eq!(pausing.state, LoopQueueState::Pausing);
    let queue = rig
        .wait_until("the queue to pause", |q| q.state == LoopQueueState::Paused)
        .await?;
    assert_eq!(state(&queue, a), Some(QueueEntryState::Done));
    assert_eq!(state(&queue, b), Some(QueueEntryState::Queued));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.list_runs(b).await?.len(), 0);
    rig.wait_holds(0).await?;
    // Start resumes it: the second stacks on the first.
    store.loop_queue_start().await?;
    let queue = rig
        .wait_until("the queue to drain", |q| q.state == LoopQueueState::Idle)
        .await?;
    assert_eq!(entry(&queue, b)?.entry.base_plan_id, Some(a));
    Ok(())
}

#[tokio::test]
async fn stop_mid_run_cancels_the_run_and_settles_the_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_HANG on this").await?;
    let b = rig.plan("Second", "Write two").await?;
    rig.queue(&[a, b], true, OnFailure::Skip).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.loop_queue_start().await?;
    let queue = rig
        .wait_until("the run to start", |q| {
            q.running()
                .is_some_and(|item| item.run_status == Some(RunStatus::InProgress))
        })
        .await?;
    let run_id = entry(&queue, a)?.entry.run_id.context("no run")?;
    let stopped = store.loop_queue_stop().await?;
    assert_eq!(stopped.state, LoopQueueState::Stopped);
    assert!(stopped.stop_requested_at.is_some());
    let queue = rig
        .wait_until("the entry to settle", |q| {
            state(q, a) == Some(QueueEntryState::Failed)
        })
        .await?;
    let item = entry(&queue, a)?;
    assert_eq!(item.entry.failure_reason.as_deref(), Some(STOPPED_REASON));
    assert_eq!(queue.state, LoopQueueState::Stopped);
    assert_eq!(queue.stop_requested_at, None);
    let run = store.get_run(run_id).await?.context("run gone")?;
    assert_eq!(run.status, RunStatus::Cancelled);
    assert!(run.cancel_requested_at.is_some());
    assert_eq!(state(&queue, b), Some(QueueEntryState::Queued));
    assert_eq!(store.list_runs(b).await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn a_stale_run_stops_the_loop() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_HANG on this").await?;
    let b = rig.plan("Second", "Write two").await?;
    // Even under SKIP: contact with the run was lost, so the user is needed.
    rig.queue(&[a, b], true, OnFailure::Skip).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.loop_queue_start().await?;
    let queue = rig
        .wait_until("the run to start", |q| {
            q.running()
                .is_some_and(|item| item.run_status == Some(RunStatus::InProgress))
        })
        .await?;
    let run_id = entry(&queue, a)?.entry.run_id.context("no run")?;
    store
        .settle_run(
            run_id,
            RunStatus::Stale,
            None,
            None,
            None,
            Some("no heartbeat"),
        )
        .await?;
    let queue = rig
        .wait_until("the loop to stop", |q| q.state == LoopQueueState::Stopped)
        .await?;
    let item = entry(&queue, a)?;
    assert_eq!(item.entry.state, QueueEntryState::Failed);
    assert_eq!(
        item.entry.failure_reason.as_deref(),
        Some("stale: no heartbeat")
    );
    assert_eq!(item.run_status, Some(RunStatus::Stale));
    assert_eq!(state(&queue, b), Some(QueueEntryState::Queued));
    assert_eq!(store.list_runs(b).await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn a_restart_mid_loop_pauses_the_queue_and_never_reruns_the_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    rig.queue(&[a, b], true, OnFailure::Stop).await?;
    // The first otd begins the first entry, then dies before any worker ran its job.
    rig.service.store().loop_queue_start().await?;
    rig.service.loop_queue_step().await?;
    let before = rig.service.store().loop_queue().await?;
    assert_eq!(state(&before, a), Some(QueueEntryState::Running));
    let run_id = entry(&before, a)?.entry.run_id.context("no run")?;

    // The next otd opens the same data folder and starts its workers.
    let service = Rig::open(&rig.base, &rig.power).await?;
    let (shutdown, _) = watch::channel(false);
    service.spawn_worker(shutdown.subscribe()).await?;
    let store = service.store();
    let queue = store.loop_queue().await?;
    assert_eq!(queue.state, LoopQueueState::Paused);
    let item = entry(&queue, a)?;
    assert_eq!(item.entry.state, QueueEntryState::Failed);
    assert!(item.entry.interrupted_at.is_some());
    assert_eq!(
        item.entry.failure_reason.as_deref(),
        Some(ot_store::INTERRUPTED_REASON)
    );
    assert_eq!(state(&queue, b), Some(QueueEntryState::Queued));
    // The worker claims the old job and finds its run settled: no agent runs, nothing reruns.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let run = store.get_run(run_id).await?.context("run gone")?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(store.list_runs(a).await?.len(), 1);
    assert_eq!(store.list_runs(b).await?.len(), 0);
    assert!(
        !rig.calls().contains("Write one"),
        "the interrupted entry's agent ran: {}",
        rig.calls()
    );
    let later = store.loop_queue().await?;
    assert_eq!(later.state, LoopQueueState::Paused);
    let _ = shutdown.send(true);
    Ok(())
}
