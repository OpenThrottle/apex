//! Losing the job's lease mid-turn kills the agent process: the handler's cancellation token drops
//! the `process::run` future, which kills the child.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDecoder;
use ot_agents::{AgentDriver, CommandSpec, Decoder, DriverCapabilities, RunRequest};
use ot_jobs::{Handler, Jobs};
use ot_loop::{Drivers, FakeForge, PlanRunner, PlanRuns, RunnerConfig, StartOptions};
use ot_store::Store;
use ot_store::domain::{
    CheckoutKind, NewCheckout, NewPlan, NewRepository, NewTask, RunStatus, WorkStatus,
};
use tokio_util::sync::CancellationToken;

/// An agent that writes its pid and sleeps.
#[derive(Debug)]
struct Sleeper {
    pid_file: PathBuf,
}

impl AgentDriver for Sleeper {
    fn id(&self) -> &'static str {
        "sleeper"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "sleeper".to_owned(),
            name: "Sleeper".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: false,
            fork: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("echo $$ > '{}'; exec sleep 30", self.pid_file.display()).into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

/// Whether `pid` is still a live process (a zombie awaiting its reap counts as dead).
fn alive(pid: &str) -> anyhow::Result<bool> {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()?;
    let stat = String::from_utf8_lossy(&out.stdout);
    Ok(out.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z'))
}

#[tokio::test]
async fn a_lost_lease_kills_the_agent() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "chore: start",
        ],
    )?;

    let store = Store::open(&root.join("otd.db")).await?;
    let jobs = Jobs::new(store.pool().clone(), Duration::from_secs(30));
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: repo.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let plan = store
        .create_plan(NewPlan {
            title: "Sleep".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            repository_id: Some(repository.id.to_string()),
            ..NewPlan::default()
        })
        .await?;
    let task = store.create_task(NewTask::new(plan.id, "Nap")).await?;
    let run = PlanRuns::new(store.clone(), jobs.clone())
        .start(
            plan.id,
            StartOptions {
                driver: Some("sleeper".to_owned()),
                ..StartOptions::default()
            },
        )
        .await?;
    let lease = jobs.claim("test").await?.context("nothing to claim")?;

    let pid_file = root.join("agent.pid");
    let runner = PlanRunner::new(
        store.clone(),
        RunnerConfig::new(root.join("worktrees")),
        Drivers::default().with(
            "sleeper",
            Arc::new(Sleeper {
                pid_file: pid_file.clone(),
            }),
        ),
        Arc::new(FakeForge::default()),
    );
    let cancel = CancellationToken::new();
    let handle = tokio::spawn({
        let cancel = cancel.clone();
        async move { runner.handle(lease.job, cancel).await }
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let pid = loop {
        if let Ok(pid) = std::fs::read_to_string(&pid_file)
            && !pid.trim().is_empty()
        {
            break pid.trim().to_owned();
        }
        ensure!(Instant::now() < deadline, "the agent never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(alive(&pid)?, "the agent is running");

    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(5), handle).await??;
    let err = result.err().context("a lost lease is an error")?;
    assert!(
        err.retryable,
        "the new lease owner resumes the run: {err:?}"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid)? {
        ensure!(
            Instant::now() < deadline,
            "the agent {pid} outlived the lease"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Nothing settled: the run and its task wait for the next owner.
    let run = store.get_run(run.id).await?.context("run gone")?;
    assert_eq!(run.status, RunStatus::InProgress);
    let task = store.get_task(task.id).await?.context("task gone")?;
    assert_eq!(task.status, WorkStatus::InProgress);
    Ok(())
}
