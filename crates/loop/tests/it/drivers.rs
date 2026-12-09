//! A run's driver: the model routing records and passes per driver, and a driver that cannot run
//! fails the run before it gets a worktree.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_agents::{
    AccountResolver, AgentDriver, AgentEvent, CommandSpec, Decoder, DriverCapabilities, Outcome,
    RunRequest,
};
use ot_jobs::{Handler, Jobs};
use ot_loop::{
    BoxFuture, DriverCheck, Drivers, FakeForge, ForgeRegistry, PlanRunner, PlanRuns, RunnerConfig,
    StartOptions,
};

use ot_store::Store;
use ot_store::domain::{
    AgentAccount, BranchNaming, CheckoutKind, NewCheckout, NewPlan, NewRepository, NewTask, Patch,
    PlanId, RunStatus, SettingsScope, UnattributedReason, WorkSession, WorktreeSettingsPatch,
};
use ot_textgen::{FakeGenerator, TextGen, TextKind};
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// A CLI of the given id that writes a file and reports a model (or none).
#[derive(Debug)]
struct Fake {
    id: &'static str,
    reported_model: Option<&'static str>,
    requests: Mutex<Vec<RunRequest>>,
}

impl Fake {
    fn new(id: &'static str, reported_model: Option<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            id,
            reported_model,
            requests: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<RunRequest> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

impl AgentDriver for Fake {
    fn id(&self) -> &'static str {
        self.id
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id.to_owned(),
            name: self.id.to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            mcp: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(request.clone());
        }
        let model = self.reported_model.unwrap_or("");
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("echo work > work.txt; printf 'session s-1 {model}\\ndone\\n'").into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(FakeDecoder)
    }
}

struct FakeDecoder;

impl Decoder for FakeDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("session") => vec![AgentEvent::SessionStarted {
                session_id: words.next().unwrap_or_default().to_owned(),
                model: words.next().map(str::to_owned),
            }],
            Some("done") => vec![AgentEvent::Finished {
                outcome: Outcome::Success,
                result: Some("did it".to_owned()),
                cost_usd: None,
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            }],
            _ => Vec::new(),
        }
    }
}

/// A check that answers one way for every driver.
#[derive(Debug)]
struct Fixed(Result<(), String>);

impl DriverCheck for Fixed {
    fn check<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.0.clone() })
    }
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    store: Store,
    jobs: Jobs,
}

impl Fixture {
    async fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo)?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(
            &repo,
            &["commit", "-q", "--allow-empty", "-m", "chore: start"],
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
        Ok(Self {
            _dir: dir,
            root,
            store,
            jobs,
        })
    }

    fn worktrees(&self) -> PathBuf {
        self.root.join("worktrees")
    }

    /// A plan with one task of `category`, on `driver`; `run_config` is the plan's, if any.
    async fn plan(
        &self,
        category: &str,
        run_config: Option<serde_json::Value>,
    ) -> anyhow::Result<PlanId> {
        let repository = self
            .store
            .list_repositories(false)
            .await?
            .into_iter()
            .next()
            .context("no repository")?;
        let plan = self
            .store
            .create_plan(NewPlan {
                title: "Route".to_owned(),
                author: "a".to_owned(),
                category: "c".to_owned(),
                repository_id: Some(repository.id.to_string()),
                run_config,
                ..NewPlan::default()
            })
            .await?;
        let mut task = NewTask::new(plan.id, "Do it");
        task.category = Some(category.to_owned());
        self.store.create_task(task).await?;
        Ok(plan.id)
    }

    /// Run the plan on `driver` to the end of its job.
    async fn run(
        &self,
        plan: PlanId,
        driver_id: &str,
        driver: Arc<Fake>,
        check: Option<Arc<dyn DriverCheck>>,
    ) -> anyhow::Result<(ot_store::domain::PlanRun, Result<(), ot_jobs::HandlerError>)> {
        let run = PlanRuns::new(self.store.clone(), self.jobs.clone())
            .start(
                plan,
                StartOptions {
                    driver: Some(driver_id.to_owned()),
                    ..StartOptions::default()
                },
            )
            .await?;
        let lease = self.jobs.claim("test").await?.context("nothing to claim")?;
        let mut runner = PlanRunner::new(
            self.store.clone(),
            RunnerConfig::new(self.worktrees()),
            Drivers::default().with(driver_id, driver),
            Arc::new(ForgeRegistry::fake(self.store.clone(), None)),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )));
        if let Some(check) = check {
            runner = runner.with_driver_check(check);
        }
        let result = runner.handle(lease.job, CancellationToken::new()).await;
        let run = self.store.get_run(run.id).await?.context("run gone")?;
        Ok((run, result))
    }

    async fn session(&self, plan: PlanId) -> anyhow::Result<WorkSession> {
        let mut sessions = self.store.list_sessions(plan).await?;
        ensure!(sessions.len() == 1, "expected one session: {sessions:?}");
        sessions.pop().context("no session")
    }
}

#[tokio::test]
async fn a_routed_driver_records_its_tier_model_and_is_asked_for_it() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    for (category, effort) in [("spike", Some("high")), ("chore", None)] {
        let plan = fx.plan(category, None).await?;
        // The CLI reports another model; the routed one is what is recorded.
        let fake = Fake::new("codex", Some("something-else"));
        let (run, result) = fx.run(plan, "codex", fake.clone(), None).await?;
        result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
        assert_eq!(run.status, RunStatus::Completed, "{run:?}");
        let session = fx.session(plan).await?;
        assert_eq!(session.model.as_deref(), Some("gpt-6-luna"));
        let requests = fake.requests();
        let [request] = requests.as_slice() else {
            anyhow::bail!("expected one request: {requests:?}");
        };
        assert_eq!(request.model.as_deref(), Some("gpt-6-luna"));
        assert_eq!(request.effort.as_deref(), effort, "{category}");
    }
    Ok(())
}

#[tokio::test]
async fn a_plan_pinned_effort_beats_the_routed_one() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx
        .plan("spike", Some(json!({ "run": { "effort": "low" } })))
        .await?;
    let fake = Fake::new("antigravity", None);
    let (run, result) = fx.run(plan, "antigravity", fake.clone(), None).await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let requests = fake.requests();
    let request = requests.first().context("no request")?;
    assert_eq!(request.model.as_deref(), Some("gemini-4-hydrogen"));
    assert_eq!(request.effort.as_deref(), Some("low"));
    Ok(())
}

#[tokio::test]
async fn a_driver_without_tiers_records_the_model_its_session_reported() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("spike", None).await?;
    let fake = Fake::new("plain", Some("reported-model-1"));
    let (run, result) = fx.run(plan, "plain", fake.clone(), None).await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(
        fx.session(plan).await?.model.as_deref(),
        Some("reported-model-1")
    );
    let requests = fake.requests();
    let request = requests.first().context("no request")?;
    assert_eq!((&request.model, &request.effort), (&None, &None));
    Ok(())
}

#[tokio::test]
async fn a_driver_that_reports_no_model_records_none() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let (run, result) = fx
        .run(plan, "plain", Fake::new("plain", None), None)
        .await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(fx.session(plan).await?.model, None);
    Ok(())
}

#[tokio::test]
async fn an_unavailable_driver_fails_the_run_before_any_worktree_is_made() -> anyhow::Result<()> {
    let cases = [
        "codex is not installed: install Codex (`npm i -g @openai/codex` or `brew install codex`)",
        "codex is not logged in: run `codex login`",
    ];
    for reason in cases {
        let fx = Fixture::new().await?;
        let plan = fx.plan("chore", None).await?;
        let fake = Fake::new("codex", None);
        let check: Arc<dyn DriverCheck> = Arc::new(Fixed(Err(reason.to_owned())));
        let (run, result) = fx.run(plan, "codex", fake.clone(), Some(check)).await?;
        let err = result.err().context("the job must fail")?;
        assert!(!err.retryable, "{err:?}");
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(
            run.settled_reason.as_deref(),
            Some(reason),
            "a clear error on the run"
        );
        assert!(fake.requests().is_empty(), "the agent never ran");
        assert!(!fx.worktrees().exists(), "no worktree folder was made");
        let listed = Command::new("git")
            .arg("-C")
            .arg(fx.root.join("repo"))
            .args(["worktree", "list", "--porcelain"])
            .output()?;
        let listed = String::from_utf8_lossy(&listed.stdout);
        assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
        assert_eq!(run.checkout, None);
    }
    Ok(())
}

#[tokio::test]
async fn an_unknown_driver_fails_the_run_before_any_worktree_is_made() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    // No stub check: the real one reads the registry, where `ghost` is not a driver.
    let plan = fx.plan("chore", None).await?;
    let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
        .start(
            plan,
            StartOptions {
                driver: Some("ghost".to_owned()),
                ..StartOptions::default()
            },
        )
        .await?;
    let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig::new(fx.worktrees()),
        Drivers::default(),
        Arc::new(ForgeRegistry::fake(fx.store.clone(), None)),
    );
    let result = runner.handle(lease.job, CancellationToken::new()).await;
    assert!(result.is_err());
    let run = fx.store.get_run(run.id).await?.context("run gone")?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(
        run.settled_reason.as_deref(),
        Some("no agent driver named \"ghost\"")
    );
    assert!(!fx.worktrees().exists());
    Ok(())
}

/// With a text generator, the run's branch, squash commit and pull request are written by it,
/// and the task commits' footers survive; with one that fails, the plan's own text is kept.
#[tokio::test]
async fn generated_text_names_the_branch_the_squash_and_the_pull_request() -> anyhow::Result<()> {
    for generate in [true, false] {
        let fx = Fixture::new().await?;
        let plan = fx.plan("chore", None).await?;
        let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
            .start(
                plan,
                StartOptions {
                    driver: Some("codex".to_owned()),
                    ..StartOptions::default()
                },
            )
            .await?;
        let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
        let fake = if generate {
            FakeGenerator::new([
                Ok("route-requests".to_owned()),
                Ok(
                    "chore(app): route every request\n\nAdds the routes.\nTask-Id: bogus"
                        .to_owned(),
                ),
                Ok("chore(app): route every request\n\n## Summary\n\nRoutes.".to_owned()),
            ])
        } else {
            FakeGenerator::new([])
        };
        let forge = Arc::new(FakeForge::new(None));
        let config = RunnerConfig {
            textgen: TextGen::new(Arc::new(fake)),
            ..RunnerConfig::new(fx.worktrees())
        };
        let runner = PlanRunner::new(
            fx.store.clone(),
            config,
            Drivers::default().with("codex", Fake::new("codex", None)),
            Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge.clone())),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )));
        runner
            .handle(lease.job, CancellationToken::new())
            .await
            .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        let run = fx.store.get_run(run.id).await?.context("run gone")?;
        assert_eq!(run.status, RunStatus::Completed, "{run:?}");
        let id8 = plan.to_string()[..8].to_owned();
        let branch = run.branch.clone().unwrap_or_default();
        let opened = forge.opened();
        let [pr] = opened.as_slice() else {
            anyhow::bail!("expected one pull request: {opened:?}");
        };
        // The run records the pull request it opened, number and the forge's address, as it
        // settles, so a draft PR can be linked before it merges.
        assert_eq!(run.pr_number, Some(pr.number));
        assert_eq!(
            run.pr_url,
            Some(format!("https://fake.invalid/pull/{}", pr.number))
        );
        let worktree = pr.request.worktree.clone();
        let out = Command::new("git")
            .args(["log", "-1", "--format=%B"])
            .current_dir(&worktree)
            .output()?;
        let message = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(message.contains(&format!("Plan-Id: {plan}")), "{message}");
        assert!(message.contains("Task-Id: "), "{message}");
        assert!(!message.contains("Task-Id: bogus"), "{message}");
        if generate {
            assert_eq!(branch, format!("ot/route-requests-{id8}"));
            assert!(
                message.starts_with("chore(app): route every request\n\nAdds the routes."),
                "{message}"
            );
            assert_eq!(pr.request.title, "chore(app): route every request");
            assert!(
                pr.request.body.starts_with("## Summary\n\nRoutes."),
                "{}",
                pr.request.body
            );
        } else {
            assert_eq!(branch, format!("ot/route-{id8}"));
            assert!(message.starts_with("chore: route\n"), "{message}");
            assert_eq!(pr.request.title, "chore: route");
        }
        assert!(pr.request.body.contains("Opened by the OT Loop"));
    }
    Ok(())
}

/// With `staticPrefix` branch naming (OT plan f2995bf7) the generator is never asked for a branch,
/// and the run takes the static name; the squash and pull request text are still generated.
#[tokio::test]
async fn static_branch_naming_never_asks_the_generator_for_a_branch() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.store
        .set_worktree_settings(
            SettingsScope::Global,
            WorktreeSettingsPatch {
                branch_naming: Patch::Set(BranchNaming::StaticPrefix),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let plan = fx.plan("chore", None).await?;
    let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
        .start(
            plan,
            StartOptions {
                driver: Some("codex".to_owned()),
                ..StartOptions::default()
            },
        )
        .await?;
    let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
    let fake = Arc::new(FakeGenerator::new([
        Ok("chore(app): route every request\n\nAdds the routes.".to_owned()),
        Ok("chore(app): route every request\n\n## Summary\n\nRoutes.".to_owned()),
    ]));
    let config = RunnerConfig {
        textgen: TextGen::new(fake.clone()),
        ..RunnerConfig::new(fx.worktrees())
    };
    let runner = PlanRunner::new(
        fx.store.clone(),
        config,
        Drivers::default().with("codex", Fake::new("codex", None)),
        Arc::new(ForgeRegistry::fake_with(
            fx.store.clone(),
            Arc::new(FakeForge::new(None)),
        )),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    runner
        .handle(lease.job, CancellationToken::new())
        .await
        .map_err(|err| anyhow::anyhow!("{err:?}"))?;
    let run = fx.store.get_run(run.id).await?.context("run gone")?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let id8 = plan.to_string()[..8].to_owned();
    assert_eq!(
        run.branch.as_deref(),
        Some(format!("ot/route-{id8}").as_str())
    );
    let kinds: Vec<TextKind> = fake.prompts().iter().map(|p| p.kind).collect();
    assert!(!kinds.contains(&TextKind::BranchName), "{kinds:?}");
    assert!(kinds.contains(&TextKind::CommitMessage), "{kinds:?}");
    Ok(())
}
