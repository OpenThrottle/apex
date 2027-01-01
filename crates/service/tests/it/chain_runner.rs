//! The chain runner end to end: `otd`'s job worker and the chain runner over a temporary
//! git repository (with a bare clone as its remote), the real plan runner, a stand-in agent CLI
//! behind a `ClaudeDriver` that writes a file per task, and the fake forge, whose log records
//! every draft pull request's base. Nothing is pushed and no real agent runs.
//!
//! A task's title picks what the stand-in does: `MODE_FAIL` exits with an error (the run fails),
//! `MODE_FLAKY` fails until [`Rig::fix_flaky`], `MODE_HANG` sleeps (the run stays open until
//! cancelled), `MODE_BLOCK` reports its task blocked, `MODE_SLOW` succeeds after a second, anything else succeeds at once.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDriver;
use ot_api::domain::{
    ChainEntryState, ChainId, ChainSettings, ChainState, CheckoutKind, DelegatedProgress, LoopId,
    LoopState, NewCheckout, NewPlan, NewRepository, NewTask, OnFailure, Patch, PlanId,
    RepositoryPatch, RunStatus, TreeProgress, held_entries,
};
use ot_api::{ChainDetail, ChainItem, DelegatedWork};
use ot_power::FakePower;
use ot_service::{
    AssumeRoom, Config, DiskCheck, Drivers, ForgeChoice, STOPPED_REASON, Service, UsageSources,
};
use ot_store::NewChain;
use tokio::sync::watch;

/// The longest a test waits for a chain to reach a state. Generous on purpose: a passing test
/// never pays it, and a loaded machine can stall spawning the stand-in CLI for seconds.
const PATIENCE: Duration = Duration::from_secs(90);

const SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s","total_cost_usd":0}"#;

/// The stand-in's `MODE_BLOCK` answer.
const BLOCKED: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"BLOCKED: no access","session_id":"s","total_cost_usd":0}"#;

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

/// The stand-in `claude`: it knows no account; every other call is logged; a prompt with `MODE_FAIL` fails, one with
/// `MODE_BLOCK` reports its task blocked, one with
/// `MODE_FLAKY` fails until the fixed file exists, `MODE_HANG` sleeps, any other writes a file
/// (only inside a run's worktree) and succeeds,
/// `MODE_SLOW` after a second, `MODE_GATE` once the gate file exists. `MODE_CONFLICT` writes
/// `shared.txt` rather than a file named for its process.
fn stand_in(base: &Path) -> anyhow::Result<PathBuf> {
    let script = base.join("fake-claude");
    let body = format!(
        "#!/bin/sh\ncase \"$1\" in --version) echo '0.0.0 (fake)'; exit 0 ;; auth) exit 1 ;; esac\nprintf '%s\\n' \"$*\" >> '{log}'\ncase \"$*\" in\n  *MODE_FAIL*) exit 3 ;;\n  *MODE_BLOCK*) printf '%s\\n' '{BLOCKED}'; exit 0 ;;\n  *MODE_FLAKY*) [ -f '{fixed}' ] || exit 3 ;;\n  *MODE_HANG*) exec sleep 120 ;;\n  *MODE_SLOW*) sleep 1 ;;\nesac\ncase \"$*\" in\n  *MODE_GATE*) while [ ! -f '{gate}' ]; do sleep 0.05; done ;;\nesac\ncase \"$PWD\" in\n  */worktrees/*) case \"$*\" in\n      *MODE_CONFLICT*) printf 'from the loop\\n' > shared.txt ;;\n      *) printf 'work by %s\\n' \"$$\" > \"work-$$.txt\" ;;\n    esac ;;\nesac\nprintf '%s\\n' '{SUCCESS}'\n",
        log = base.join("calls.log").display(),
        gate = base.join("gate").display(),
        fixed = base.join("fixed").display(),
    );
    std::fs::write(&script, body)?;
    ot_platform::files::set_mode(&script, 0o755)?;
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
        Self::with_disk_check(Arc::new(AssumeRoom)).await
    }

    /// [`Rig::new`] with `disk` as the service's disk check.
    async fn with_disk_check(disk: Arc<dyn DiskCheck>) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = ot_platform::files::canonicalize(dir.path())?;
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
        let service = Self::open(&base, &power, disk).await?;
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
    async fn open(
        base: &Path,
        power: &FakePower,
        disk: Arc<dyn DiskCheck>,
    ) -> anyhow::Result<Service> {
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
            item_watch_every: None,
            power: Arc::new(power.clone()),
            drivers: Some(
                Drivers::default()
                    .with(
                        "claude",
                        Arc::new(ClaudeDriver {
                            program: program.clone().into(),
                        }),
                    )
                    // Whether or not this machine has the real one.
                    .installed_at("claude", program),
            ),
            run_scheduler: false,
            worker: ot_jobs::WorkerConfig {
                idle_poll: Duration::from_millis(20),
                ..ot_jobs::WorkerConfig::default()
            },
            loop_poll: Duration::from_millis(50),
            disk_check: Some(disk),
            ..Config::default()
        };
        Ok(Service::open(&base.join("otd.db"), config).await?)
    }

    fn work(&self) -> PathBuf {
        self.base.join("work")
    }

    /// Run the job workers and the chain runner in the background.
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

    /// A user's chain of `plans`, not started, whose loops run at `high` effort.
    async fn chain(
        &self,
        plans: &[PlanId],
        stack: bool,
        on_failure: OnFailure,
    ) -> anyhow::Result<ChainId> {
        let chain = self
            .service
            .store()
            .create_chain(NewChain {
                name: "Chain".to_owned(),
                settings: ChainSettings {
                    stack,
                    on_failure,
                    effort: Some("high".to_owned()),
                    ..ChainSettings::default()
                },
                plan_ids: plans.to_vec(),
                tree: Vec::new(),
                parent_loop_id: None,
                access_cap: None,
                start: false,
            })
            .await?;
        Ok(chain.chain.id)
    }

    /// Wait until `done` holds for chain `id`, and return it.
    async fn wait_until(
        &self,
        id: ChainId,
        what: &str,
        done: impl Fn(&ChainDetail) -> bool,
    ) -> anyhow::Result<ChainDetail> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let chain = self.service.store().chain(id).await?;
            if done(&chain) {
                return Ok(chain);
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}: {chain:#?}"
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
    /// at the end of the step that changed a chain or loop).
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

    /// The loop a started entry ran as.
    async fn entry_loop(&self, item: &ChainItem) -> anyhow::Result<ot_api::domain::Loop> {
        let id = item.entry.loop_id.context("the entry has no loop")?;
        self.service
            .store()
            .get_loop(id)
            .await?
            .context("the entry's loop is gone")
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.base.join("calls.log")).unwrap_or_default()
    }

    fn remote(&self) -> PathBuf {
        self.base.join("remote.git")
    }

    /// Let every later `MODE_FLAKY` call of the stand-in succeed.
    fn fix_flaky(&self) -> anyhow::Result<()> {
        std::fs::write(self.base.join("fixed"), "fixed\n")?;
        Ok(())
    }

    /// Stack queued entry `plan` of chain `id` on `parent` (`None`: start from main).
    async fn restack(
        &self,
        id: ChainId,
        plan: PlanId,
        parent: Option<PlanId>,
    ) -> anyhow::Result<()> {
        self.service
            .store()
            .chain_set_parent(id, plan, parent)
            .await?;
        Ok(())
    }

    /// Let every `MODE_GATE` call of the stand-in go on.
    fn open_gate(&self) -> anyhow::Result<()> {
        std::fs::write(self.base.join("gate"), "open\n")?;
        Ok(())
    }

    /// Wait until the stand-in has been called with `needle` in its arguments: the attempt has
    /// its worktree and base, and its agent is at work.
    async fn wait_for_call(&self, needle: &str) -> anyhow::Result<()> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        while !self.calls().contains(needle) {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "the stand-in was never called with {needle}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Ok(())
    }

    fn fake(&self) -> anyhow::Result<&Arc<ot_loop::FakeForge>> {
        self.service
            .fake_forge()
            .context("the service has no fake forge")
    }

    /// The latest attempt of plan `plan`.
    async fn last_run(&self, plan: PlanId) -> anyhow::Result<ot_api::domain::PlanRun> {
        self.service
            .store()
            .list_runs(plan)
            .await?
            .into_iter()
            .next()
            .context("the plan has no runs")
    }

    /// Everything the plan's output says, one chunk per line.
    async fn output(&self, plan: PlanId) -> anyhow::Result<String> {
        Ok(self
            .service
            .store()
            .list_output(plan, 0, None, 10_000)
            .await?
            .into_iter()
            .map(|chunk| chunk.content)
            .collect::<Vec<_>>()
            .join("\n"))
    }

    /// Whether `ancestor` is in `rev`'s history, in the primary checkout.
    fn is_ancestor(&self, ancestor: &str, rev: &str) -> anyhow::Result<bool> {
        let status = Command::new("git")
            .arg("-C")
            .arg(self.work())
            .args(["merge-base", "--is-ancestor", ancestor, rev])
            .status()?;
        Ok(status.success())
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

fn entry(queue: &ChainDetail, plan: PlanId) -> anyhow::Result<&ChainItem> {
    queue
        .entries
        .iter()
        .find(|item| item.entry.plan_id == plan)
        .context("no such entry")
}

fn state(queue: &ChainDetail, plan: PlanId) -> Option<ChainEntryState> {
    entry(queue, plan).ok().map(|item| item.entry.state)
}

fn branch(queue: &ChainDetail, plan: PlanId) -> anyhow::Result<String> {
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
    let id = rig.chain(&[a, b, c], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;

    let (ba, bb, bc) = (branch(&queue, a)?, branch(&queue, b)?, branch(&queue, c)?);
    for (plan, base_plan, base_branch, number) in [
        (a, None, "main", 1),
        (b, Some(a), ba.as_str(), 2),
        (c, Some(b), bb.as_str(), 3),
    ] {
        let item = entry(&queue, plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Done, "{item:#?}");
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
        // Each entry ran as a loop of its own, with the run as its attempt, settled with it.
        let looped = rig.entry_loop(item).await?;
        assert_eq!(looped.state, LoopState::Done, "{looped:#?}");
        assert_eq!(looped.settings.effort.as_deref(), Some("high"));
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

/// A disk check that always refuses.
#[derive(Debug)]
struct NoRoom;

impl DiskCheck for NoRoom {
    fn refusal(&self) -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
        Box::pin(async { Some("Disk space is low. No room here.".to_owned()) })
    }
}

#[tokio::test]
async fn a_refused_disk_check_fails_the_run_with_its_reason_and_starts_no_agent()
-> anyhow::Result<()> {
    let rig = Rig::with_disk_check(Arc::new(NoRoom)).await?;
    let a = rig.plan("First", "Write one").await?;
    let id = rig.chain(&[a], false, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the chain to stop", |q| {
            q.chain.state == ChainState::Stopped
        })
        .await?;

    assert_eq!(rig.last_run(a).await?.status, RunStatus::Failed);
    let refused = entry(&queue, a)?;
    assert_eq!(refused.entry.state, ChainEntryState::Failed);
    let reason = refused.entry.failure_reason.as_deref().unwrap_or_default();
    assert!(reason.contains("No room here."), "{reason}");
    assert_eq!(rig.calls(), "", "no agent started");
    Ok(())
}

#[tokio::test]
async fn unstacked_plans_all_start_from_and_target_main() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let main = rig.rev("main")?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    let id = rig.chain(&[a, b], false, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    for plan in [a, b] {
        let item = entry(&queue, plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Done);
        assert_eq!(item.entry.base_plan_id, None);
        assert_eq!(item.entry.base_branch.as_deref(), Some("main"));
        assert_eq!(rig.rev(&format!("{}~1", branch(&queue, plan)?))?, main);
    }
    let bases: Vec<String> = rig.pull_requests()?.into_iter().map(|pr| pr.1).collect();
    assert_eq!(bases, ["main", "main"]);
    Ok(())
}

#[tokio::test]
async fn a_failure_under_stop_stops_the_chain_there() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "MODE_FAIL this one").await?;
    let c = rig.plan("Third", "Write three").await?;
    let id = rig.chain(&[a, b, c], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the chain to stop", |q| {
            q.chain.state == ChainState::Stopped
        })
        .await?;
    assert_eq!(state(&queue, a), Some(ChainEntryState::Done));
    let failed = entry(&queue, b)?;
    assert_eq!(failed.entry.state, ChainEntryState::Failed);
    assert!(failed.entry.failure_reason.is_some());
    assert_eq!(state(&queue, c), Some(ChainEntryState::Queued));
    assert_eq!(queue.chain.stop_requested_at, None);
    // Give the runner a few polls: nothing more starts.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let later = rig.service.store().chain(id).await?;
    assert_eq!(state(&later, c), Some(ChainEntryState::Queued));
    assert_eq!(rig.service.store().list_runs(c).await?.len(), 0);
    rig.wait_holds(0).await?;
    Ok(())
}

/// A run that ends on a block its agent reported ships what came before it, but its entry is not
/// `DONE`: nothing may stack on partial work.
#[tokio::test]
async fn an_entry_whose_agent_reports_a_block_fails_and_keeps_its_pull_request()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    let store = rig.service.store();
    store
        .create_task(NewTask::new(a, "MODE_BLOCK this one"))
        .await?;
    let id = rig.chain(&[a, b], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    store.start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the chain to stop", |q| {
            q.chain.state == ChainState::Stopped
        })
        .await?;

    let run = rig.last_run(a).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    assert!(run.head_sha.is_some());
    let blocked = entry(&queue, a)?;
    assert_eq!(blocked.entry.state, ChainEntryState::Failed);
    let reason = blocked.entry.failure_reason.as_deref().unwrap_or_default();
    assert!(reason.contains("no access"), "{reason}");
    assert!(blocked.entry.pr_number.is_some());
    assert_eq!(blocked.entry.pr_number, run.pr_number);
    assert_eq!(state(&queue, b), Some(ChainEntryState::Queued));
    assert_eq!(store.list_runs(b).await?.len(), 0);
    // The work ledger has the pull request, though the run failed.
    let ledger = store.list_artifacts(a).await?;
    assert!(
        ledger
            .iter()
            .any(|found| found.pr_number == run.pr_number && found.run_id == Some(run.id)),
        "{ledger:#?}"
    );
    Ok(())
}

/// A tree of two branches off main, `x` with `x1` beneath it and `y` with `y1`, under `SKIP`:
/// `x` fails, which holds `x1`, while `y` and `y1` carry on to the end.
#[tokio::test]
async fn a_failure_in_one_branch_holds_only_its_subtree() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let x = rig.plan("X", "MODE_FAIL this one").await?;
    let x1 = rig.plan("X1", "Write x1").await?;
    let y = rig.plan("Y", "MODE_SLOW write y").await?;
    let y1 = rig.plan("Y1", "Write y1").await?;
    let id = rig.chain(&[x, x1, y, y1], true, OnFailure::Skip).await?;
    rig.restack(id, y, None).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.start_chain(id).await?;
    // Nothing is left to start: the failure holds x1, so the chain pauses for the user.
    let queue = rig
        .wait_until(id, "the chain to pause on the failure", |q| {
            q.chain.state == ChainState::Paused
        })
        .await?;
    let failed = entry(&queue, x)?;
    assert_eq!(failed.entry.state, ChainEntryState::Failed);
    assert!(failed.entry.failure_reason.is_some());
    assert_eq!(state(&queue, x1), Some(ChainEntryState::Queued));
    assert_eq!(store.list_runs(x1).await?.len(), 0);
    assert_eq!(state(&queue, y), Some(ChainEntryState::Done));
    let after = entry(&queue, y1)?;
    assert_eq!(after.entry.state, ChainEntryState::Done);
    let by = branch(&queue, y)?;
    assert_eq!(after.entry.base_plan_id, Some(y));
    assert_eq!(after.entry.base_branch.as_deref(), Some(by.as_str()));
    // Nothing more starts.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.list_runs(x1).await?.len(), 0);
    rig.wait_holds(0).await?;
    Ok(())
}

/// Retrying a failed entry and starting the chain again releases the subtree it held: the held
/// entry stacks on the retried one's new branch.
#[tokio::test]
async fn resuming_a_failed_entry_continues_its_held_subtree() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_FLAKY write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    let id = rig.chain(&[a, b], true, OnFailure::Skip).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the failure to hold the chain", |q| {
            q.chain.state == ChainState::Paused
        })
        .await?;
    assert_eq!(state(&queue, a), Some(ChainEntryState::Failed));
    assert_eq!(state(&queue, b), Some(ChainEntryState::Queued));
    assert_eq!(store.list_runs(b).await?.len(), 0);

    rig.fix_flaky()?;
    store.chain_retry(id, a).await?;
    store.start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    assert_eq!(state(&queue, a), Some(ChainEntryState::Done));
    assert_eq!(store.list_runs(a).await?.len(), 2);
    let second = entry(&queue, b)?;
    assert_eq!(second.entry.state, ChainEntryState::Done);
    let ba = branch(&queue, a)?;
    assert_eq!(second.entry.base_plan_id, Some(a));
    assert_eq!(second.entry.base_branch.as_deref(), Some(ba.as_str()));
    assert_eq!(
        rig.rev(&format!("{}~1", branch(&queue, b)?))?,
        rig.rev(&ba)?
    );
    Ok(())
}

/// Plans side by side off main all start at once, each in its own loop slot: with the default
/// three slots, three of four roots run and the fourth's attempt waits for a slot.
#[tokio::test]
async fn roots_run_at_once_within_the_slot_limit() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let mut roots = Vec::new();
    for n in 1..=4 {
        roots.push(
            rig.plan(&format!("Root {n}"), &format!("MODE_GATE write root {n}"))
                .await?,
        );
    }
    let id = rig.chain(&roots, false, OnFailure::Stop).await?;
    let store = rig.service.store();
    rig.start_workers().await?;
    store.start_chain(id).await?;
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let chain = store.chain(id).await?;
        let running = chain
            .entries
            .iter()
            .filter(|item| item.run_status == Some(RunStatus::InProgress))
            .count();
        if running == 3 {
            break;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for three roots to run at once: {chain:#?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let chain = store.chain(id).await?;
    // Every root began; the one beyond the slots waits as a queued run.
    assert!(
        chain
            .entries
            .iter()
            .all(|item| item.entry.state == ChainEntryState::Running),
        "{chain:#?}"
    );
    let waiting: Vec<_> = chain
        .entries
        .iter()
        .filter(|item| item.run_status == Some(RunStatus::Queued))
        .collect();
    assert_eq!(waiting.len(), 1, "{chain:#?}");

    rig.open_gate()?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    for plan in &roots {
        let item = entry(&queue, *plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Done);
        assert_eq!(item.entry.base_branch.as_deref(), Some("main"));
    }
    rig.wait_holds(0).await?;
    Ok(())
}

/// A tree `a` with `b` and `c` beneath it: neither child starts until `a` completes, and both
/// then branch from `a`'s branch and target it.
#[tokio::test]
async fn children_start_after_their_parent_completes_from_its_branch() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("Parent", "MODE_GATE write the parent").await?;
    let b = rig.plan("Left", "Write left").await?;
    let c = rig.plan("Right", "Write right").await?;
    let id = rig.chain(&[a, b, c], true, OnFailure::Stop).await?;
    rig.restack(id, c, Some(a)).await?;
    let store = rig.service.store();
    rig.start_workers().await?;
    store.start_chain(id).await?;
    rig.wait_for_call("write the parent").await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let queue = store.chain(id).await?;
    assert_eq!(state(&queue, a), Some(ChainEntryState::Running));
    for child in [b, c] {
        assert_eq!(state(&queue, child), Some(ChainEntryState::Queued));
        assert_eq!(store.list_runs(child).await?.len(), 0);
    }

    rig.open_gate()?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    let ba = branch(&queue, a)?;
    let parent_done = entry(&queue, a)?
        .entry
        .finished_at
        .context("the parent never finished")?;
    for child in [b, c] {
        let item = entry(&queue, child)?;
        assert_eq!(item.entry.state, ChainEntryState::Done, "{item:#?}");
        assert_eq!(item.entry.base_plan_id, Some(a));
        assert_eq!(item.entry.base_branch.as_deref(), Some(ba.as_str()));
        assert!(item.entry.started_at.is_some_and(|at| at >= parent_done));
        assert_eq!(
            rig.rev(&format!("{}~1", branch(&queue, child)?))?,
            rig.rev(&ba)?
        );
    }
    let prs = rig.pull_requests()?;
    assert_eq!(prs.len(), 3, "{prs:?}");
    for (branch, base, _) in &prs {
        let want = if *branch == ba { "main" } else { ba.as_str() };
        assert_eq!(base, want, "{prs:?}");
    }
    Ok(())
}

/// Under `STOP` a failure stops the whole chain: the other entries running side by side are
/// cancelled. They did not fail and the user stopped nothing, so they end `SKIPPED` with a
/// reason naming the failed plan, and their loops `STOPPED` with the same reason.
#[tokio::test]
async fn a_failure_under_stop_skips_every_other_running_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let x = rig.plan("X", "MODE_FAIL this one").await?;
    let y = rig.plan("Y", "MODE_HANG on this").await?;
    let z = rig.plan("Z", "MODE_HANG on this").await?;
    let id = rig.chain(&[x, y, z], false, OnFailure::Stop).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the stop to settle every entry", |q| {
            q.chain.state == ChainState::Stopped
                && q.running().is_none()
                && q.chain.stop_requested_at.is_none()
        })
        .await?;
    let failed = entry(&queue, x)?;
    assert_eq!(failed.entry.state, ChainEntryState::Failed);
    let own = failed
        .entry
        .failure_reason
        .as_deref()
        .context("no reason")?;
    assert!(!own.starts_with("skipped"), "{own}");
    assert_ne!(own, STOPPED_REASON);
    let failed_loop = store
        .get_loop(failed.entry.loop_id.context("no loop")?)
        .await?
        .context("loop gone")?;
    assert_eq!(failed_loop.state, LoopState::Failed);
    assert_eq!(failed_loop.failure_reason.as_deref(), Some(own));
    let cut_off = "skipped: the chain stopped after X failed";
    for plan in [y, z] {
        let item = entry(&queue, plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Skipped);
        assert_eq!(item.entry.failure_reason.as_deref(), Some(cut_off));
        assert_eq!(item.run_status, Some(RunStatus::Cancelled));
        let looped = store
            .get_loop(item.entry.loop_id.context("no loop")?)
            .await?
            .context("loop gone")?;
        assert_eq!(looped.state, LoopState::Stopped);
        assert_eq!(looped.failure_reason.as_deref(), Some(cut_off));
    }
    rig.wait_holds(0).await?;
    Ok(())
}

/// Delegate a loop of `plan` from the loop chain `id`'s entry `delegator` runs as, once that
/// entry's agent is at work. Returns the delegated loop.
async fn delegate_from_entry(
    rig: &Rig,
    id: ChainId,
    delegator: PlanId,
    plan: PlanId,
) -> anyhow::Result<LoopId> {
    let module = ot_api::OtApiServer::into_rpc(rig.service.clone());
    let queue = rig.service.store().chain(id).await?;
    let parent = entry(&queue, delegator)?
        .entry
        .loop_id
        .context("the delegator has no loop")?;
    let delegated = rpc(
        &module,
        "loop.delegate",
        serde_json::json!({ "planId": plan, "parentLoopId": parent }),
    )
    .await?;
    let looped = delegated["loop"]["id"]
        .as_str()
        .context("no loop id")?
        .parse()?;
    let queue = rig.service.store().chain(id).await?;
    let node = queue.delegated.first().context("no delegated node")?;
    assert_eq!(node.delegated_by, delegator, "{queue:#?}");
    assert_eq!(node.parent_loop_id, parent);
    assert_eq!(
        node.work,
        DelegatedWork::Loop {
            loop_id: looped,
            plan_id: plan
        }
    );
    Ok(looped)
}

/// A plan a running entry delegates is a node beneath it (decision 3). The entry stacked on the
/// delegator starts once the delegator completes, while the delegated plan still runs (decision
/// 4), and the chain is not finished until the delegated plan settles (decision 6).
#[tokio::test]
async fn a_stacked_entry_starts_while_its_parents_delegated_plan_runs() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let a = rig.plan("Parent", "MODE_GATE write the parent").await?;
    let b = rig.plan("Child", "Write the child").await?;
    let d = rig.plan("Delegated", "MODE_HANG delegated work").await?;
    let id = rig.chain(&[a, b], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    store.start_chain(id).await?;
    rig.wait_for_call("write the parent").await?;
    let delegated = delegate_from_entry(&rig, id, a, d).await?;
    rig.wait_for_call("delegated work").await?;
    let queue = store.chain(id).await?;
    assert_eq!(queue.delegated.len(), 1, "{queue:#?}");
    assert_eq!(queue.delegated[0].title, "Delegated");
    assert_eq!(queue.delegated[0].progress, DelegatedProgress::Running);
    assert_eq!(state(&queue, b), Some(ChainEntryState::Queued));

    rig.open_gate()?;
    let queue = rig
        .wait_until(id, "the stacked entry to complete", |q| {
            state(q, b) == Some(ChainEntryState::Done)
        })
        .await?;
    assert_eq!(state(&queue, a), Some(ChainEntryState::Done));
    let child = entry(&queue, b)?;
    assert_eq!(child.entry.base_plan_id, Some(a));
    let delegated_loop = store.get_loop(delegated).await?.context("loop gone")?;
    assert!(
        child
            .entry
            .started_at
            .is_some_and(|at| delegated_loop.finished_at.is_none_or(|end| at < end)),
        "the child started while the delegated plan ran: {queue:#?} {delegated_loop:#?}"
    );

    // Every entry has settled, but the delegated plan has not: the chain is not finished.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let queue = store.chain(id).await?;
    assert_eq!(queue.chain.state, ChainState::Running, "{queue:#?}");
    assert_eq!(queue.delegated[0].progress, DelegatedProgress::Running);
    assert_eq!(queue.progress(), TreeProgress::Running);
    assert!(!queue.needs_you());

    // Once it settles, the chain finishes.
    store.stop_loop(delegated, Some("enough")).await?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    assert_eq!(queue.delegated[0].progress, DelegatedProgress::Failed);
    assert_eq!(queue.progress(), TreeProgress::Settled);
    rig.wait_holds(0).await?;
    Ok(())
}

/// A delegated plan that fails holds nothing, not even under `STOP`: the entry stacked on its
/// delegator still runs and the chain carries on, but it needs the user (decision 5).
#[tokio::test]
async fn a_failed_delegated_plan_holds_nothing_and_needs_you() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let a = rig.plan("Parent", "MODE_GATE write the parent").await?;
    let b = rig.plan("Child", "Write the child").await?;
    let d = rig.plan("Delegated", "MODE_FAIL delegated work").await?;
    let id = rig.chain(&[a, b], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    store.start_chain(id).await?;
    rig.wait_for_call("write the parent").await?;
    delegate_from_entry(&rig, id, a, d).await?;
    let queue = rig
        .wait_until(id, "the delegated plan to fail", |q| {
            q.delegated
                .first()
                .is_some_and(|n| n.progress == DelegatedProgress::Failed)
        })
        .await?;
    assert_eq!(queue.chain.state, ChainState::Running, "{queue:#?}");
    assert!(queue.needs_you());
    assert!(queue.delegated[0].failure_reason.is_some());
    assert_eq!(state(&queue, a), Some(ChainEntryState::Running));
    assert_eq!(state(&queue, b), Some(ChainEntryState::Queued));
    assert!(held_entries(&queue.nodes()).is_empty());

    rig.open_gate()?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    assert_eq!(state(&queue, a), Some(ChainEntryState::Done));
    let child = entry(&queue, b)?;
    assert_eq!(child.entry.state, ChainEntryState::Done);
    assert_eq!(child.entry.base_plan_id, Some(a));
    assert!(queue.needs_you(), "the failure still waits for the user");
    assert_eq!(queue.progress(), TreeProgress::Settled);
    Ok(())
}

/// Pause lets every running entry finish and starts nothing more: roots `a` and `b` run, `c`
/// beneath `a` waits until the chain is started again.
#[tokio::test]
async fn pause_lets_the_running_plans_finish_then_holds() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_GATE write one").await?;
    let b = rig.plan("Second", "MODE_GATE write two").await?;
    let c = rig.plan("Third", "Write three").await?;
    let id = rig.chain(&[a, c, b], true, OnFailure::Stop).await?;
    rig.restack(id, b, None).await?;
    let store = rig.service.store();
    rig.start_workers().await?;
    store.start_chain(id).await?;
    rig.wait_until(id, "both roots to run", |q| {
        state(q, a) == Some(ChainEntryState::Running)
            && state(q, b) == Some(ChainEntryState::Running)
    })
    .await?;
    rig.wait_holds(1).await?;
    let pausing = store.pause_chain(id).await?;
    assert_eq!(pausing.chain.state, ChainState::Pausing);
    rig.open_gate()?;
    let queue = rig
        .wait_until(id, "the chain to pause", |q| {
            q.chain.state == ChainState::Paused
        })
        .await?;
    assert_eq!(state(&queue, a), Some(ChainEntryState::Done));
    assert_eq!(state(&queue, b), Some(ChainEntryState::Done));
    assert_eq!(state(&queue, c), Some(ChainEntryState::Queued));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.list_runs(c).await?.len(), 0);
    rig.wait_holds(0).await?;
    // Start resumes it: the third stacks on its parent, the first.
    store.start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    assert_eq!(entry(&queue, c)?.entry.base_plan_id, Some(a));
    Ok(())
}

#[tokio::test]
async fn stop_cancels_every_running_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_HANG on one").await?;
    let b = rig.plan("Second", "MODE_HANG on two").await?;
    let id = rig.chain(&[a, b], false, OnFailure::Skip).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.start_chain(id).await?;
    rig.wait_until(id, "both runs to start", |q| {
        q.entries
            .iter()
            .all(|item| item.run_status == Some(RunStatus::InProgress))
    })
    .await?;
    let stopped = store.stop_chain(id).await?;
    assert!(stopped.chain.stop_requested_at.is_some());
    let queue = rig
        .wait_until(id, "every entry to settle", |q| {
            q.running().is_none() && q.chain.stop_requested_at.is_none()
        })
        .await?;
    assert_eq!(queue.chain.state, ChainState::Stopped);
    for plan in [a, b] {
        let item = entry(&queue, plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Failed);
        assert_eq!(item.entry.failure_reason.as_deref(), Some(STOPPED_REASON));
        assert_eq!(item.run_status, Some(RunStatus::Cancelled));
    }
    Ok(())
}

#[tokio::test]
async fn stop_mid_run_cancels_the_run_and_settles_the_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_HANG on this").await?;
    let b = rig.plan("Second", "Write two").await?;
    let id = rig.chain(&[a, b], true, OnFailure::Skip).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the run to start", |q| {
            q.running()
                .is_some_and(|item| item.run_status == Some(RunStatus::InProgress))
        })
        .await?;
    let run_id = entry(&queue, a)?.entry.run_id.context("no run")?;
    let stopped = store.stop_chain(id).await?;
    assert_eq!(stopped.chain.state, ChainState::Stopped);
    assert!(stopped.chain.stop_requested_at.is_some());
    let queue = rig
        .wait_until(id, "the entry to settle", |q| {
            state(q, a) == Some(ChainEntryState::Failed)
        })
        .await?;
    let item = entry(&queue, a)?;
    assert_eq!(item.entry.failure_reason.as_deref(), Some(STOPPED_REASON));
    assert_eq!(queue.chain.state, ChainState::Stopped);
    assert_eq!(queue.chain.stop_requested_at, None);
    let run = store.get_run(run_id).await?.context("run gone")?;
    assert_eq!(run.status, RunStatus::Cancelled);
    assert!(run.cancel_requested_at.is_some());
    assert_eq!(state(&queue, b), Some(ChainEntryState::Queued));
    assert_eq!(store.list_runs(b).await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn a_stale_run_stops_the_chain() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_HANG on this").await?;
    let b = rig.plan("Second", "Write two").await?;
    // Even under SKIP: contact with the run was lost, so the user is needed.
    let id = rig.chain(&[a, b], true, OnFailure::Skip).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.start_chain(id).await?;
    let queue = rig
        .wait_until(id, "the run to start", |q| {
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
        .wait_until(id, "the chain to stop", |q| {
            q.chain.state == ChainState::Stopped
        })
        .await?;
    let item = entry(&queue, a)?;
    assert_eq!(item.entry.state, ChainEntryState::Failed);
    assert_eq!(
        item.entry.failure_reason.as_deref(),
        Some("stale: no heartbeat")
    );
    assert_eq!(item.run_status, Some(RunStatus::Stale));
    assert_eq!(state(&queue, b), Some(ChainEntryState::Queued));
    assert_eq!(store.list_runs(b).await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn a_restart_mid_chain_pauses_every_chain_and_never_reruns_an_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    let c = rig.plan("Third", "Write three").await?;
    let d = rig.plan("Fourth", "Write four").await?;
    let first = rig.chain(&[a, b], true, OnFailure::Stop).await?;
    let second = rig.chain(&[c, d], true, OnFailure::Skip).await?;
    let idle = rig.chain(&[], true, OnFailure::Stop).await?;
    // The first otd begins each chain's first entry, then dies before any worker ran a job.
    rig.service.store().start_chain(first).await?;
    rig.service.store().start_chain(second).await?;
    rig.service.chain_step().await?;
    let mut interrupted = Vec::new();
    for (id, plan) in [(first, a), (second, c)] {
        let before = rig.service.store().chain(id).await?;
        assert_eq!(state(&before, plan), Some(ChainEntryState::Running));
        let item = entry(&before, plan)?;
        interrupted.push((id, plan, item.entry.run_id.context("no run")?, item.clone()));
    }

    // The next otd opens the same data folder and starts its workers.
    let service = Rig::open(&rig.base, &rig.power, Arc::new(AssumeRoom)).await?;
    let (shutdown, _) = watch::channel(false);
    service.spawn_worker(shutdown.subscribe()).await?;
    let store = service.store();
    for (id, plan, _, _) in &interrupted {
        let chain = store.chain(*id).await?;
        assert_eq!(chain.chain.state, ChainState::Paused, "{chain:#?}");
        let item = entry(&chain, *plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Failed);
        assert!(item.entry.interrupted_at.is_some());
        assert_eq!(
            item.entry.failure_reason.as_deref(),
            Some(ot_store::INTERRUPTED_REASON)
        );
        let looped = store
            .get_loop(item.entry.loop_id.context("no loop")?)
            .await?
            .context("loop gone")?;
        assert_eq!(looped.state, LoopState::Failed);
        assert_eq!(
            looped.failure_reason.as_deref(),
            Some(ot_store::INTERRUPTED_REASON)
        );
    }
    // A chain that was not mid-run is left alone.
    assert_eq!(store.chain(idle).await?.chain.state, ChainState::Idle);
    assert_eq!(
        state(&store.chain(first).await?, b),
        Some(ChainEntryState::Queued)
    );
    assert_eq!(
        state(&store.chain(second).await?, d),
        Some(ChainEntryState::Queued)
    );
    // The worker claims the old jobs and finds their runs settled: no agent runs, nothing reruns.
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (id, plan, run_id, _) in &interrupted {
        let run = store.get_run(*run_id).await?.context("run gone")?;
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(store.list_runs(*plan).await?.len(), 1);
        assert_eq!(store.chain(*id).await?.chain.state, ChainState::Paused);
    }
    assert_eq!(store.list_runs(b).await?.len(), 0);
    assert_eq!(store.list_runs(d).await?.len(), 0);
    assert!(
        !rig.calls().contains("Write one") && !rig.calls().contains("Write three"),
        "an interrupted entry's agent ran: {}",
        rig.calls()
    );
    let _ = shutdown.send(true);
    Ok(())
}

/// A restart while two roots of one chain run (`a`, and `b` with `c` beneath it) marks both
/// interrupted, settles both attempts, and pauses the chain; retrying them and starting the chain
/// runs each again, and then `c`, to the end.
#[tokio::test]
async fn a_restart_mid_run_recovers_every_running_entry() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    let c = rig.plan("Third", "Write three").await?;
    let id = rig.chain(&[a, b, c], true, OnFailure::Stop).await?;
    rig.restack(id, b, None).await?;
    // The first otd begins both roots, then dies before any worker ran a job.
    rig.service.store().start_chain(id).await?;
    rig.service.chain_step().await?;
    let before = rig.service.store().chain(id).await?;
    let mut runs = Vec::new();
    for plan in [a, b] {
        assert_eq!(state(&before, plan), Some(ChainEntryState::Running));
        runs.push(entry(&before, plan)?.entry.run_id.context("no run")?);
    }
    assert_eq!(state(&before, c), Some(ChainEntryState::Queued));

    let service = Rig::open(&rig.base, &rig.power, Arc::new(AssumeRoom)).await?;
    let (shutdown, _) = watch::channel(false);
    service.spawn_worker(shutdown.subscribe()).await?;
    let store = service.store();
    let chain = store.chain(id).await?;
    assert_eq!(chain.chain.state, ChainState::Paused, "{chain:#?}");
    for (plan, run_id) in [a, b].into_iter().zip(runs) {
        let item = entry(&chain, plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Failed);
        assert!(item.entry.interrupted_at.is_some());
        let run = store.get_run(run_id).await?.context("run gone")?;
        assert_eq!(run.status, RunStatus::Failed);
    }
    assert_eq!(state(&chain, c), Some(ChainEntryState::Queued));

    // Retried and started again, every interrupted entry and the one beneath them run.
    store.chain_retry(id, a).await?;
    store.chain_retry(id, b).await?;
    store.start_chain(id).await?;
    let deadline = tokio::time::Instant::now() + PATIENCE;
    let queue = loop {
        let chain = store.chain(id).await?;
        if chain.chain.state == ChainState::Idle {
            break chain;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for the chain to drain: {chain:#?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    for plan in [a, b, c] {
        assert_eq!(
            state(&queue, plan),
            Some(ChainEntryState::Done),
            "{queue:#?}"
        );
    }
    assert_eq!(entry(&queue, c)?.entry.base_plan_id, Some(b));
    let _ = shutdown.send(true);
    Ok(())
}

#[tokio::test]
async fn chains_run_side_by_side_and_stack_only_within_themselves() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let main = rig.rev("main")?;
    let a = rig.plan("First", "MODE_SLOW write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    let c = rig.plan("Third", "MODE_SLOW write three").await?;
    let d = rig.plan("Fourth", "Write four").await?;
    let first = rig.chain(&[a, b], true, OnFailure::Stop).await?;
    let second = rig.chain(&[c, d], true, OnFailure::Stop).await?;
    let store = rig.service.store();
    rig.start_workers().await?;
    store.start_chain(first).await?;
    store.start_chain(second).await?;
    // Both first entries are under way at once: neither chain waits for the other.
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let (x, y) = (store.chain(first).await?, store.chain(second).await?);
        if state(&x, a) == Some(ChainEntryState::Running)
            && state(&y, c) == Some(ChainEntryState::Running)
        {
            break;
        }
        ensure!(
            state(&x, a) == Some(ChainEntryState::Queued)
                || state(&x, a) == Some(ChainEntryState::Running),
            "the first chain finished its first entry before the second began: {x:#?} {y:#?}"
        );
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for both chains to run"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // One hold for the daemon, however many chains run.
    rig.wait_holds(1).await?;
    let x = rig
        .wait_until(first, "the first chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    let y = rig
        .wait_until(second, "the second chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    // Each chain's second entry stacks on its own first, never on the other chain's.
    for (chain, head, tail) in [(&x, a, b), (&y, c, d)] {
        assert_eq!(state(chain, head), Some(ChainEntryState::Done));
        assert_eq!(entry(chain, head)?.entry.base_plan_id, None);
        assert_eq!(
            entry(chain, head)?.entry.base_branch.as_deref(),
            Some("main")
        );
        assert_eq!(rig.rev(&format!("{}~1", branch(chain, head)?))?, main);
        let item = entry(chain, tail)?;
        assert_eq!(item.entry.state, ChainEntryState::Done);
        assert_eq!(item.entry.base_plan_id, Some(head));
        let base = branch(chain, head)?;
        assert_eq!(item.entry.base_branch.as_deref(), Some(base.as_str()));
        assert_eq!(
            rig.rev(&format!("{}~1", branch(chain, tail)?))?,
            rig.rev(&base)?
        );
    }
    rig.wait_holds(0).await?;
    Ok(())
}

#[tokio::test]
async fn the_mac_is_held_awake_while_any_loop_is_active() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let p = rig.plan("Alone", "Write one").await?;
    let q = rig.plan("Waiting", "Write two").await?;
    // A loop no chain drives, running an attempt its agent registered itself.
    let alone = store
        .create_loop(ot_store::NewLoop {
            plan_id: p,
            parent_loop_id: None,
            overrides: ot_api::domain::LoopOverrides::default(),
            access_cap: None,
        })
        .await?;
    let run = store
        .register_run(p, "claude".to_owned(), None, None)
        .await?;
    store.begin_loop_attempt(alone.id, run.id).await?;
    // A loop waiting for a slot counts too.
    let waiting = store
        .create_loop(ot_store::NewLoop {
            plan_id: q,
            parent_loop_id: None,
            overrides: ot_api::domain::LoopOverrides::default(),
            access_cap: None,
        })
        .await?;
    rig.service.chain_step().await?;
    assert_eq!(rig.power.holds(), 1);
    rig.service.chain_step().await?;
    assert_eq!(rig.power.holds(), 1, "a second step takes no second hold");

    // The attempt settles: its loop settles with it.
    store
        .settle_run(run.id, RunStatus::Completed, None, None, None, None)
        .await?;
    rig.service.chain_step().await?;
    let done = store.get_loop(alone.id).await?.context("loop gone")?;
    assert_eq!(done.state, LoopState::Done);
    assert_eq!(rig.power.holds(), 1, "the waiting loop still holds the Mac");

    // The waiting loop is held back: nothing is active, so the Mac is let go.
    store.pause_loop(waiting.id).await?;
    rig.service.chain_step().await?;
    assert_eq!(rig.power.holds(), 0);
    Ok(())
}

#[tokio::test]
async fn stopping_a_loop_no_chain_drives_cancels_its_attempt() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let p = rig.plan("Alone", "Write one").await?;
    let looped = store
        .create_loop(ot_store::NewLoop {
            plan_id: p,
            parent_loop_id: None,
            overrides: ot_api::domain::LoopOverrides::default(),
            access_cap: None,
        })
        .await?;
    let run = store
        .register_run(p, "claude".to_owned(), None, None)
        .await?;
    store.begin_loop_attempt(looped.id, run.id).await?;
    store.stop_loop(looped.id, Some("enough")).await?;
    rig.service.chain_step().await?;
    let cancelled = store.get_run(run.id).await?.context("run gone")?;
    assert!(cancelled.cancel_requested_at.is_some());
    // Settling the cancelled attempt leaves the loop stopped, and the Mac is let go.
    store
        .settle_run(run.id, RunStatus::Cancelled, None, None, None, None)
        .await?;
    rig.service.chain_step().await?;
    let stopped = store.get_loop(looped.id).await?.context("loop gone")?;
    assert_eq!(stopped.state, LoopState::Stopped);
    assert_eq!(rig.power.holds(), 0);
    Ok(())
}

/// Stop the loop chain `id`'s entry `plan` runs as, through `loop.stop`, and return its run as
/// the call left it.
async fn stop_entry_loop(
    rig: &Rig,
    id: ChainId,
    plan: PlanId,
) -> anyhow::Result<ot_api::domain::PlanRun> {
    let queue = rig.service.store().chain(id).await?;
    let loop_id = entry(&queue, plan)?.entry.loop_id.context("no loop")?;
    let module = ot_api::OtApiServer::into_rpc(rig.service.clone());
    let stopped = rpc(&module, "loop.stop", serde_json::json!({ "id": loop_id })).await?;
    assert_eq!(stopped["state"], "STOPPED");
    rig.last_run(plan).await
}

/// A started chain of four gated roots, one more than the slots: returns it, the three plans at
/// the gate and the one whose run is queued.
async fn three_running_one_queued(
    rig: &Rig,
    on_failure: OnFailure,
) -> anyhow::Result<(ChainId, Vec<PlanId>, PlanId)> {
    let mut roots = Vec::new();
    for n in 1..=4 {
        roots.push(
            rig.plan(&format!("Root {n}"), &format!("MODE_GATE write root {n}"))
                .await?,
        );
    }
    let id = rig.chain(&roots, false, on_failure).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    let in_status = |q: &ChainDetail, status| -> Vec<PlanId> {
        q.entries
            .iter()
            .filter(|item| item.run_status == Some(status))
            .map(|item| item.entry.plan_id)
            .collect()
    };
    let queue = rig
        .wait_until(id, "three runs to start and one to wait", |q| {
            in_status(q, RunStatus::InProgress).len() == 3
                && in_status(q, RunStatus::Queued).len() == 1
                && q.entries
                    .iter()
                    .all(|item| item.entry.state == ChainEntryState::Running)
        })
        .await?;
    let waiting = in_status(&queue, RunStatus::Queued)[0];
    Ok((id, in_status(&queue, RunStatus::InProgress), waiting))
}

#[tokio::test]
async fn stopping_a_chained_loop_cancels_its_queued_run_and_the_rest_carry_on_under_skip()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let (id, running, waiting) = three_running_one_queued(&rig, OnFailure::Skip).await?;
    let run = stop_entry_loop(&rig, id, waiting).await?;
    assert_eq!(run.status, RunStatus::Cancelled, "before loop.stop returns");
    rig.wait_until(id, "the stopped entry to settle", |q| {
        state(q, waiting) == Some(ChainEntryState::Failed)
    })
    .await?;
    rig.open_gate()?;
    let queue = rig
        .wait_until(id, "the other entries to finish", |q| q.running().is_none())
        .await?;
    for plan in running {
        assert_eq!(state(&queue, plan), Some(ChainEntryState::Done));
    }
    let item = entry(&queue, waiting)?;
    assert_eq!(item.entry.failure_reason.as_deref(), Some(STOPPED_REASON));
    assert_eq!(rig.entry_loop(item).await?.state, LoopState::Stopped);
    let run = rig.last_run(waiting).await?;
    assert_eq!(run.status, RunStatus::Cancelled);
    assert_eq!(run.attempts, 0, "the run never started");
    Ok(())
}

#[tokio::test]
async fn stopping_a_chained_loop_stops_the_chain_under_stop() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let (id, running, waiting) = three_running_one_queued(&rig, OnFailure::Stop).await?;
    let run = stop_entry_loop(&rig, id, waiting).await?;
    assert_eq!(run.status, RunStatus::Cancelled);
    let queue = rig
        .wait_until(id, "the chain to stop and every entry to settle", |q| {
            q.chain.state == ChainState::Stopped && q.running().is_none()
        })
        .await?;
    let stopped = entry(&queue, waiting)?;
    assert_eq!(stopped.entry.state, ChainEntryState::Failed);
    assert_eq!(
        stopped.entry.failure_reason.as_deref(),
        Some(STOPPED_REASON)
    );
    let cut_off = format!(
        "skipped: the chain stopped after {} was stopped",
        stopped.title
    );
    for plan in running {
        let item = entry(&queue, plan)?;
        assert_eq!(item.entry.state, ChainEntryState::Skipped);
        assert_eq!(item.entry.failure_reason.as_deref(), Some(cut_off.as_str()));
        assert_eq!(item.run_status, Some(RunStatus::Cancelled));
    }
    Ok(())
}

#[tokio::test]
async fn stopping_a_chained_loop_cancels_its_running_run() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_HANG on one").await?;
    let b = rig.plan("Second", "MODE_GATE write two").await?;
    let id = rig.chain(&[a, b], false, OnFailure::Skip).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    rig.wait_until(id, "both runs to start", |q| {
        q.entries
            .iter()
            .all(|item| item.run_status == Some(RunStatus::InProgress))
    })
    .await?;
    let run = stop_entry_loop(&rig, id, a).await?;
    assert!(run.cancel_requested_at.is_some());
    let queue = rig
        .wait_until(id, "the stopped entry to settle", |q| {
            state(q, a) == Some(ChainEntryState::Failed)
        })
        .await?;
    let item = entry(&queue, a)?;
    assert_eq!(item.entry.failure_reason.as_deref(), Some(STOPPED_REASON));
    assert_eq!(item.run_status, Some(RunStatus::Cancelled));
    assert_eq!(queue.chain.state, ChainState::Running);
    assert_eq!(state(&queue, b), Some(ChainEntryState::Running));
    rig.open_gate()?;
    rig.wait_until(id, "the other entry to finish", |q| {
        state(q, b) == Some(ChainEntryState::Done)
    })
    .await?;
    Ok(())
}

/// No worker runs here, so only `loop.stop` itself can cancel the delegated chain's queued run.
#[tokio::test]
async fn stopping_a_loop_with_its_children_cancels_a_delegated_chains_queued_run()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let module = ot_api::OtApiServer::into_rpc(rig.service.clone());
    let root = rig.plan("Root", "Write the root").await?;
    let child = rig.plan("Child", "Write the child").await?;
    let started = rpc(
        &module,
        "loop.start",
        serde_json::json!({ "planId": root, "driver": "claude" }),
    )
    .await?;
    let root_loop = started["loop"]["id"].clone();
    let chain = rpc(
        &module,
        "chain.delegate",
        serde_json::json!({ "parentLoopId": root_loop, "name": "Follow-up", "planIds": [child] }),
    )
    .await?;
    let id: ChainId = chain["id"].as_str().context("no chain id")?.parse()?;
    rig.service.chain_step().await?;
    assert_eq!(rig.last_run(child).await?.status, RunStatus::Queued);

    rpc(
        &module,
        "loop.stop",
        serde_json::json!({ "id": root_loop, "stopChildren": true }),
    )
    .await?;
    assert_eq!(rig.last_run(child).await?.status, RunStatus::Cancelled);
    rig.service.chain_step().await?;
    let queue = store.chain(id).await?;
    let item = entry(&queue, child)?;
    assert_eq!(item.entry.state, ChainEntryState::Failed);
    assert_eq!(item.entry.failure_reason.as_deref(), Some(STOPPED_REASON));
    assert_eq!(queue.chain.state, ChainState::Stopped);
    Ok(())
}

/// A chain of two stacked plans whose second waits at the gate: returns the plans, the chain and
/// the first plan's branch once the second's agent is at work, stacked on it.
async fn stacked_pair_at_the_gate(
    rig: &Rig,
    second_task: &str,
) -> anyhow::Result<(PlanId, PlanId, ChainId, String)> {
    let a = rig.plan("First", "Write the first file").await?;
    let b = rig.plan("Second", second_task).await?;
    let id = rig.chain(&[a, b], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    rig.wait_for_call("MODE_GATE").await?;
    let chain = rig.service.store().chain(id).await?;
    let ba = branch(&chain, a)?;
    let second = entry(&chain, b)?;
    assert_eq!(second.entry.state, ChainEntryState::Running);
    assert_eq!(second.entry.base_plan_id, Some(a));
    assert_eq!(second.entry.base_branch.as_deref(), Some(ba.as_str()));
    let run = rig.last_run(b).await?;
    assert_eq!(run.base_branch.as_deref(), Some(ba.as_str()));
    assert_eq!(run.base_sha, Some(rig.rev(&ba)?));
    Ok((a, b, id, ba))
}

#[tokio::test]
async fn a_base_whose_pull_request_merged_before_begin_is_not_stacked_on() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let main = rig.rev("main")?;
    // The first plan's draft will be #1; the forge reports it merged as soon as anyone asks.
    rig.fake()?
        .set_pull_request_state(1, ot_loop::PullRequestState::Merged);
    let a = rig.plan("First", "Write one").await?;
    let b = rig.plan("Second", "Write two").await?;
    let id = rig.chain(&[a, b], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    rig.service.store().start_chain(id).await?;
    let chain = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    let second = entry(&chain, b)?;
    assert_eq!(second.entry.state, ChainEntryState::Done, "{second:#?}");
    // The lineage is kept; the base is the default branch.
    assert_eq!(second.entry.base_plan_id, Some(a));
    assert_eq!(second.entry.base_branch.as_deref(), Some("main"));
    let (ba, bb) = (branch(&chain, a)?, branch(&chain, b)?);
    assert_eq!(rig.rev(&format!("{bb}~1"))?, main);
    assert!(!rig.is_ancestor(&rig.rev(&ba)?, &bb)?);
    assert_eq!(
        rig.pull_requests()?,
        vec![(ba, "main".to_owned(), true), (bb, "main".to_owned(), true)]
    );
    assert!(rig.fake()?.asked().contains(&1));
    Ok(())
}

#[tokio::test]
async fn a_base_squash_merged_mid_run_is_retargeted_at_pull_request_time() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let (a, b, id, ba) = stacked_pair_at_the_gate(&rig, "MODE_GATE write the second").await?;
    let a_head = rig.rev(&ba)?;
    // #1 is squash-merged: main on the remote gains one new commit with the first plan's tree,
    // so the first plan's own commit never reaches main's history.
    let work = rig.work();
    let squash = git_in(
        &work,
        &[
            "commit-tree",
            &format!("{ba}^{{tree}}"),
            "-p",
            "main",
            "-m",
            "feat: first (#1)",
        ],
    )?;
    git_in(
        &work,
        &["push", "-q", "origin", &format!("{squash}:refs/heads/main")],
    )?;
    rig.fake()?
        .set_pull_request_state(1, ot_loop::PullRequestState::Merged);
    rig.open_gate()?;
    let chain = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    let second = entry(&chain, b)?;
    assert_eq!(second.entry.state, ChainEntryState::Done, "{second:#?}");
    assert_eq!(second.entry.base_plan_id, Some(a));
    assert_eq!(second.entry.base_branch.as_deref(), Some("main"));
    let bb = branch(&chain, b)?;
    // Only the second plan's own commit remains, on top of the squash.
    assert_eq!(rig.rev(&format!("{bb}~1"))?, squash);
    assert!(!rig.is_ancestor(&a_head, &bb)?);
    assert_eq!(
        rig.pull_requests()?,
        vec![(ba, "main".to_owned(), true), (bb, "main".to_owned(), true)]
    );
    let run = rig.last_run(b).await?;
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.base_branch.as_deref(), Some("origin/main"));
    assert_eq!(run.base_sha.as_deref(), Some(squash.as_str()));
    let output = rig.output(b).await?;
    assert!(output.contains("merged as pull request #1"), "{output}");
    assert!(output.contains("[loop] retargeted"), "{output}");
    Ok(())
}

/// No default branch is recorded for the repository and the forge names none: the retarget
/// falls back to the branch `origin/HEAD` points at instead of failing a finished run.
#[tokio::test]
async fn a_retarget_without_a_recorded_default_branch_follows_the_remote_head() -> anyhow::Result<()>
{
    let rig = Rig::new().await?;
    let store = rig.service.store();
    for repository in store.list_repositories(false).await? {
        let patch = RepositoryPatch {
            name: None,
            default_branch: Patch::Clear,
        };
        store.update_repository(repository.id, patch).await?;
    }
    git_in(&rig.work(), &["remote", "set-head", "origin", "main"])?;
    let main = rig.rev("main")?;
    let (a, b, id, ba) = stacked_pair_at_the_gate(&rig, "MODE_GATE write the second").await?;
    let a_head = rig.rev(&ba)?;
    rig.fake()?
        .set_pull_request_state(1, ot_loop::PullRequestState::Merged);
    rig.open_gate()?;
    let chain = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    let second = entry(&chain, b)?;
    assert_eq!(second.entry.state, ChainEntryState::Done, "{second:#?}");
    assert_eq!(state(&chain, a), Some(ChainEntryState::Done));
    let bb = branch(&chain, b)?;
    assert_eq!(rig.rev(&format!("{bb}~1"))?, main);
    assert!(!rig.is_ancestor(&a_head, &bb)?);
    let bases: Vec<String> = rig.pull_requests()?.into_iter().map(|pr| pr.1).collect();
    assert_eq!(bases, ["main", "main"]);
    let output = rig.output(b).await?;
    assert!(output.contains("[loop] retargeted"), "{output}");
    Ok(())
}

/// The first plan's branch was pushed, then deleted on the remote (and, with `locally`, in the
/// primary checkout too) while the second ran on it; the forge says nothing about #1.
async fn a_deleted_base_branch_is_retargeted(locally: bool) -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let main = rig.rev("main")?;
    let (a, b, id, ba) = stacked_pair_at_the_gate(&rig, "MODE_GATE write the second").await?;
    let a_head = rig.rev(&ba)?;
    let work = rig.work();
    git_in(&work, &["push", "-q", "origin", &ba])?;
    git_in(&rig.remote(), &["branch", "-D", &ba])?;
    if locally {
        let worktree = rig
            .last_run(a)
            .await?
            .checkout
            .context("the first plan's run has no worktree")?;
        // The second plan's run may have taken the first one's worktree over (a warm worktree
        // per loop slot) and moved it to its own folder name, leaving the branch checked out
        // nowhere; only a worktree still there and on it is the first plan's to remove.
        let path = Path::new(&worktree);
        if path.is_dir() && git_in(path, &["branch", "--show-current"])?.trim() == ba {
            git_in(&work, &["worktree", "remove", "--force", &worktree])?;
        }
        git_in(&work, &["branch", "-D", &ba])?;
    }
    rig.open_gate()?;
    let chain = rig
        .wait_until(id, "the chain to drain", |q| {
            q.chain.state == ChainState::Idle
        })
        .await?;
    let second = entry(&chain, b)?;
    assert_eq!(second.entry.state, ChainEntryState::Done, "{second:#?}");
    assert_eq!(second.entry.base_plan_id, Some(a));
    assert_eq!(second.entry.base_branch.as_deref(), Some("main"));
    let bb = branch(&chain, b)?;
    assert_eq!(rig.rev(&format!("{bb}~1"))?, main);
    assert!(!rig.is_ancestor(&a_head, &bb)?);
    let bases: Vec<String> = rig.pull_requests()?.into_iter().map(|pr| pr.1).collect();
    assert_eq!(bases, ["main", "main"]);
    let output = rig.output(b).await?;
    let why = if locally {
        "was deleted:"
    } else {
        "was deleted from origin"
    };
    assert!(output.contains(why), "{output}");
    Ok(())
}

#[tokio::test]
async fn a_base_branch_deleted_locally_and_on_the_remote_mid_run_is_retargeted()
-> anyhow::Result<()> {
    a_deleted_base_branch_is_retargeted(true).await
}

#[tokio::test]
async fn a_base_branch_deleted_on_the_remote_mid_run_is_retargeted() -> anyhow::Result<()> {
    a_deleted_base_branch_is_retargeted(false).await
}

#[tokio::test]
async fn a_conflicting_retarget_fails_without_opening_a_pull_request() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let (a, b, id, ba) =
        stacked_pair_at_the_gate(&rig, "MODE_GATE MODE_CONFLICT write the shared file").await?;
    // main moves on with its own `shared.txt`, and #1 merges.
    let scratch = rig.base.join("scratch");
    git_in(
        &rig.base,
        &[
            "clone",
            "-q",
            &rig.remote().to_string_lossy(),
            &scratch.to_string_lossy(),
        ],
    )?;
    std::fs::write(scratch.join("shared.txt"), "from main\n")?;
    git_in(&scratch, &["add", "-A"])?;
    git_in(&scratch, &["commit", "-q", "-m", "feat: shared on main"])?;
    git_in(&scratch, &["push", "-q", "origin", "HEAD:main"])?;
    rig.fake()?
        .set_pull_request_state(1, ot_loop::PullRequestState::Merged);
    rig.open_gate()?;
    let chain = rig
        .wait_until(id, "the chain to stop", |q| {
            q.chain.state == ChainState::Stopped
        })
        .await?;
    assert_eq!(state(&chain, a), Some(ChainEntryState::Done));
    let second = entry(&chain, b)?;
    assert_eq!(second.entry.state, ChainEntryState::Failed);
    let reason = second.entry.failure_reason.clone().unwrap_or_default();
    assert!(reason.contains(&ba), "{reason}");
    assert!(reason.contains("merged as pull request #1"), "{reason}");
    assert!(reason.contains("conflicted"), "{reason}");
    // No pull request with the wrong base, and the branch is left as it was, no rebase open.
    assert_eq!(rig.pull_requests()?.len(), 1);
    let run = rig.last_run(b).await?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.pr_number, None);
    let bb = run.branch.clone().context("the run has no branch")?;
    assert_eq!(rig.rev(&format!("{bb}~1"))?, rig.rev(&ba)?);
    let worktree = PathBuf::from(run.checkout.context("the run has no worktree")?);
    let rebase_dir = git_in(&worktree, &["rev-parse", "--git-path", "rebase-merge"])?;
    assert!(
        !worktree.join(&rebase_dir).exists() && !Path::new(&rebase_dir).exists(),
        "a rebase was left open"
    );
    assert_eq!(git_in(&worktree, &["status", "--porcelain"])?, "");
    Ok(())
}

#[tokio::test]
async fn a_failed_run_recovered_by_hand_settles_completed_with_its_ledger_and_entry()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let a = rig.plan("First", "MODE_FAIL this one").await?;
    let id = rig.chain(&[a], true, OnFailure::Stop).await?;
    rig.start_workers().await?;
    let store = rig.service.store();
    store.start_chain(id).await?;
    rig.wait_until(id, "the chain to stop", |q| {
        q.chain.state == ChainState::Stopped
    })
    .await?;
    let failed = rig.last_run(a).await?;
    assert_eq!(failed.status, RunStatus::Failed);
    let reason = failed.settled_reason.clone().context("no failure reason")?;
    // The work is finished by hand in the run's worktree.
    let worktree = PathBuf::from(failed.checkout.clone().context("no worktree")?);
    std::fs::write(worktree.join("by-hand.txt"), "recovered\n")?;
    git_in(&worktree, &["add", "by-hand.txt"])?;
    git_in(&worktree, &["commit", "-q", "-m", "feat: finish by hand"])?;
    let head = git_in(&worktree, &["rev-parse", "HEAD"])?;

    // Without a pull request it is still a no-op, and says so.
    let refused = store
        .settle_run_reporting(
            failed.id,
            RunStatus::Completed,
            Some(&head),
            None,
            None,
            None,
        )
        .await?;
    assert!(!refused.changed);
    assert_eq!(refused.run.status, RunStatus::Failed);

    let recovered = store
        .settle_run_reporting(
            failed.id,
            RunStatus::Completed,
            Some(&head),
            Some(128),
            None,
            None,
        )
        .await?;
    assert!(recovered.changed);
    let run = recovered.run;
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(run.head_sha.as_deref(), Some(head.as_str()));
    assert_eq!(run.pr_number, Some(128));
    assert!(run.recovered_at.is_some());
    assert_eq!(run.settled_reason.as_deref(), Some(reason.as_str()));
    assert_eq!(run.settled_at, failed.settled_at);

    // The work ledger has the commit and the pull request, as a normal completed settle records.
    let ledger = store.list_artifacts(a).await?;
    assert!(
        ledger.iter().any(
            |artifact| artifact.kind == ot_api::domain::ArtifactKind::GitCommit
                && artifact.sha.as_deref() == Some(head.as_str())
                && artifact.run_id == Some(run.id)
        ),
        "{ledger:#?}"
    );
    assert!(
        ledger.iter().any(
            |artifact| artifact.kind == ot_api::domain::ArtifactKind::PullRequest
                && artifact.pr_number == Some(128)
        ),
        "{ledger:#?}"
    );
    // The chain entry is done with its pull request, the loop too, and the plan is free.
    let chain = store.chain(id).await?;
    let item = entry(&chain, a)?;
    assert_eq!(item.entry.state, ChainEntryState::Done);
    assert_eq!(item.entry.pr_number, Some(128));
    assert_eq!(item.entry.failure_reason, None);
    assert_eq!(rig.entry_loop(item).await?.state, LoopState::Done);
    assert_eq!(store.plan_holder(a).await?, None);

    // Settling it again changes nothing, whatever the status, and says so.
    for status in [
        RunStatus::Failed,
        RunStatus::Completed,
        RunStatus::Cancelled,
    ] {
        let again = store
            .settle_run_reporting(run.id, status, Some("other"), Some(129), None, Some("late"))
            .await?;
        assert!(!again.changed, "{status}");
        assert_eq!(again.run, run, "{status}");
    }
    Ok(())
}

/// Call `method` on `module` with the named `args`.
async fn rpc(
    module: &jsonrpsee::RpcModule<Service>,
    method: &str,
    args: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let mut params = jsonrpsee::core::params::ObjectParams::new();
    if let serde_json::Value::Object(map) = args {
        for (name, value) in map {
            params.insert(&name, value)?;
        }
    }
    Ok(module.call(method, params).await?)
}

/// The plan guard's refusal of `method`, if it refused.
async fn plan_busy(
    module: &jsonrpsee::RpcModule<Service>,
    method: &str,
    args: serde_json::Value,
) -> anyhow::Result<Option<(PlanId, ot_api::domain::PlanHolder)>> {
    let mut params = jsonrpsee::core::params::ObjectParams::new();
    if let serde_json::Value::Object(map) = args {
        for (name, value) in map {
            params.insert(&name, value)?;
        }
    }
    Ok(
        match module.call::<_, serde_json::Value>(method, params).await {
            Err(jsonrpsee::MethodsError::JsonRpc(err)) => {
                match ot_api::Conflict::from_error(&err) {
                    Some(ot_api::Conflict::Loop(ot_api::domain::LoopRefusal::PlanBusy {
                        plan_id,
                        holder,
                    })) => Some((plan_id, holder)),
                    _ => None,
                }
            }
            _ => None,
        },
    )
}

/// Nothing caps how many loops may wait (OT plan 01a28ffd): with three slots, six started loops
/// are all accepted, three run and three wait as `WAITING`, and each starts as a slot frees.
#[tokio::test]
async fn loops_started_past_the_slot_limit_wait_and_start_as_slots_free() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let module = ot_api::OtApiServer::into_rpc(rig.service.clone());
    let gated = [
        rig.plan("One", "MODE_GATE write one").await?,
        rig.plan("Two", "MODE_GATE write two").await?,
        rig.plan("Three", "MODE_GATE write three").await?,
    ];
    let later = [
        rig.plan("Four", "Write four").await?,
        rig.plan("Five", "Write five").await?,
        rig.plan("Six", "Write six").await?,
    ];
    rig.start_workers().await?;

    let mut loops = Vec::new();
    for plan in gated.iter().chain(&later) {
        let started = rpc(
            &module,
            "loop.start",
            serde_json::json!({ "planId": plan, "driver": "claude" }),
        )
        .await?;
        loops.push(
            started["loop"]["id"]
                .as_str()
                .context("no loop id")?
                .parse::<ot_api::domain::LoopId>()?,
        );
    }

    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let mut running = 0;
        for plan in gated {
            if rig.last_run(plan).await?.status == RunStatus::InProgress {
                running += 1;
            }
        }
        if running == 3 {
            break;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for three loops to run at once ({running} running)"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for plan in later {
        assert_eq!(rig.last_run(plan).await?.status, RunStatus::Queued);
    }
    let overview: ot_api::LoopsOverview =
        serde_json::from_value(rpc(&module, "loop.overview", serde_json::json!({})).await?)?;
    assert_eq!(overview.slots_in_use(), 3, "{overview:#?}");
    assert_eq!(overview.waiting(), 3, "{overview:#?}");
    let page = store.page_plans(None, 50, None, None).await?;
    let mut places: Vec<u32> = page
        .items
        .iter()
        .filter_map(|item| item.queued.as_ref().map(|queue| queue.position))
        .collect();
    places.sort_unstable();
    assert_eq!(places, [1, 2, 3], "the waiting plans carry their place");

    rig.open_gate()?;
    for id in &loops {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let looped = store.get_loop(*id).await?.context("loop gone")?;
            if looped.state == LoopState::Done {
                break;
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for loop {id} to finish: {looped:#?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    Ok(())
}

/// `loop.startMany` (OT plan 01a28ffd): six plans with three slots start three and leave three
/// waiting in the order given; a plan that already has a loop is named, not started twice; a
/// plan that cannot start is reported with the rest and does not stop them.
#[tokio::test]
async fn start_many_queues_in_order_skips_an_active_plan_and_reports_refusals_together()
-> anyhow::Result<()> {
    use ot_api::LoopStartResult;
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let module = ot_api::OtApiServer::into_rpc(rig.service.clone());
    let plans = [
        rig.plan("One", "MODE_GATE write one").await?,
        rig.plan("Two", "MODE_GATE write two").await?,
        rig.plan("Three", "MODE_GATE write three").await?,
        rig.plan("Four", "Write four").await?,
        rig.plan("Five", "Write five").await?,
        rig.plan("Six", "Write six").await?,
    ];
    rig.start_workers().await?;
    rpc(
        &module,
        "loop.start",
        serde_json::json!({ "planId": plans[0], "driver": "claude" }),
    )
    .await?;

    let missing = PlanId::new_v7();
    let order = [
        plans[0], plans[1], plans[2], missing, plans[3], plans[4], plans[5], plans[1],
    ];
    let outcomes: Vec<ot_api::LoopStartOutcome> = serde_json::from_value(
        rpc(
            &module,
            "loop.startMany",
            serde_json::json!({ "planIds": order }),
        )
        .await?,
    )?;
    let named: Vec<PlanId> = outcomes.iter().map(|o| o.plan_id).collect();
    assert_eq!(
        named,
        [
            plans[0], plans[1], plans[2], missing, plans[3], plans[4], plans[5]
        ],
        "in the order given, a repeat once"
    );
    assert!(matches!(outcomes[0].result, LoopStartResult::AlreadyQueued));
    assert!(matches!(outcomes[3].result, LoopStartResult::Failed { .. }));
    for index in [1, 2, 4, 5, 6] {
        assert!(
            matches!(outcomes[index].result, LoopStartResult::Started { .. }),
            "{:?}",
            outcomes[index]
        );
    }

    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let mut running = 0;
        for plan in &plans[..3] {
            if rig.last_run(*plan).await?.status == RunStatus::InProgress {
                running += 1;
            }
        }
        if running == 3 {
            break;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for three loops to run at once ({running} running)"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let page = store.page_plans(None, 50, None, None).await?;
    let place = |plan: PlanId| {
        page.items
            .iter()
            .find(|item| item.plan.id == plan)
            .and_then(|item| item.queued.as_ref().map(|queue| queue.position))
    };
    assert_eq!(
        [place(plans[3]), place(plans[4]), place(plans[5])],
        [Some(1), Some(2), Some(3)],
        "the three that wait keep the order given"
    );
    assert_eq!(place(plans[0]), None);
    let loops = store.plan_loops(plans[0]).await?;
    assert_eq!(loops.len(), 1, "an active plan is not started twice");

    rig.open_gate()?;
    Ok(())
}

/// The whole plan end to end through the RPC: three loops run at once in one repository, a
/// fourth waits for a slot, a loop delegates a chain that starts by itself and waits its turn,
/// the plan guard refuses a duplicate, and once the slots free up everything lands a PR.
#[tokio::test]
async fn three_loops_run_at_once_a_fourth_waits_and_a_delegated_chain_follows() -> anyhow::Result<()>
{
    let rig = Rig::new().await?;
    let store = rig.service.store();
    let module = ot_api::OtApiServer::into_rpc(rig.service.clone());
    let gated = [
        rig.plan("One", "MODE_GATE write one").await?,
        rig.plan("Two", "MODE_GATE write two").await?,
        rig.plan("Three", "MODE_GATE write three").await?,
    ];
    let fourth = rig.plan("Four", "Write four").await?;
    let (e, f) = (
        rig.plan("Five", "Write five").await?,
        rig.plan("Six", "Write six").await?,
    );
    rig.start_workers().await?;

    let mut loops = Vec::new();
    for plan in gated.iter().chain([&fourth]) {
        let started = rpc(
            &module,
            "loop.start",
            serde_json::json!({ "planId": plan, "driver": "claude" }),
        )
        .await?;
        loops.push(
            started["loop"]["id"]
                .as_str()
                .context("no loop id")?
                .parse::<ot_api::domain::LoopId>()?,
        );
    }

    // Three attempts hold the three slots; the fourth is still queued for one.
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let mut running = 0;
        for plan in gated {
            if rig.last_run(plan).await?.status == RunStatus::InProgress {
                running += 1;
            }
        }
        if running == 3 {
            break;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for three loops to run at once ({running} running)"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    rig.wait_for_call("write three").await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.last_run(fourth).await?.status, RunStatus::Queued);
    let overview: ot_api::LoopsOverview =
        serde_json::from_value(rpc(&module, "loop.overview", serde_json::json!({})).await?)?;
    assert_eq!(overview.max_concurrent, 3);
    assert_eq!(overview.slots_in_use(), 3, "{overview:#?}");
    assert_eq!(overview.waiting(), 1, "the fourth waits for a slot");
    assert_eq!(
        overview.active.last().map(|item| item.looped.id),
        Some(loops[3])
    );
    // One repository, three worktrees on three branches.
    let mut branches = Vec::new();
    for plan in gated {
        branches.push(rig.last_run(plan).await?.branch.context("no branch")?);
    }
    branches.sort();
    branches.dedup();
    assert_eq!(branches.len(), 3, "{branches:?}");

    // The first loop delegates a chain: it starts by itself, and waits for a slot behind the
    // user's fourth loop.
    let chain = rpc(
        &module,
        "chain.delegate",
        serde_json::json!({ "parentLoopId": loops[0], "name": "Follow-ups", "planIds": [e, f] }),
    )
    .await?;
    assert_eq!(chain["origin"], "AGENT");
    assert_eq!(chain["state"], "RUNNING", "a delegated chain auto-starts");
    assert_eq!(
        chain["settings"]["driver"], "claude",
        "inherited from its parent"
    );
    let chain_id: ChainId = chain["id"].as_str().context("no chain id")?.parse()?;
    rig.wait_until(chain_id, "the chain's first entry to begin", |q| {
        state(q, e) == Some(ChainEntryState::Running)
    })
    .await?;
    let overview: ot_api::LoopsOverview =
        serde_json::from_value(rpc(&module, "loop.overview", serde_json::json!({})).await?)?;
    assert_eq!(overview.slots_in_use(), 3, "{overview:#?}");
    assert_eq!(overview.waiting(), 2, "the chain's loop waits too");
    let children = rpc(
        &module,
        "loop.children",
        serde_json::json!({ "id": loops[0] }),
    )
    .await?;
    assert_eq!(children["chains"][0]["id"], chain["id"]);

    // The plan guard: a running loop's plan, and a plan its chain holds, are refused.
    assert_eq!(
        plan_busy(
            &module,
            "loop.start",
            serde_json::json!({ "planId": gated[0], "driver": "claude" })
        )
        .await?,
        Some((
            gated[0],
            ot_api::domain::PlanHolder::Loop {
                loop_id: loops[0],
                state: LoopState::Running,
            }
        ))
    );
    let refused = plan_busy(
        &module,
        "loop.start",
        serde_json::json!({ "planId": f, "driver": "claude" }),
    )
    .await?;
    assert!(
        matches!(&refused, Some((plan, ot_api::domain::PlanHolder::Chain { chain_id: held, .. })) if *plan == f && *held == chain_id),
        "{refused:?}"
    );

    // The slots free up: every loop and the chain finish, each with a draft PR.
    rig.open_gate()?;
    rig.wait_until(chain_id, "the delegated chain to drain", |q| {
        q.chain.state == ChainState::Idle
            && state(q, e) == Some(ChainEntryState::Done)
            && state(q, f) == Some(ChainEntryState::Done)
    })
    .await?;
    for id in &loops {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let looped = store.get_loop(*id).await?.context("loop gone")?;
            if looped.state == LoopState::Done {
                break;
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for loop {id} to finish: {looped:#?}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    let prs = rig.pull_requests()?;
    assert_eq!(prs.len(), 6, "{prs:?}");
    assert!(prs.iter().all(|(_, _, draft)| *draft), "{prs:?}");
    // The four loops target main; the chain stacks (its default), so its second targets its first.
    let five = branch(&store.chain(chain_id).await?, e)?;
    for (branch, base, _) in &prs {
        let want = if branch.starts_with("ot/six") {
            five.as_str()
        } else {
            "main"
        };
        assert_eq!(base, want, "{prs:?}");
    }
    rig.wait_holds(0).await?;
    Ok(())
}

// Ranking by critical path (OT plan 01a2678b). No worker runs: `chain_step` queues each ready
// entry's `plan_run` job, and claiming one job at a time is what a single open slot would do.

impl Rig {
    /// Add `extra` more tasks to `plan`, so it has `extra + 1` unresolved tasks.
    async fn add_tasks(&self, plan: PlanId, extra: usize) -> anyhow::Result<()> {
        for n in 0..extra {
            let mut new = NewTask::new(plan, format!("Extra {n}"));
            new.category = Some("feature".to_owned());
            self.service.store().create_task(new).await?;
        }
        Ok(())
    }

    /// A started chain of `plans` side by side; `keep_order` pins tree order, `agent` makes it an
    /// agent's.
    async fn ranked_chain(
        &self,
        plans: &[PlanId],
        keep_order: bool,
        agent: bool,
    ) -> anyhow::Result<ChainId> {
        let chain = self
            .service
            .store()
            .create_chain(NewChain {
                name: "Ranked".to_owned(),
                settings: ChainSettings {
                    stack: false,
                    keep_order,
                    ..ChainSettings::default()
                },
                plan_ids: plans.to_vec(),
                tree: Vec::new(),
                parent_loop_id: None,
                access_cap: None,
                start: false,
            })
            .await?;
        if agent {
            sqlx::query("UPDATE chains SET origin = 'AGENT' WHERE id = ?")
                .bind(chain.chain.id.to_string())
                .execute(self.service.store().pool())
                .await?;
        }
        Ok(chain.chain.id)
    }

    /// The plans of the queued `plan_run` jobs, in the order a single slot would claim them.
    async fn claim_order(&self) -> anyhow::Result<Vec<PlanId>> {
        let jobs = ot_jobs::Jobs::new(self.service.store().pool().clone(), Duration::from_secs(60));
        let mut order = Vec::new();
        while let Some(lease) = jobs.claim("test").await? {
            let plan = lease.job.payload["planId"]
                .as_str()
                .context("no plan id in the job")?
                .parse()?;
            order.push(plan);
        }
        Ok(order)
    }
}

#[tokio::test]
async fn the_longest_root_is_claimed_first() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let short = rig.plan("Short", "Write short").await?;
    let long = rig.plan("Long", "Write long").await?;
    rig.add_tasks(long, 4).await?;
    let id = rig.ranked_chain(&[short, long], false, false).await?;
    rig.service.store().start_chain(id).await?;
    rig.service.chain_step().await?;
    assert_eq!(rig.claim_order().await?, vec![long, short]);
    Ok(())
}

#[tokio::test]
async fn keep_order_claims_in_tree_order() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let short = rig.plan("Short", "Write short").await?;
    let long = rig.plan("Long", "Write long").await?;
    rig.add_tasks(long, 4).await?;
    let id = rig.ranked_chain(&[short, long], true, false).await?;
    rig.service.store().start_chain(id).await?;
    rig.service.chain_step().await?;
    assert_eq!(rig.claim_order().await?, vec![short, long]);
    Ok(())
}

#[tokio::test]
async fn the_longer_of_two_chains_is_claimed_first_whatever_the_creation_order()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let short = rig.plan("Short", "Write short").await?;
    let long = rig.plan("Long", "Write long").await?;
    rig.add_tasks(long, 4).await?;
    let first = rig.ranked_chain(&[short], false, false).await?;
    let second = rig.ranked_chain(&[long], false, false).await?;
    rig.service.store().start_chain(first).await?;
    rig.service.store().start_chain(second).await?;
    rig.service.chain_step().await?;
    assert_eq!(rig.claim_order().await?, vec![long, short]);
    Ok(())
}

#[tokio::test]
async fn a_users_short_entry_still_beats_an_agents_long_one() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let short = rig.plan("Short", "Write short").await?;
    let long = rig.plan("Long", "Write long").await?;
    rig.add_tasks(long, 4).await?;
    let agents = rig.ranked_chain(&[long], false, true).await?;
    let users = rig.ranked_chain(&[short], false, false).await?;
    rig.service.store().start_chain(agents).await?;
    rig.service.store().start_chain(users).await?;
    rig.service.chain_step().await?;
    assert_eq!(rig.claim_order().await?, vec![short, long]);
    Ok(())
}

#[tokio::test]
async fn a_parent_with_a_long_stack_outranks_a_medium_single_root() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let medium = rig.plan("Medium", "Write medium").await?;
    rig.add_tasks(medium, 2).await?;
    let parent = rig.plan("Parent", "Write parent").await?;
    let child = rig.plan("Child", "Write child").await?;
    rig.add_tasks(child, 4).await?;
    // `medium` is first in tree order; the parent's stack (1 + 5 tasks) outweighs it (3 tasks).
    let id = rig
        .ranked_chain(&[medium, parent, child], false, false)
        .await?;
    rig.restack(id, child, Some(parent)).await?;
    rig.service.store().start_chain(id).await?;
    rig.service.chain_step().await?;
    assert_eq!(rig.claim_order().await?, vec![parent, medium]);
    Ok(())
}
