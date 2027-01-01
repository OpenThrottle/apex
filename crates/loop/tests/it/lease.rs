//! Losing the job's lease mid-turn kills the agent process: the handler's cancellation token drops
//! the `process::run` future, which kills the child.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDecoder;
use ot_agents::{
    AccountResolver, AgentDriver, CommandSpec, Decoder, DriverCapabilities, RunRequest,
};
use ot_jobs::{Handler, Jobs};
use ot_loop::{Drivers, ForgeRegistry, PlanRunner, PlanRuns, RunnerConfig, StartOptions};
use ot_store::Store;
use ot_store::domain::{
    AgentAccount, AgentAccountIdentity, CheckoutKind, CredentialKind, NewCheckout, NewPlan,
    NewRepository, NewTask, RunStatus, WorkStatus,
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
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec![
                "-c".into(),
                format!(
                    "{} > '{}'; exec sleep 30",
                    ot_platform::shell::print_pid("$$"),
                    self.pid_file.display()
                )
                .into(),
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
    if cfg!(windows) {
        return Ok(ot_platform::process::is_running(pid.parse()?));
    }
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()?;
    let stat = String::from_utf8_lossy(&out.stdout);
    Ok(out.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z'))
}

#[tokio::test]
async fn a_lost_lease_kills_the_agent_and_the_task_never_waits_on_the_account_probe()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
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
    let (release, released) = tokio::sync::watch::channel(false);
    let runner = PlanRunner::new(
        store.clone(),
        RunnerConfig::new(root.join("worktrees")),
        Drivers::default().with(
            "sleeper",
            Arc::new(Sleeper {
                pid_file: pid_file.clone(),
            }),
        ),
        Arc::new(ForgeRegistry::fake(store.clone(), None)),
    )
    // A probe that hangs until released: the task must not wait on it.
    .with_account_resolver(AccountResolver::new(move |_| {
        let mut released = released.clone();
        async move {
            let _ = released.wait_for(|go| *go).await;
            AgentAccount::Identified(AgentAccountIdentity {
                provider: "sleeper".to_owned(),
                external_account_id: "org-1:you@org.com".to_owned(),
                credential_kind: CredentialKind::Subscription,
                email: Some("you@org.com".to_owned()),
                org_id: Some("org-1".to_owned()),
                org_name: None,
                plan: Some("max".to_owned()),
            })
        }
    }));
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

    // The agent started while the probe was still out, so the session has no account yet. Once
    // the probe answers, the session is stamped with it and the run shows it.
    let sessions = store.list_sessions(plan.id).await?;
    let [session] = sessions.as_slice() else {
        anyhow::bail!("expected one session, got {sessions:?}");
    };
    assert_eq!(
        session.agent_account, None,
        "the probe has not answered yet"
    );
    release.send(true)?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let session = loop {
        let sessions = store.list_sessions(plan.id).await?;
        if let [session] = sessions.as_slice()
            && session.agent_account.is_some()
        {
            break session.clone();
        }
        ensure!(
            Instant::now() < deadline,
            "the session never got its account"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let billed = session
        .agent_account
        .as_ref()
        .context("the session has no account")?;
    assert_eq!(billed.external_account_id, "org-1:you@org.com");
    assert_eq!(billed.label(), "Sleeper (Max): you@org.com");
    let listed = store.list_runs(plan.id).await?;
    assert_eq!(
        listed.first().and_then(|r| r.agent_account.as_ref()),
        Some(billed)
    );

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
