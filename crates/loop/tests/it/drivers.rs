//! A run's driver: the model routing records and passes per driver, and a driver that cannot run
//! fails the run before it gets a worktree.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_agents::mcp::{BrowserMcp, run_browser_system_prompt};
use ot_agents::{
    AccountResolver, AgentDriver, AgentEvent, CommandSpec, Decoder, DriverCapabilities, Outcome,
    RunRequest, Session,
};
use ot_jobs::{Handler, Jobs};
use ot_loop::{
    BoxFuture, DiskCheck, DriverCheck, Drivers, FakeForge, ForgeRegistry, PermissionCheck,
    PlanRunner, PlanRuns, RunnerConfig, StartOptions,
};

use ot_api::{FeedItem, FeedKind};
use ot_store::domain::{
    AgentAccount, BranchNaming, CheckoutKind, ContextKind, ContextOverrideMode, MessageKind,
    NEEDS_REVIEW_TAG, NewCheckout, NewContextItem, NewContextSource, NewPlan, NewProject,
    NewRepository, NewTask, Patch, PlanId, PlanPatch, ProjectPatch, RunStatus, SettingKey,
    SettingsScope, TaskPatch, TaskTurnKind, TurnCheck, UnattributedReason, WorkSession, WorkStatus,
    WorktreeCommandKind, WorktreeSettingsPatch,
};
use ot_store::{FeedFilter, Store};
use ot_textgen::{FakeGenerator, GenError, GenFuture, Generator, Prompt, TextGen, TextKind};
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// A CLI of the given id that writes a file and reports a model (or none).
#[derive(Debug)]
pub(crate) struct Fake {
    id: &'static str,
    reported_model: Option<&'static str>,
    /// Whether it takes OpenThrottle's MCP servers.
    mcp: bool,
    /// Shell run in the worktree during each turn, before it reports.
    during: &'static str,
    /// Whether it takes shell-command allow rules.
    allowed_commands: bool,
    requests: Mutex<Vec<RunRequest>>,
    /// The sessions it was told to forget, in order.
    forgotten: Mutex<Vec<String>>,
}

impl Fake {
    fn new(id: &'static str, reported_model: Option<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            id,
            reported_model,
            mcp: false,
            during: "",
            allowed_commands: false,
            requests: Mutex::new(Vec::new()),
            forgotten: Mutex::new(Vec::new()),
        })
    }

    /// A `claude` that takes MCP servers and runs `during` in each turn.
    pub(crate) fn with_mcp(during: &'static str) -> Arc<Self> {
        Arc::new(Self {
            id: "claude",
            reported_model: None,
            mcp: true,
            during,
            allowed_commands: false,
            requests: Mutex::new(Vec::new()),
            forgotten: Mutex::new(Vec::new()),
        })
    }

    /// A `codex` that runs `during` in each turn.
    fn codex_during(during: &'static str) -> Arc<Self> {
        Arc::new(Self {
            id: "codex",
            reported_model: None,
            mcp: false,
            during,
            allowed_commands: false,
            requests: Mutex::new(Vec::new()),
            forgotten: Mutex::new(Vec::new()),
        })
    }

    /// A `claude` that takes allow rules and runs `during` in each turn.
    fn with_rules(during: &'static str) -> Arc<Self> {
        Arc::new(Self {
            id: "claude",
            reported_model: None,
            mcp: false,
            during,
            allowed_commands: true,
            requests: Mutex::new(Vec::new()),
            forgotten: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn requests(&self) -> Vec<RunRequest> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }

    pub(crate) fn forgotten(&self) -> Vec<String> {
        self.forgotten.lock().map(|f| f.clone()).unwrap_or_default()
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
            steer: false,
            native_compact: false,
            allowed_commands: self.allowed_commands,
            hide_skills: false,
            no_tools: false,
            mcp: self.mcp,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(request.clone());
        }
        let model = self.reported_model.unwrap_or("");
        let during = self.during;
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("{during}\necho work > work.txt; printf 'session s-1 {model}\\ndone\\n'")
                    .into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn forget_session(&self, session_id: &str) -> std::io::Result<()> {
        if let Ok(mut forgotten) = self.forgotten.lock() {
            forgotten.push(session_id.to_owned());
        }
        Ok(())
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

/// A CLI that, during its first turn, has `add` create tasks in the plan, then lets the turn end.
/// It records the title of each task it is asked to work, in order.
struct Adder {
    store: Store,
    plan: PlanId,
    add: Vec<NewTask>,
    marker: PathBuf,
    worked: Mutex<Vec<String>>,
}

impl std::fmt::Debug for Adder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Adder").finish_non_exhaustive()
    }
}

impl Adder {
    fn worked(&self) -> Vec<String> {
        self.worked.lock().map(|w| w.clone()).unwrap_or_default()
    }
}

impl AgentDriver for Adder {
    fn id(&self) -> &'static str {
        "adder"
    }

    fn capabilities(&self) -> DriverCapabilities {
        Fake::new("adder", None).capabilities()
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let title = request
            .prompt
            .split("# Task\n")
            .nth(1)
            .and_then(|rest| rest.lines().next())
            .unwrap_or_default()
            .to_owned();
        let first = {
            let mut worked = self.worked.lock().map_err(|e| e.to_string())?;
            worked.push(title);
            worked.len() == 1
        };
        let wait = if first {
            // Created on another thread (this call is sync) while the turn waits for the marker,
            // so the tasks exist before the turn ends.
            let (store, plan, add, marker) = (
                self.store.clone(),
                self.plan,
                self.add.clone(),
                self.marker.clone(),
            );
            let handle = tokio::runtime::Handle::current();
            std::thread::spawn(move || {
                handle.block_on(async {
                    for mut task in add {
                        task.plan_id = plan;
                        let _ = store.create_task(task).await;
                    }
                });
                let _ = std::fs::write(marker, "");
            });
            format!(
                "until [ -e '{}' ]; do sleep 0.05; done; ",
                self.marker.display()
            )
        } else {
            String::new()
        };
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("{wait}echo work > work.txt; printf 'session s-1\\ndone\\n'").into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(FakeDecoder)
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

pub(crate) fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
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

pub(crate) struct Fixture {
    _dir: tempfile::TempDir,
    pub(crate) root: PathBuf,
    pub(crate) store: Store,
    pub(crate) jobs: Jobs,
}

impl Fixture {
    pub(crate) async fn new() -> anyhow::Result<Self> {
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

    pub(crate) fn worktrees(&self) -> PathBuf {
        self.root.join("worktrees")
    }

    /// A plan with one task of `category`, on `driver`; `run_config` is the plan's, if any.
    pub(crate) async fn plan(
        &self,
        category: &str,
        run_config: Option<serde_json::Value>,
    ) -> anyhow::Result<PlanId> {
        self.plan_in("c", category, run_config).await
    }

    /// [`Self::plan`] with the plan's own category.
    pub(crate) async fn plan_in(
        &self,
        plan_category: &str,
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
                category: plan_category.to_owned(),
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
    pub(crate) async fn run(
        &self,
        plan: PlanId,
        driver_id: &str,
        driver: Arc<dyn AgentDriver>,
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

/// Every task gets the plan's effective context, read once: a file comes from the run's worktree,
/// and the plan's overrides decide what is in it.
#[tokio::test]
async fn a_projects_context_is_in_every_task_prompt() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    std::fs::write(repo.join("spec.md"), "As committed.")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-q", "-m", "docs: spec"])?;
    // Only in the primary checkout, so not in the run's worktree.
    std::fs::write(repo.join("spec.md"), "Not committed.")?;
    let repository = fx.store.list_repositories(false).await?;
    let repository_id = repository.first().context("no repository")?.id;
    let project = fx
        .store
        .create_project(NewProject {
            id: None,
            name: "Ctx".to_owned(),
            description: None,
            abbreviation: None,
            color: None,
        })
        .await?;
    fx.store
        .link_repository(project.project.id, repository_id)
        .await?;
    let add = async |title: &str, feeds_plans, source| {
        let new = NewContextItem {
            owner: project.project.id.into(),
            kind: ContextKind::Spec,
            title: title.to_owned(),
            source,
            feeds_plans,
        };
        fx.store.create_context_item(new).await
    };
    let note = |body: &str| NewContextSource::Authored {
        body: body.to_owned(),
    };
    let file = NewContextSource::RepoFile {
        repository_id,
        path: "spec.md".to_owned(),
    };
    add("File", true, file).await?;
    let excluded = add("Excluded", true, note("Left out.")).await?;
    let pinned = add("Pinned", false, note("Pinned text.")).await?;
    add("Off", false, note("Off by default.")).await?;

    let plan = fx.plan("chore", None).await?;
    fx.store.create_task(NewTask::new(plan, "Second")).await?;
    let patch = PlanPatch {
        project_id: Patch::Set(project.project.id),
        ..PlanPatch::default()
    };
    fx.store.update_plan(plan, patch).await?;
    for (item, mode) in [
        (excluded.id, ContextOverrideMode::Exclude),
        (pinned.id, ContextOverrideMode::Include),
    ] {
        fx.store.set_plan_context_override(plan, item, mode).await?;
    }

    // Each turn rewrites the file, which the later task's prompt does not pick up.
    let fake = Arc::new(Fake {
        id: "codex",
        reported_model: None,
        mcp: false,
        during: "echo changed >> spec.md",
        allowed_commands: false,
        requests: Mutex::new(Vec::new()),
        forgotten: Mutex::new(Vec::new()),
    });
    let (run, result) = fx.run(plan, "codex", fake.clone(), None).await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let prompt = &request.prompt;
        let expected = "\n## Spec: File\n\n```\nAs committed.\n```\n\n\
                        ## Spec: Pinned\n\n```\nPinned text.\n```\n\n# Task\n";
        assert!(prompt.contains(expected), "{prompt}");
        assert!(!prompt.contains("Not included"), "{prompt}");
    }
    Ok(())
}

#[tokio::test]
async fn a_plans_visual_reaches_the_agent_as_files_that_are_gone_once_the_run_settles()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let html = "<h1>Tabs board</h1>";
    fx.store
        .insert_visual(&"a".repeat(64), html, ot_store::domain::UnixMillis(0))
        .await?;
    let plan = fx.plan("chore", None).await?;
    fx.store
        .create_context_item(NewContextItem {
            owner: plan.into(),
            kind: ContextKind::Design,
            title: "Tabs board".to_owned(),
            source: NewContextSource::Visual {
                visual_id: "a".repeat(64),
            },
            feeds_plans: false,
        })
        .await?;
    let fake = Fake::new("codex", None);
    let (run, result) = fx.run(plan, "codex", fake.clone(), None).await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let requests = fake.requests();
    let prompt = &requests.first().context("no request")?.prompt;
    assert!(
        prompt.contains("- HTML: .openthrottle/context/tabs-board.html"),
        "{prompt}"
    );
    assert!(!prompt.contains(html), "{prompt}");
    let listing = String::from_utf8(
        std::process::Command::new("git")
            .args(["worktree", "list", "--porcelain"])
            .current_dir(fx.root.join("repo"))
            .output()?
            .stdout,
    )?;
    for path in listing.lines().filter_map(|l| l.strip_prefix("worktree ")) {
        assert!(
            !Path::new(path).join(".openthrottle/context").exists(),
            "{path} still has the design files"
        );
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
async fn a_runs_agent_session_leads_back_to_the_run() -> anyhow::Result<()> {
    use ot_store::domain::{SkillCall, SkillCallPath, SkillEvent, SkillUsageWindow, UnixMillis};

    let fx = Fixture::new().await?;
    let plan = fx.plan("spike", None).await?;
    let (run, result) = fx
        .run(plan, "codex", Fake::new("codex", None), None)
        .await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    let call = |session: &str, at: i64| {
        SkillEvent::Call(SkillCall {
            agent: "codex".to_owned(),
            call_key: session.to_owned(),
            session_id: session.to_owned(),
            skill: "ot-plans".to_owned(),
            path: SkillCallPath::Tool,
            remote: None,
            branch: None,
            called_at: UnixMillis(at),
        })
    };
    // `s-1` is the session the fake agent reports.
    fx.store
        .record_skill_events(&[call("s-1", 2), call("elsewhere", 1)])
        .await?;
    let window = SkillUsageWindow {
        start: UnixMillis(0),
        end: UnixMillis(10),
        agent: None,
    };
    let page = fx
        .store
        .page_skill_calls("ot-plans", &window, None, 10)
        .await?;
    let [ours, other] = page.items.as_slice() else {
        anyhow::bail!("expected two calls: {page:?}");
    };
    let link = ours.run.as_ref().context("no run")?;
    assert_eq!((link.id, link.plan_id), (run.id, plan));
    assert_eq!(link.plan_title, "Route");
    assert_eq!(other.run, None);
    Ok(())
}

#[tokio::test]
async fn a_runs_sessions_are_forgotten_when_it_ends() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("spike", None).await?;
    let fake = Fake::new("codex", None);
    let (_, result) = fx.run(plan, "codex", Arc::clone(&fake) as _, None).await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    // Each session a turn ran in, by the id OT gave it, once: what a driver keeps for it (a
    // Hermes home with a copy of the keys, a Cline thread's transcripts) goes with the run.
    let mut asked: Vec<String> = Vec::new();
    for request in fake.requests() {
        let id = match request.session {
            Session::New(id) | Session::Fork { new: id, .. } => id.to_string(),
            Session::Resume(id) => id,
        };
        if !asked.contains(&id) {
            asked.push(id);
        }
    }
    assert!(!asked.is_empty());
    assert_eq!(fake.forgotten(), asked);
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

/// Switch `codex` for all repositories.
async fn switch_codex(store: &Store, on: bool) -> anyhow::Result<()> {
    use ot_store::domain::{SettingKey, SettingsScope};
    let value = serde_json::json!({ "codex": on });
    store
        .set_setting(SettingsScope::Global, SettingKey::AgentsEnabled, &value)
        .await?;
    Ok(())
}

#[tokio::test]
async fn an_agent_that_is_off_fails_the_run_before_any_worktree_is_made() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    switch_codex(&fx.store, false).await?;
    let plan = fx.plan("chore", None).await?;
    let fake = Fake::new("codex", None);
    let (run, result) = fx.run(plan, "codex", fake.clone(), None).await?;
    assert!(result.is_err());
    assert_eq!(run.status, RunStatus::Failed);
    let why = run.settled_reason.unwrap_or_default();
    assert!(why.contains("is turned off for all repositories"), "{why}");
    assert!(fake.requests().is_empty(), "the agent never ran");
    assert!(!fx.worktrees().exists(), "no worktree folder was made");
    Ok(())
}

/// Switches itself off while its first turn runs.
#[derive(Debug)]
struct SwitchedOff {
    inner: Arc<Fake>,
    store: Store,
}

impl AgentDriver for SwitchedOff {
    fn id(&self) -> &'static str {
        self.inner.id()
    }

    fn capabilities(&self) -> DriverCapabilities {
        self.inner.capabilities()
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let (store, handle) = (self.store.clone(), tokio::runtime::Handle::current());
        // Done before the turn starts running: this call is sync.
        std::thread::spawn(move || handle.block_on(switch_codex(&store, false)))
            .join()
            .map_err(|_| "the switch panicked".to_owned())?
            .map_err(|err| err.to_string())?;
        self.inner.command(request)
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        self.inner.decoder()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_switched_off_mid_run_finishes_its_turn_and_starts_no_other() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let mut second = NewTask::new(plan, "Then this");
    second.category = Some("chore".to_owned());
    fx.store.create_task(second).await?;
    let fake = Fake::new("codex", None);
    let driver = Arc::new(SwitchedOff {
        inner: fake.clone(),
        store: fx.store.clone(),
    });
    let (run, _) = fx.run(plan, "codex", driver, None).await?;
    assert_eq!(fake.requests().len(), 1, "{run:?}");
    let tasks = fx.store.list_tasks(plan).await?;
    let statuses: Vec<_> = tasks.iter().map(|task| task.status).collect();
    assert_eq!(
        statuses[0],
        WorkStatus::Completed,
        "the running turn finished"
    );
    assert_ne!(statuses[1], WorkStatus::Completed, "{statuses:?}");
    let said = fx.output_text(plan).await?;
    assert!(
        said.contains("is turned off for all repositories"),
        "{said}"
    );
    Ok(())
}

/// Room on disk for the first `room` asks, then none.
#[derive(Debug)]
struct Disk {
    room: usize,
    asks: Mutex<usize>,
}

impl DiskCheck for Disk {
    fn refusal(&self) -> BoxFuture<'_, Option<String>> {
        let mut asks = self.asks.lock().expect("asks");
        *asks += 1;
        let low = *asks > self.room;
        Box::pin(async move { low.then(|| "Disk space is low.".to_owned()) })
    }
}

/// With no room at the start the run makes no worktree; with room only for that, it starts no
/// task either.
#[tokio::test]
async fn a_low_disk_keeps_a_run_from_starting_a_task() -> anyhow::Result<()> {
    for room in [0, 1] {
        let fx = Fixture::new().await?;
        let plan = fx.plan("chore", None).await?;
        let fake = Fake::new("codex", None);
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
        let _ = PlanRunner::new(
            fx.store.clone(),
            RunnerConfig::new(fx.worktrees()),
            Drivers::default().with("codex", fake.clone()),
            Arc::new(ForgeRegistry::fake(fx.store.clone(), None)),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )))
        .with_driver_check(Arc::new(Fixed(Ok(()))))
        .with_disk_check(Arc::new(Disk {
            room,
            asks: Mutex::new(0),
        }))
        .handle(lease.job, CancellationToken::new())
        .await;
        let run = fx.store.get_run(run.id).await?.context("run gone")?;
        assert_eq!(run.status, RunStatus::Failed, "{run:?}");
        assert_eq!(run.settled_reason.as_deref(), Some("Disk space is low."));
        assert!(fake.requests().is_empty(), "no task was started");
        assert_eq!(fx.worktrees().exists(), room > 0);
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

#[tokio::test]
async fn a_plan_with_no_tasks_fails_the_run_before_any_worktree_is_made() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    for task in fx.store.list_tasks(plan).await? {
        fx.store.delete_task(task.id).await?;
    }
    let before = fx.store.get_plan(plan).await?.context("plan gone")?.status;

    let fake = Fake::new("codex", None);
    let (run, result) = fx.run(plan, "codex", fake.clone(), None).await?;

    let err = result.err().context("the job must fail")?;
    assert!(!err.retryable, "{err:?}");
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    assert_eq!(
        run.settled_reason.as_deref(),
        Some("the plan has no tasks to work on: add tasks, then run it again")
    );
    assert!(fake.requests().is_empty(), "the agent never ran");
    assert!(!fx.worktrees().exists(), "no worktree folder was made");
    assert_eq!(run.checkout, None);
    let plan = fx.store.get_plan(plan).await?.context("plan gone")?;
    assert_eq!(plan.status, before);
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
                message.starts_with("chore: route every request\n\nAdds the routes."),
                "{message}"
            );
            // The type is the runner's, the subject the generator's.
            assert_eq!(pr.request.title, "chore: route every request");
            assert!(
                pr.request
                    .body
                    .starts_with("## Summary\n\nRoutes.\n\n## Testing\n\n"),
                "{}",
                pr.request.body
            );
        } else {
            assert_eq!(branch, format!("ot/route-{id8}"));
            assert!(message.starts_with("chore: route\n"), "{message}");
            assert_eq!(pr.request.title, "chore: route");
            // The plan's summary field is empty: the Summary is its task titles.
            assert!(
                pr.request
                    .body
                    .starts_with("## Summary\n\n- Do it\n\n## Testing\n\n"),
                "{}",
                pr.request.body
            );
        }
        // The factual sections are the runner's, generator or not.
        for section in [
            "\n\n## Testing\n\nEach task's check:\n\n- Do it: ",
            "\n\n## Not verified\n\n",
            "\n\n## Decided without you\n\n",
        ] {
            assert!(
                pr.request.body.contains(section),
                "{section}: {}",
                pr.request.body
            );
        }
        assert!(
            pr.request
                .body
                .contains("Opened by [OpenThrottle](https://openthrottle.ai) - OT Loop")
        );
    }
    Ok(())
}

/// The pull request's title and the squash commit take the runner's type, never the generator's
/// (OT plan 01a26736: PR 188 was titled `chore:` for a feature and was not a draft), and every
/// loop pull request is a draft, even with `sourceControl.draft` off.
#[tokio::test]
async fn the_runner_picks_the_title_type_and_every_loop_pull_request_is_a_draft()
-> anyhow::Result<()> {
    // (plan category, task category, generate, the type expected)
    for (plan_category, task_category, generate, kind) in [
        ("feature", "chore", true, "feat"),
        ("feature", "chore", false, "feat"),
        ("c", "implementation", true, "feat"),
        ("c", "implementation", false, "feat"),
        ("bug", "docs", true, "fix"),
    ] {
        let case = format!("{plan_category}/{task_category}/{generate}");
        let fx = Fixture::new().await?;
        fx.store
            .set_setting(
                SettingsScope::Global,
                SettingKey::SourceControlDraft,
                &json!(false),
            )
            .await?;
        let plan = fx.plan_in(plan_category, task_category, None).await?;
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
            // The generator names another type for both; the runner's wins.
            FakeGenerator::new([
                Ok("route-requests".to_owned()),
                Ok("chore(app): route every request\n\nAdds the routes.".to_owned()),
                Ok("refactor: route every request\n\n## Summary\n\nRoutes.".to_owned()),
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
        assert_eq!(run.status, RunStatus::Completed, "{case}: {run:?}");
        let opened = forge.opened();
        let [pr] = opened.as_slice() else {
            anyhow::bail!("{case}: expected one pull request: {opened:?}");
        };
        assert!(pr.request.draft, "{case}: not a draft");
        let subject = if generate {
            "route every request"
        } else {
            "route"
        };
        assert_eq!(pr.request.title, format!("{kind}: {subject}"), "{case}");
        let out = Command::new("git")
            .args(["log", "-1", "--format=%s"])
            .current_dir(&pr.request.worktree)
            .output()?;
        let squash = String::from_utf8_lossy(&out.stdout);
        assert_eq!(squash.trim(), format!("{kind}: {subject}"), "{case}");
    }
    Ok(())
}

/// What the generator answered for OpenThrottle/apex#137, for a commit and a pull request alike:
/// it took the plan for a task, saw its empty working directory and asked for the repository.
/// The header's end past 100 characters was cut off on the pull request, so it is a guess.
const REFUSAL: &str = "\
I can't start this yet: the working directory is empty. `openthrottle-textgen/` has no files and no git repository.

I also can't open the design canvas from here. It's private behind a login, and `AGENTS.md` § Links \
(which describes how to get past that) lives in the repo I don't have.

Before I can do the work, I need:

1. **The repo location.** Either the correct path, or a clone. If it's a clone, I'll need the branch \
to base the work on.
2. **Whether you want the implementation or a PR description.** Your message reads like both a plan \
and a squashed commit message, and the commit list already has a title and Task-Ids.
3. **Canvas access, or a fallback.** If the canvas can't be opened from here, the layout details for \
each page will come from your description, not the artboards.";

const VALID_COMMIT: &str = "chore(app): route every request\n\nAdds the routes.";
const VALID_PULL_REQUEST: &str =
    "chore(app): send each request to its route\n\n## Summary\n\nRoutes.";

/// A generator that gives one answer for a commit message and one for a pull request, however
/// often it is asked, and none for anything else.
#[derive(Debug)]
struct Scripted {
    commit: &'static str,
    pull_request: &'static str,
    asked: Mutex<Vec<TextKind>>,
}

impl Generator for Scripted {
    fn label(&self) -> String {
        "scripted".to_owned()
    }

    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(prompt.kind);
        }
        let answer = match prompt.kind {
            TextKind::CommitMessage => Ok(self.commit.to_owned()),
            TextKind::PullRequest => Ok(self.pull_request.to_owned()),
            _ => Err(GenError::Unavailable("not scripted".to_owned())),
        };
        Box::pin(async move { answer })
    }
}

/// What a run whose text generator answers `commit` and `pull_request` landed.
struct Landed {
    /// The squashed commit's header, and the rest of its message.
    header: String,
    message_body: String,
    title: String,
    body: String,
    /// The line the loop signs the pull request's body with.
    signature: String,
}

async fn land(commit: &'static str, pull_request: &'static str) -> anyhow::Result<Landed> {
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
    let generator = Arc::new(Scripted {
        commit,
        pull_request,
        asked: Mutex::new(Vec::new()),
    });
    let forge = Arc::new(FakeForge::new(None));
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig {
            textgen: TextGen::new(generator.clone()),
            ..RunnerConfig::new(fx.worktrees())
        },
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

    // Both were asked for, so a fallback below is the answer being turned down.
    let asked = generator
        .asked
        .lock()
        .map(|a| a.clone())
        .unwrap_or_default();
    for kind in [TextKind::CommitMessage, TextKind::PullRequest] {
        ensure!(asked.contains(&kind), "{kind:?} was not asked for");
    }
    let opened = forge.opened();
    let [pr] = opened.as_slice() else {
        anyhow::bail!("expected one pull request: {opened:?}");
    };
    let out = Command::new("git")
        .args(["log", "-1", "--format=%B"])
        .current_dir(&pr.request.worktree)
        .output()?;
    let message = String::from_utf8(out.stdout)?;
    let (header, message_body) = message.trim().split_once("\n\n").context("no body")?;
    Ok(Landed {
        header: header.to_owned(),
        message_body: message_body.to_owned(),
        title: pr.request.title.clone(),
        body: pr.request.body.clone(),
        signature: format!(
            "Opened by [OpenThrottle](https://openthrottle.ai) - OT Loop (run {}).",
            run.id
        ),
    })
}

#[tokio::test]
async fn a_refusal_from_the_generator_falls_back_to_the_squashed_commit() -> anyhow::Result<()> {
    for (commit, header, body) in [
        // Both refused: the loop's own commit message, then that commit's header and body.
        (REFUSAL, "chore: route", "- chore: do it\n\nPlan-Id: "),
        // Only the pull request refused: the generated subject still names it, under the runner's type.
        (
            VALID_COMMIT,
            "chore: route every request",
            "Adds the routes.\n\nPlan-Id: ",
        ),
    ] {
        let landed = land(commit, REFUSAL).await?;
        assert_eq!(landed.header, header);
        assert!(
            landed.message_body.starts_with(body),
            "{}",
            landed.message_body
        );
        assert_eq!(landed.title, landed.header);
        // The Summary falls back to the plan's; the factual sections are written all the same.
        assert!(
            landed
                .body
                .starts_with("## Summary\n\n- Do it\n\n## Testing\n\n"),
            "{}",
            landed.body
        );
        assert!(
            landed.body.contains("\n\n## Decided without you\n\n"),
            "{}",
            landed.body
        );
        assert!(landed.body.ends_with(&landed.signature), "{}", landed.body);
    }
    Ok(())
}

#[tokio::test]
async fn valid_text_from_the_generator_is_still_used() -> anyhow::Result<()> {
    let landed = land(VALID_COMMIT, VALID_PULL_REQUEST).await?;
    assert_eq!(landed.header, "chore: route every request");
    // The generator's subjects, under the runner's type.
    assert_eq!(landed.title, "chore: send each request to its route");
    assert!(
        landed
            .body
            .starts_with("## Summary\n\nRoutes.\n\n## Testing\n\n"),
        "{}",
        landed.body
    );
    assert!(landed.body.ends_with(&landed.signature), "{}", landed.body);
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
    let description = format!("Build these pages. {}", "x".repeat(20_000));
    fx.store
        .update_plan(
            plan,
            PlanPatch {
                description: Patch::Set(description),
                ..PlanPatch::default()
            },
        )
        .await?;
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
    // The squash's prompt: what landed comes first, whole; the plan's description follows, cut
    // short.
    let prompts = fake.prompts();
    let user = &prompts
        .iter()
        .find(|p| p.kind == TextKind::CommitMessage)
        .context("no commit prompt")?
        .user;
    assert!(
        user.starts_with("Route\n\n<material>\nThe commits being squashed:\n- "),
        "{user}"
    );
    let (before, context) = user
        .split_once("Plan context (what was asked for before the work was done):\n")
        .context("no plan context")?;
    assert!(before.contains("\n\n"), "{user}");
    assert!(context.starts_with("Build these pages. xxx"), "{user}");
    assert_eq!(
        context.chars().count(),
        2_000 + "\n</material>".len(),
        "{user}"
    );
    // The pull request's prompt: the plan's title, the task commits' subjects and the diff stat,
    // never the plan's description (OT plan 01a26736).
    let user = &prompts
        .iter()
        .find(|p| p.kind == TextKind::PullRequest)
        .context("no pull request prompt")?
        .user;
    assert!(
        user.starts_with(
            "Route\n\n<material>\nThe task commits in the squash:\n- chore: do it\n\n\
             Changed files (git diff --stat):\n"
        ),
        "{user}"
    );
    assert!(user.contains("file changed"), "{user}");
    assert!(!user.contains("Build these pages"), "{user}");
    Ok(())
}

/// The commit and pull request instructions reach the squash message and the pull request text of
/// a loop run: the project's win over the global ones, which apply when the plan has no project's.
#[tokio::test]
async fn a_loop_runs_commit_and_pull_request_prompts_carry_the_instructions() -> anyhow::Result<()>
{
    for (own, expected) in [(true, "project rule"), (false, "global rule")] {
        let fx = Fixture::new().await?;
        let plan = fx.plan("chore", None).await?;
        if own {
            let repository_id = fx
                .store
                .list_repositories(false)
                .await?
                .first()
                .context("no repository")?
                .id;
            let project = fx
                .store
                .create_project(NewProject {
                    id: None,
                    name: "Rules".to_owned(),
                    description: None,
                    abbreviation: None,
                    color: None,
                })
                .await?;
            fx.store
                .link_repository(project.project.id, repository_id)
                .await?;
            fx.store
                .update_project(
                    project.project.id,
                    ProjectPatch {
                        commit_instructions: Patch::Set("project rule".to_owned()),
                        ..ProjectPatch::default()
                    },
                )
                .await?;
            fx.store
                .update_plan(
                    plan,
                    PlanPatch {
                        project_id: Patch::Set(project.project.id),
                        ..PlanPatch::default()
                    },
                )
                .await?;
        }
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
            Ok("route-it".to_owned()),
            Ok("chore(app): route every request\n\nAdds the routes.".to_owned()),
            Ok("chore(app): route every request\n\n## Summary\n\nRoutes.".to_owned()),
        ]));
        let textgen = TextGen::new(fake.clone());
        textgen.set_commit_instructions(Some("global rule".to_owned()));
        let config = RunnerConfig {
            textgen,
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
        let prompts = fake.prompts();
        for kind in [TextKind::CommitMessage, TextKind::PullRequest] {
            let prompt = prompts
                .iter()
                .find(|p| p.kind == kind)
                .with_context(|| format!("no {kind:?} prompt"))?;
            assert!(prompt.system.ends_with(expected), "{}", prompt.system);
            assert_eq!(
                prompt.system.contains("global rule"),
                !own,
                "{}",
                prompt.system
            );
        }
        let branch = prompts.iter().find(|p| p.kind == TextKind::BranchName);
        if let Some(branch) = branch {
            assert!(!branch.system.contains(expected));
        }
    }
    Ok(())
}

/// A plan of `tasks` (title, sortOrder), then a run of it on an [`Adder`] that creates `add`
/// during its first turn. Returns the run's status and the titles worked, in order.
async fn run_adding(
    fx: &Fixture,
    tasks: &[(&str, i64)],
    add: Vec<NewTask>,
) -> anyhow::Result<(RunStatus, Vec<String>)> {
    let plan = fx.plan("chore", None).await?;
    for task in fx.store.list_tasks(plan).await? {
        fx.store.delete_task(task.id).await?;
    }
    for (title, order) in tasks {
        let mut task = NewTask::new(plan, *title);
        task.sort_order = Some(*order);
        fx.store.create_task(task).await?;
    }
    let driver = Arc::new(Adder {
        store: fx.store.clone(),
        plan,
        add,
        marker: fx.root.join("added"),
        worked: Mutex::new(Vec::new()),
    });
    let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
        .start(
            plan,
            StartOptions {
                driver: Some("adder".to_owned()),
                ..StartOptions::default()
            },
        )
        .await?;
    let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig::new(fx.worktrees()),
        Drivers::default().with("adder", driver.clone()),
        Arc::new(ForgeRegistry::fake(fx.store.clone(), None)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    runner
        .handle(lease.job, CancellationToken::new())
        .await
        .map_err(|err| anyhow::anyhow!("{err:?}"))?;
    let run = fx.store.get_run(run.id).await?.context("run gone")?;
    Ok((run.status, driver.worked()))
}

#[tokio::test]
async fn a_task_inserted_between_two_open_tasks_is_worked_before_the_second() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let mut between = NewTask::new(PlanId::new_v7(), "Between");
    between.sort_order = Some(1500);
    let (status, worked) =
        run_adding(&fx, &[("First", 1000), ("Second", 2000)], vec![between]).await?;
    assert_eq!(status, RunStatus::Completed);
    assert_eq!(worked, ["First", "Between", "Second"]);
    Ok(())
}

#[tokio::test]
async fn a_task_appended_during_the_last_open_task_is_worked_before_the_run_finishes()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let late = NewTask::new(PlanId::new_v7(), "Late");
    let (status, worked) = run_adding(&fx, &[("Only", 1000)], vec![late]).await?;
    assert_eq!(status, RunStatus::Completed);
    assert_eq!(worked, ["Only", "Late"]);
    Ok(())
}

/// A generator that only ever names branches, with one slug, and records what it was asked.
#[derive(Debug)]
struct Namer {
    slug: &'static str,
    asked: Mutex<Vec<TextKind>>,
    /// The system prompt of the last branch name asked for.
    system: Mutex<String>,
}

impl Namer {
    fn new(slug: &'static str) -> Arc<Self> {
        Arc::new(Self {
            slug,
            asked: Mutex::new(Vec::new()),
            system: Mutex::new(String::new()),
        })
    }

    fn named_a_branch(&self) -> bool {
        self.asked
            .lock()
            .is_ok_and(|asked| asked.contains(&TextKind::BranchName))
    }
}

impl Generator for Namer {
    fn label(&self) -> String {
        "namer".to_owned()
    }

    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(prompt.kind);
        }
        if prompt.kind == TextKind::BranchName
            && let Ok(mut system) = self.system.lock()
        {
            system.clone_from(&prompt.system);
        }
        let answer = match prompt.kind {
            TextKind::BranchName => Ok(self.slug.to_owned()),
            _ => Err(GenError::Unavailable("not scripted".to_owned())),
        };
        Box::pin(async move { answer })
    }
}

pub(crate) fn git_out(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// A runner whose branches `namer` names and whose pull requests go to `forge`.
fn naming_runner(fx: &Fixture, namer: Arc<Namer>, forge: Arc<FakeForge>) -> PlanRunner {
    PlanRunner::new(
        fx.store.clone(),
        RunnerConfig {
            textgen: TextGen::new(namer),
            worktree_caches: Some(fx.root.join("caches")),
            ..RunnerConfig::new(fx.worktrees())
        },
        Drivers::default().with("codex", Fake::new("codex", None)),
        Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )))
}

/// Run the plan to the end of its job with [`naming_runner`].
async fn run_named(
    fx: &Fixture,
    plan: PlanId,
    options: StartOptions,
    namer: Arc<Namer>,
    forge: Arc<FakeForge>,
) -> anyhow::Result<ot_store::domain::PlanRun> {
    let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
        .start(
            plan,
            StartOptions {
                driver: Some("codex".to_owned()),
                ..options
            },
        )
        .await?;
    let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
    // A run that fails is an error from its job too; the run's row says how it went.
    let _ = naming_runner(fx, namer, forge)
        .handle(lease.job, CancellationToken::new())
        .await;
    fx.store.get_run(run.id).await?.context("run gone")
}

/// The semantic and custom branch naming (OT plan 01a2bf4f): the prefix or the whole name is the
/// model's, a reply that is no name leaves the static one, and a branch the run was started with
/// is never renamed.
#[tokio::test]
async fn a_runs_branch_follows_the_naming_mode() -> anyhow::Result<()> {
    use BranchNaming::{Custom, Semantic};
    for (mode, answer, typed, expected) in [
        (Semantic, "fix/Flaky Route", None, "fix/flaky-route-{id}"),
        (Semantic, "bug/flaky route", None, "ot/route-{id}"),
        (Custom, "matt/Flaky Route", None, "matt/flaky-route"),
        (Custom, "?!", None, "ot/route-{id}"),
        // `main` is a branch, so `main/...` cannot be made.
        (Custom, "main/route", None, "ot/route-{id}"),
        (Semantic, "fix/flaky", Some("mine/typed"), "mine/typed"),
    ] {
        let fx = Fixture::new().await?;
        fx.store
            .set_worktree_settings(
                SettingsScope::Global,
                WorktreeSettingsPatch {
                    branch_naming: Patch::Set(mode),
                    branch_instructions: Patch::Set("start with matt/".to_owned()),
                    ..WorktreeSettingsPatch::default()
                },
            )
            .await?;
        let plan = fx.plan("chore", None).await?;
        let options = StartOptions {
            branch: typed.map(str::to_owned),
            ..StartOptions::default()
        };
        let namer = Namer::new(answer);
        let forge = Arc::new(FakeForge::new(None));
        let run = run_named(&fx, plan, options, namer.clone(), forge).await?;
        let expected = expected.replace("{id}", &plan.to_string()[..8]);
        assert_eq!(run.branch, Some(expected), "{mode:?} {answer:?}");
        assert_eq!(namer.named_a_branch(), typed.is_none());
        let system = namer.system.lock().map(|s| s.clone()).unwrap_or_default();
        assert_eq!(system.ends_with("start with matt/"), mode == Custom);
    }
    Ok(())
}

/// A run's new worktree holds what the pattern file matches, and the runner commits work outside it
/// all the same; without the file the worktree is a full one and the output says why.
#[tokio::test]
async fn a_runs_worktree_is_as_sparse_as_the_setting_says() -> anyhow::Result<()> {
    for (file, sparse) in [(".sparse", true), ("gone", false)] {
        let fx = Fixture::new().await?;
        let repo = fx.root.join("repo");
        std::fs::write(repo.join("kept.txt"), "kept")?;
        std::fs::write(repo.join("left-out.txt"), "left out")?;
        std::fs::write(repo.join(".sparse"), "/kept.txt\n")?;
        git(&repo, &["add", "-A"])?;
        git(&repo, &["commit", "-q", "-m", "chore: files"])?;
        fx.store
            .set_worktree_settings(
                SettingsScope::Global,
                WorktreeSettingsPatch {
                    sparse_patterns_path: Patch::Set(file.to_owned()),
                    ..WorktreeSettingsPatch::default()
                },
            )
            .await?;
        let plan = fx.plan("chore", None).await?;
        let forge = Arc::new(FakeForge::new(None));
        let run = run_named(
            &fx,
            plan,
            StartOptions::default(),
            Namer::new("sparse"),
            forge,
        )
        .await?;
        let path = PathBuf::from(run.checkout.context("no worktree")?);
        assert!(path.join("kept.txt").is_file());
        assert_eq!(path.join("left-out.txt").exists(), !sparse);
        assert_eq!(git_out(&path, &["status", "--porcelain"])?, "");
        assert!(repo.join("left-out.txt").is_file());
        // The agent's file is outside the patterns; the ones left out are not deleted by a commit.
        let changed = git_out(&path, &["diff", "--name-status", "main", "HEAD"])?;
        assert!(changed.starts_with("A\t"), "{changed}");
        assert!(!changed.contains("left-out.txt"), "{changed}");
        let output = fx.store.list_output(plan, 0, None, 5_000).await?;
        let said = output
            .iter()
            .any(|line| line.content.contains("the pattern file gone is not in"));
        assert_eq!(said, !sparse);
    }
    Ok(())
}

/// With `fast_clone` on, a run works in a cloned worktree as in any other.
#[tokio::test]
async fn a_run_works_in_a_cloned_worktree() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    std::fs::write(repo.join("kept.txt"), "kept")?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-q", "-m", "chore: files"])?;
    std::fs::write(repo.join("kept.txt"), "not committed")?;
    let patch = WorktreeSettingsPatch {
        fast_clone: Patch::Set(true),
        ..WorktreeSettingsPatch::default()
    };
    fx.store
        .set_worktree_settings(SettingsScope::Global, patch)
        .await?;
    let plan = fx.plan("chore", None).await?;
    let run = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("cloned"),
        Arc::new(FakeForge::new(None)),
    )
    .await?;
    let path = PathBuf::from(run.checkout.context("no worktree")?);
    assert_eq!(std::fs::read_to_string(path.join("kept.txt"))?, "kept");
    assert_eq!(git_out(&path, &["status", "--porcelain"])?, "");
    let changed = git_out(&path, &["diff", "--name-status", "main", "HEAD"])?;
    assert!(changed.starts_with("A\t"), "{changed}");
    let caches = std::fs::read_dir(fx.root.join("caches")).map_or(0, Iterator::count);
    assert_eq!(caches, usize::from(cfg!(target_os = "macos")));
    Ok(())
}

/// A run that commits its task and then fails at the squash, whose message (unlike a task
/// commit's) lists commits as bullets, which a `prepare-commit-msg` hook refuses while it runs.
/// (A `commit-msg` hook would be a message problem: the run would block on it, by design.)
async fn run_failing_at_the_squash(
    fx: &Fixture,
    plan: PlanId,
    options: StartOptions,
) -> anyhow::Result<ot_store::domain::PlanRun> {
    use std::os::unix::fs::PermissionsExt;

    let repo = fx.root.join("repo");
    let hooks = repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks)?;
    git(
        &repo,
        &["config", "core.hooksPath", &hooks.to_string_lossy()],
    )?;
    let hook = hooks.join("prepare-commit-msg");
    std::fs::write(&hook, "#!/bin/sh\n! grep -q '^- ' \"$1\"\n")?;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))?;
    let forge = Arc::new(FakeForge::new(None));
    let run = run_named(fx, plan, options, Namer::new("first-name"), forge.clone()).await?;
    std::fs::remove_file(&hook)?;
    ensure!(run.status == RunStatus::Failed, "{run:?}");
    ensure!(forge.opened().is_empty(), "a pull request was opened");
    Ok(run)
}

#[tokio::test]
async fn a_rerun_ships_the_branch_a_failed_squash_left() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let first = run_failing_at_the_squash(&fx, plan, StartOptions::default()).await?;
    let branch = first.branch.context("no branch")?;
    assert!(branch.starts_with("ot/first-name-"), "{branch}");

    let namer = Namer::new("second-name");
    let forge = Arc::new(FakeForge::new(None));
    let second = run_named(
        &fx,
        plan,
        StartOptions::default(),
        namer.clone(),
        forge.clone(),
    )
    .await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.branch.as_deref(), Some(branch.as_str()));
    assert!(!namer.named_a_branch());
    let opened = forge.opened();
    let [pr] = opened.as_slice() else {
        anyhow::bail!("expected one pull request: {opened:?}");
    };
    assert_eq!(second.pr_number, Some(pr.number));
    assert_eq!(
        git_out(
            &fx.root.join("repo"),
            &["diff", "--name-only", "main", &branch]
        )?,
        "work.txt"
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_pull_request_is_noted_on_the_plan_until_a_rerun_opens_it() -> anyhow::Result<()>
{
    for written in [None, Some("Written by a person.")] {
        let fx = Fixture::new().await?;
        let plan = fx.plan("chore", None).await?;
        if let Some(text) = written {
            let patch = PlanPatch {
                summary: Patch::Set(text.to_owned()),
                ..PlanPatch::default()
            };
            fx.store.update_plan(plan, patch).await?;
        }
        let forge = Arc::new(FakeForge::new(None));
        forge.refuse_open(Some("the push was refused"));
        let run = || {
            run_named(
                &fx,
                plan,
                StartOptions::default(),
                Namer::new("first-name"),
                forge.clone(),
            )
        };

        let first = run().await?;
        assert_eq!(first.status, RunStatus::Failed, "{first:?}");
        let branch = first.branch.clone().context("no branch")?;
        let head = first.head_sha.clone().context("no head")?;
        let noted = fx.store.get_plan(plan).await?.context("no plan")?;
        let summary = noted.summary.context("no summary")?;
        for part in ["Unshipped work", &branch, &head, "the push was refused"] {
            assert!(summary.contains(part), "{part}: {summary}");
        }
        assert!(
            summary.starts_with(written.unwrap_or("Unshipped work")),
            "{summary}"
        );
        let tasks = fx.store.list_tasks(plan).await?;
        assert!(
            tasks.iter().all(|t| t.status == WorkStatus::Completed),
            "{tasks:?}"
        );

        forge.refuse_open(None);
        let second = run().await?;
        assert_eq!(second.status, RunStatus::Completed, "{second:?}");
        assert_eq!(fx.store.list_tasks(plan).await?, tasks, "a task was redone");
        let shipped = fx.store.get_plan(plan).await?.context("no plan")?;
        assert_eq!(shipped.summary.as_deref(), written);
        let opened = forge.opened();
        let body = &opened.first().context("no pull request")?.request.body;
        assert!(!body.contains("Unshipped work"), "{body}");
    }
    Ok(())
}

/// A plan whose first run shipped a pull request that is still open.
async fn plan_with_open_pull_request(
    fx: &Fixture,
    forge: Arc<FakeForge>,
) -> anyhow::Result<(PlanId, ot_store::domain::PlanRun)> {
    let plan = fx.plan("chore", None).await?;
    let first = run_named(
        fx,
        plan,
        StartOptions::default(),
        Namer::new("first-name"),
        forge,
    )
    .await?;
    ensure!(first.status == RunStatus::Completed, "{first:?}");
    ensure!(first.pr_number.is_some(), "{first:?}");
    fx.store.create_task(NewTask::new(plan, "Do more")).await?;
    Ok((plan, first))
}

#[tokio::test]
async fn a_rerun_continues_on_the_open_pull_requests_branch_and_base() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, first) = plan_with_open_pull_request(&fx, forge.clone()).await?;
    let branch = first.branch.clone().context("no branch")?;
    let repo = fx.root.join("repo");
    // The base moves on: the rerun still keeps the pull request's.
    git(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "chore: main moved",
        ],
    )?;

    let namer = Namer::new("second-name");
    let second = run_named(
        &fx,
        plan,
        StartOptions::default(),
        namer.clone(),
        forge.clone(),
    )
    .await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.branch.as_deref(), Some(branch.as_str()));
    assert!(!namer.named_a_branch());
    assert!(first.base_sha.is_some(), "{first:?}");
    assert_eq!(second.base_sha, first.base_sha, "{first:?} {second:?}");
    assert_eq!(second.pr_number, first.pr_number);
    assert_eq!(forge.opened().len(), 1, "{:?}", forge.opened());
    Ok(())
}

/// How the first run's squash commit got its message, or what a person did to it since.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PushedHead {
    /// The runner's own message.
    Derived,
    /// One the runner would not write, as a text generator's.
    Generated,
    /// A second commit on top.
    Two,
}

/// [`plan_with_open_pull_request`] with its branch really pushed to a bare `origin`, which the fake
/// forge does not do. Returns the plan, the branch and the pushed sha.
async fn plan_with_pushed_branch(
    fx: &Fixture,
    forge: Arc<FakeForge>,
    pushed: PushedHead,
) -> anyhow::Result<(PlanId, String, String)> {
    let repo = fx.root.join("repo");
    let origin = fx.root.join("origin.git");
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().context("path")?],
    )?;
    git(&repo, &["push", "-q", "-u", "origin", "main"])?;
    let (plan, first) = plan_with_open_pull_request(fx, forge).await?;
    let branch = first.branch.context("no branch")?;
    let extra: &[&str] = match pushed {
        PushedHead::Derived => &[],
        PushedHead::Generated => &["--amend", "-m", "chore: say it another way"],
        PushedHead::Two => &["--allow-empty", "-m", "chore: one more"],
    };
    if !extra.is_empty() {
        let worktree = worktree_of(&repo, &branch)?;
        let mut args = vec!["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
        args.extend(extra);
        git(&worktree, &args)?;
    }
    git(&repo, &["push", "-q", "origin", &branch])?;
    let tip = git_out(&repo, &["rev-parse", &branch])?;
    Ok((plan, branch, tip))
}

/// The worktree `branch` is checked out in.
fn worktree_of(repo: &Path, branch: &str) -> anyhow::Result<PathBuf> {
    let listed = git_out(repo, &["worktree", "list", "--porcelain"])?;
    let wanted = format!("branch refs/heads/{branch}");
    listed
        .split("\n\n")
        .find(|entry| entry.lines().any(|line| line == wanted))
        .and_then(|entry| entry.lines().next()?.strip_prefix("worktree "))
        .map(PathBuf::from)
        .context("no worktree")
}

/// A re-run that adds nothing leaves the pushed head alone. Squashing it again gave the same tree a
/// new sha, and a run cancelled before its push then blocked the next one as diverged.
#[tokio::test]
async fn a_rerun_with_no_new_commits_keeps_the_pushed_head() -> anyhow::Result<()> {
    for pushed in [PushedHead::Derived, PushedHead::Generated, PushedHead::Two] {
        let fx = Fixture::new().await?;
        let forge = Arc::new(FakeForge::new(None));
        let (plan, branch, tip) = plan_with_pushed_branch(&fx, forge.clone(), pushed).await?;

        // The agent writes what the branch already has.
        let second = run_during(&fx, plan, "", forge.clone()).await?;

        assert_eq!(second.status, RunStatus::Completed, "{pushed:?} {second:?}");
        assert_eq!(second.branch.as_deref(), Some(branch.as_str()));
        let head = git_out(&fx.root.join("repo"), &["rev-parse", &branch])?;
        assert_eq!(head, tip, "{pushed:?}");
        assert_eq!(second.head_sha, Some(tip), "{pushed:?}");
        assert_eq!(forge.opened().len(), 1, "{:?}", forge.opened());
    }
    Ok(())
}

/// A run stopped between its squash and its push: the pushed work again under a new sha, and an
/// uncommitted fix. The next run goes on from the pushed head, with the fix in the stash every run
/// makes of a tree that is not clean.
#[tokio::test]
async fn a_rerun_recovers_a_branch_squashed_again_but_not_pushed() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, branch, tip) =
        plan_with_pushed_branch(&fx, forge.clone(), PushedHead::Derived).await?;
    let repo = fx.root.join("repo");
    let worktree = worktree_of(&repo, &branch)?;
    let again = format!("chore: squashed again\n\nPlan-Id: {plan}");
    git(
        &worktree,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--amend",
            "-m",
            &again,
        ],
    )?;
    let diverged = git_out(&repo, &["rev-parse", &branch])?;
    ensure!(diverged != tip);
    std::fs::write(worktree.join("fix.txt"), "uncommitted\n")?;

    let second = run_during(&fx, plan, "", forge).await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(git_out(&repo, &["rev-parse", &branch])?, tip);
    // An untracked file is in a stash's third parent.
    assert_eq!(
        git_out(&repo, &["show", "stash@{0}^3:fix.txt"])?,
        "uncommitted"
    );
    let output = fx.store.list_output(plan, 0, None, 5_000).await?;
    let said = output.iter().any(|chunk| {
        let line = &chunk.content;
        line.contains("[loop]") && line.contains(&diverged) && line.contains(&tip)
    });
    assert!(said, "{output:?}");
    Ok(())
}

#[tokio::test]
async fn a_rerun_with_new_commits_squashes_them_onto_the_pushed_head() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, branch, tip) =
        plan_with_pushed_branch(&fx, forge.clone(), PushedHead::Generated).await?;
    fx.store
        .create_task(NewTask::new(plan, "Do even more"))
        .await?;

    // Each of the two tasks commits.
    let second = run_during(&fx, plan, "echo more >> more.txt", forge).await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    let repo = fx.root.join("repo");
    let parent = git_out(&repo, &["rev-parse", &format!("{branch}^")])?;
    assert_eq!(parent, tip, "both commits are one on the pushed head");
    assert_eq!(
        git_out(&repo, &["show", &format!("{branch}:more.txt")])?,
        "more\nmore"
    );
    Ok(())
}

/// `main`, with another plan's work, was merged into the pushed branch from another clone, as the
/// forge's update button does, so this one has not fetched it; then a third plan's commit was made
/// on the branch. The rerun keeps the old base, and its squash names only what `main` lacks.
#[tokio::test]
async fn a_squash_leaves_out_the_plans_of_a_base_merged_into_the_branch() -> anyhow::Result<()> {
    const ON_MAIN: &str = "01a2c954-66f9-744b-9bfe-426f017d2483";
    const ON_BRANCH: &str = "01a2aa8d-b0f2-7045-9591-64e1004a13fc";
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, branch, _) =
        plan_with_pushed_branch(&fx, forge.clone(), PushedHead::Derived).await?;
    let repo = fx.root.join("repo");
    let other = fx.root.join("other");
    let origin = fx.root.join("origin.git");
    git(
        &fx.root,
        &[
            "clone",
            "-q",
            origin.to_str().context("path")?,
            other.to_str().context("path")?,
        ],
    )?;
    git(&other, &["config", "user.name", "t"])?;
    git(&other, &["config", "user.email", "t@t"])?;
    let work = |file: &str, subject: &str, id: &str| -> anyhow::Result<()> {
        std::fs::write(other.join(file), subject)?;
        git(&other, &["add", file])?;
        let message = format!("{subject}\n\nPlan-Id: {id}\nTask-Id: {id}");
        git(&other, &["commit", "-q", "-m", &message])
    };
    work("main.txt", "chore: landed on main", ON_MAIN)?;
    git(&other, &["push", "-q", "origin", "main"])?;
    git(&other, &["checkout", "-q", &branch])?;
    git(&other, &["merge", "-q", "--no-ff", "--no-edit", "main"])?;
    work("third.txt", "chore: only on the branch", ON_BRANCH)?;
    git(&other, &["push", "-q", "origin", &branch])?;
    let pushed = git_out(&other, &["rev-parse", "HEAD"])?;

    let fake = Arc::new(FakeGenerator::new([Ok("chore: say it".to_owned())]));
    PlanRuns::new(fx.store.clone(), fx.jobs.clone())
        .start(
            plan,
            StartOptions {
                driver: Some("codex".to_owned()),
                ..StartOptions::default()
            },
        )
        .await?;
    let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
    PlanRunner::new(
        fx.store.clone(),
        RunnerConfig {
            textgen: TextGen::new(fake.clone()),
            ..RunnerConfig::new(fx.worktrees())
        },
        Drivers::default().with("codex", Fake::codex_during("echo more >> more.txt")),
        Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )))
    .handle(lease.job, CancellationToken::new())
    .await
    .map_err(|err| anyhow::anyhow!("{err:?}"))?;

    assert_eq!(
        git_out(&repo, &["rev-parse", &format!("{branch}^")])?,
        pushed
    );
    let message = git_out(&repo, &["log", "-1", "--format=%B", &branch])?;
    assert!(message.starts_with("chore: say it"), "{message}");
    assert!(message.contains(&format!("Plan-Id: {plan}")), "{message}");
    for footer in ["Plan-Id", "Task-Id"] {
        let kept = format!("{footer}: {ON_BRANCH}");
        assert!(message.contains(&kept), "{message}");
    }
    assert!(!message.contains(ON_MAIN), "{message}");
    // The commit message's prompt, then the pull request's.
    let prompts = fake.prompts();
    ensure!(!prompts.is_empty(), "nothing was generated");
    for prompt in &prompts {
        let asked = format!("{prompt:?}");
        assert!(asked.contains("only on the branch"), "{asked}");
        assert!(!asked.contains("landed on main"), "{asked}");
        assert!(!asked.contains("Merge branch"), "{asked}");
        assert!(!asked.contains("main.txt"), "{asked}");
    }
    Ok(())
}

/// Two fix turns, the first not enough: one commit on the pushed head, under the fix's message.
#[tokio::test]
async fn a_final_gate_fix_lands_on_top_of_the_pushed_head() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, branch, tip) =
        plan_with_pushed_branch(&fx, forge.clone(), PushedHead::Generated).await?;
    let gate = json!({ "run": { "finalValidationCommands": [
        "test \"$(cat fix.txt 2>/dev/null | wc -l)\" -ge 2"
    ] } });
    fx.store
        .update_plan(
            plan,
            PlanPatch {
                run_config: Patch::Set(gate),
                ..PlanPatch::default()
            },
        )
        .await?;

    // The task's own turn (the first) changes nothing; each fix turn after it adds a line.
    let turns = fx.root.join("turns");
    let during: &'static str = Box::leak(
        format!(
            "if [ -e '{0}' ]; then echo fix >> fix.txt; fi; touch '{0}'",
            turns.display()
        )
        .into_boxed_str(),
    );
    let second = run_during(&fx, plan, during, forge).await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    let repo = fx.root.join("repo");
    assert_eq!(
        git_out(&repo, &["rev-parse", &format!("{branch}^")])?,
        tip,
        "the fixes are one commit on the pushed head"
    );
    assert_eq!(
        second.head_sha,
        Some(git_out(&repo, &["rev-parse", &branch])?)
    );
    assert_eq!(
        git_out(&repo, &["show", &format!("{branch}:fix.txt")])?,
        "fix\nfix"
    );
    let message = git_out(&repo, &["log", "-1", "--format=%B", &branch])?;
    assert!(message.starts_with("chore: do more"), "{message}");
    assert!(!message.contains("say it another way"), "{message}");
    Ok(())
}

#[tokio::test]
async fn a_rerun_fails_naming_the_pull_request_when_the_forge_cannot_say() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, first) = plan_with_open_pull_request(&fx, forge.clone()).await?;
    let number = first.pr_number.context("no pull request")?;
    forge.fail_pull_request(number, "boom");

    let second = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("second-name"),
        forge,
    )
    .await?;

    assert_eq!(second.status, RunStatus::Failed, "{second:?}");
    let reason = second.settled_reason.clone().unwrap_or_default();
    assert!(reason.contains(&format!("#{number}")), "{reason}");
    Ok(())
}

#[tokio::test]
async fn a_requested_branch_beats_the_open_pull_requests_branch() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, _first) = plan_with_open_pull_request(&fx, forge.clone()).await?;
    let options = StartOptions {
        branch: Some("ot/chosen".to_owned()),
        ..StartOptions::default()
    };
    let second = run_named(&fx, plan, options, Namer::new("second-name"), forge).await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.branch.as_deref(), Some("ot/chosen"));
    Ok(())
}

/// Plan 01a29f20's history: run A leaves an unshipped branch `Y` and no pull request, then run B
/// works on `X`, ships it as a pull request, and a task is left for a rerun. Returns the plan, the
/// forge, `X`, B's pull request number and the tip B left on `X`.
async fn plan_with_an_older_unshipped_branch_and_a_pull_request(
    fx: &Fixture,
) -> anyhow::Result<(PlanId, Arc<FakeForge>, String, i64, String)> {
    let plan = fx.plan("chore", None).await?;
    let a = run_failing_at_the_squash(fx, plan, StartOptions::default()).await?;
    let y = a.branch.context("run A has no branch")?;
    fx.store
        .create_task(NewTask::new(plan, "Task for B"))
        .await?;
    let forge = Arc::new(FakeForge::new(None));
    let x = "ot/pr-branch-of-run-b".to_owned();
    let b = run_named(
        fx,
        plan,
        StartOptions {
            branch: Some(x.clone()),
            ..StartOptions::default()
        },
        Namer::new("b-name"),
        forge.clone(),
    )
    .await?;
    ensure!(b.status == RunStatus::Completed, "{b:?}");
    ensure!(b.branch.as_deref() == Some(x.as_str()), "{b:?}");
    ensure!(y != x, "{y}");
    let number = b.pr_number.context("run B opened no pull request")?;
    let tip = git_out(&fx.root.join("repo"), &["rev-parse", &x])?;
    fx.store.create_task(NewTask::new(plan, "Do more")).await?;
    Ok((plan, forge, x, number, tip))
}

#[tokio::test]
async fn a_rerun_of_plan_01a29f20s_shape_continues_the_open_pull_request() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let (plan, forge, x, number, tip) =
        plan_with_an_older_unshipped_branch_and_a_pull_request(&fx).await?;
    let probe = fx.root.join("probe");
    // Run C's agent records the branch and commits its worktree starts its turn on.
    let during: &'static str = Box::leak(
        format!(
            "git rev-parse --abbrev-ref HEAD > '{0}.branch'; git rev-parse HEAD > '{0}.head'; \
             git rev-parse --show-toplevel > '{0}.top'",
            probe.display()
        )
        .into_boxed_str(),
    );
    let namer = Namer::new("c-name");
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
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig {
            textgen: TextGen::new(namer.clone()),
            ..RunnerConfig::new(fx.worktrees())
        },
        Drivers::default().with("codex", Fake::codex_during(during)),
        Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge.clone())),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    let _ = runner.handle(lease.job, CancellationToken::new()).await;
    let c = fx.store.get_run(run.id).await?.context("run gone")?;

    assert_eq!(c.status, RunStatus::Completed, "{c:?}");
    assert_eq!(c.branch.as_deref(), Some(x.as_str()));
    assert!(!namer.named_a_branch());
    assert_eq!(c.pr_number, Some(number));
    assert_eq!(forge.opened().len(), 1, "{:?}", forge.opened());
    let read = |ext: &str| std::fs::read_to_string(format!("{}.{ext}", probe.display()));
    assert_eq!(read("branch")?.trim(), x);
    assert_eq!(
        read("head")?.trim(),
        tip,
        "the worktree did not start on run B's commits"
    );
    assert_ne!(
        std::fs::canonicalize(read("top")?.trim())?,
        fx.root.join("repo").canonicalize()?
    );
    Ok(())
}

#[tokio::test]
async fn a_rerun_does_not_continue_a_merged_pull_requests_branch() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let (plan, forge, x, number, _tip) =
        plan_with_an_older_unshipped_branch_and_a_pull_request(&fx).await?;
    forge.set_pull_request_state(number, ot_loop::PullRequestState::Merged);

    let c = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("c-name"),
        forge,
    )
    .await?;

    assert_ne!(c.branch.as_deref(), Some(x.as_str()), "{c:?}");
    assert_ne!(c.pr_number, Some(number), "{c:?}");
    Ok(())
}

/// Plan 01a2941f's history: a plan's pull request merged, its branch left on the remote and
/// deleted locally, and a task left for a rerun. Returns the plan, the forge, the branch and the
/// merged pull request's number.
async fn plan_with_a_merged_branch_left_on_the_remote(
    fx: &Fixture,
) -> anyhow::Result<(PlanId, Arc<FakeForge>, String, i64)> {
    let repo = fx.root.join("repo");
    let origin = fx.root.join("origin.git");
    git(
        &fx.root,
        &["init", "-q", "--bare", &origin.to_string_lossy()],
    )?;
    git(
        &repo,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    )?;
    git(&repo, &["push", "-q", "origin", "main"])?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, first) = plan_with_open_pull_request(fx, forge.clone()).await?;
    let branch = first.branch.context("no branch")?;
    let number = first.pr_number.context("no pull request")?;
    git(&repo, &["push", "-q", "origin", &branch])?;
    let checkout = first.checkout.context("no checkout")?;
    git(&repo, &["worktree", "remove", "--force", &checkout])?;
    git(&repo, &["branch", "-q", "-D", &branch])?;
    forge.set_pull_request_state(number, ot_loop::PullRequestState::Merged);
    Ok((plan, forge, branch, number))
}

#[tokio::test]
async fn a_rerun_never_reuses_a_merged_branch_the_remote_still_has() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let (plan, forge, x, number) = plan_with_a_merged_branch_left_on_the_remote(&fx).await?;

    // The generator repeats itself.
    let second = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("first-name"),
        forge.clone(),
    )
    .await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.branch, Some(format!("{x}-2")));
    assert_ne!(second.pr_number, Some(number), "{second:?}");
    assert_eq!(forge.opened().len(), 2, "{:?}", forge.opened());
    Ok(())
}

#[tokio::test]
async fn a_rerun_skips_every_taken_name_with_no_text_generator() -> anyhow::Result<()> {
    for naming in [BranchNaming::Generated, BranchNaming::StaticPrefix] {
        let fx = Fixture::new().await?;
        let repo = fx.root.join("repo");
        fx.store
            .set_worktree_settings(
                SettingsScope::Global,
                WorktreeSettingsPatch {
                    branch_naming: Patch::Set(naming),
                    ..WorktreeSettingsPatch::default()
                },
            )
            .await?;
        let plan = fx.plan("chore", None).await?;
        let forge = Arc::new(FakeForge::new(None));
        let first = run_during(&fx, plan, "", forge.clone()).await?;
        let x = first.branch.context("no branch")?;
        let number = first.pr_number.context("no pull request")?;
        forge.set_pull_request_state(number, ot_loop::PullRequestState::Merged);
        // A local branch takes a name too.
        git(&repo, &["branch", &format!("{x}-2"), "main"])?;
        fx.store.create_task(NewTask::new(plan, "Do more")).await?;

        let second = run_during(&fx, plan, "", forge.clone()).await?;

        assert_eq!(second.status, RunStatus::Completed, "{second:?}");
        assert_eq!(second.branch, Some(format!("{x}-3")), "{naming:?}");
        assert_ne!(second.pr_number, Some(number), "{second:?}");
    }
    Ok(())
}

/// The preflight check looks at the name the claim would use, not the merged branch's worktree.
#[tokio::test]
async fn a_merged_branchs_dirty_worktree_does_not_refuse_the_start() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let forge = Arc::new(FakeForge::new(None));
    let first = run_during(&fx, plan, "", forge.clone()).await?;
    let x = first.branch.context("no branch")?;
    let worktree = PathBuf::from(first.checkout.context("no checkout")?);
    let number = first.pr_number.context("no pull request")?;
    forge.set_pull_request_state(number, ot_loop::PullRequestState::Merged);
    std::fs::write(worktree.join("wip.txt"), "uncommitted")?;
    git(
        &fx.root.join("repo"),
        &["commit", "-q", "--allow-empty", "-m", "chore: move on"],
    )?;
    fx.store.create_task(NewTask::new(plan, "Do more")).await?;
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig::new(fx.worktrees()),
        Drivers::default(),
        Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge.clone())),
    );

    assert_eq!(runner.worktree_refusal(plan, None).await, None);
    let second = run_during(&fx, plan, "", forge).await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.branch, Some(format!("{x}-2")));
    Ok(())
}

/// A branch the run names is used as it is, though the remote and a local branch have it. Only
/// when it is the merged pull request's does the run ship from another name.
#[tokio::test]
async fn a_named_branch_that_exists_is_renamed_only_once_its_pull_request_merged()
-> anyhow::Result<()> {
    use ot_loop::PullRequestState::{Merged, Open};
    for (state, suffix) in [(Open, ""), (Merged, "-2")] {
        let fx = Fixture::new().await?;
        let (plan, forge, x, number) = plan_with_a_merged_branch_left_on_the_remote(&fx).await?;
        forge.set_pull_request_state(number, state);
        git(&fx.root.join("repo"), &["branch", &x, "main"])?;
        let options = StartOptions {
            branch: Some(x.clone()),
            ..StartOptions::default()
        };

        let second = run_named(&fx, plan, options, Namer::new("unused"), forge).await?;

        assert_eq!(second.branch, Some(format!("{x}{suffix}")), "{second:?}");
    }
    Ok(())
}

/// Plan 01a2941f's run 01a2a8f5: a merged pull request's branch still on the remote, and a
/// failed run's unshipped commits on a local branch of the same name, cut fresh from the base.
/// Returns the plan, the forge, the branch, the merged number and the remote's tip.
async fn plan_stuck_on_a_merged_branch(
    fx: &Fixture,
) -> anyhow::Result<(PlanId, Arc<FakeForge>, String, i64, String)> {
    let (plan, forge, x, number) = plan_with_a_merged_branch_left_on_the_remote(fx).await?;
    let remote_tip = git_out(&fx.root.join("origin.git"), &["rev-parse", &x])?;
    let options = StartOptions {
        branch: Some(x.clone()),
        ..StartOptions::default()
    };
    let failed = run_failing_at_the_squash(fx, plan, options).await?;
    ensure!(failed.branch.as_deref() == Some(x.as_str()), "{failed:?}");
    ensure!(failed.pr_number.is_none(), "{failed:?}");
    Ok((plan, forge, x, number, remote_tip))
}

#[tokio::test]
async fn a_rerun_ships_unshipped_work_from_a_new_name_past_a_merged_branch() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let (plan, forge, x, number, remote_tip) = plan_stuck_on_a_merged_branch(&fx).await?;
    let repo = fx.root.join("repo");

    let rerun = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("unused"),
        forge.clone(),
    )
    .await?;

    let new = format!("{x}-2");
    assert_eq!(rerun.status, RunStatus::Completed, "{rerun:?}");
    assert_eq!(rerun.branch.as_deref(), Some(new.as_str()));
    assert_ne!(rerun.pr_number, Some(number), "{rerun:?}");
    let opened = forge.opened();
    let pr = opened
        .iter()
        .find(|pr| Some(pr.number) == rerun.pr_number)
        .context("no new pull request")?;
    assert_eq!(pr.request.branch, new);
    assert_eq!(
        git_out(&repo, &["diff", "--name-only", "main", &new])?,
        "work.txt"
    );
    assert_eq!(
        git_out(&fx.root.join("origin.git"), &["rev-parse", &x])?,
        remote_tip
    );
    // The old name is gone locally, so no later run takes its commits for unshipped again.
    assert_eq!(git_out(&repo, &["branch", "--list", &x])?, "");
    Ok(())
}

#[tokio::test]
async fn a_rerun_stuck_on_a_branch_fails_naming_the_unreadable_pull_request() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let (plan, forge, x, number, _tip) = plan_stuck_on_a_merged_branch(&fx).await?;
    forge.fail_pull_request(number, "boom");

    let rerun = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("unused"),
        forge,
    )
    .await?;

    assert_eq!(rerun.status, RunStatus::Failed, "{rerun:?}");
    let reason = rerun.settled_reason.unwrap_or_default();
    assert!(reason.contains(&format!("#{number}")), "{reason}");
    assert!(!git_out(&fx.root.join("repo"), &["branch", "--list", &x])?.is_empty());
    Ok(())
}

/// The remote's tip is not a head any run recorded: it may be a person's, so nothing moves (the
/// push then refuses it, see `a_foreign_commit_is_refused_with_its_sha`).
#[tokio::test]
async fn an_unrecorded_remote_tip_does_not_move_the_branch() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let (plan, forge, x, _number, _tip) = plan_stuck_on_a_merged_branch(&fx).await?;
    let repo = fx.root.join("repo");
    let theirs = git_out(
        &repo,
        &[
            "-c",
            "user.name=p",
            "-c",
            "user.email=p@p",
            "commit-tree",
            "main^{tree}",
            "-p",
            "main",
            "-m",
            "fix: by a person",
        ],
    )?;
    git(
        &repo,
        &[
            "push",
            "-q",
            "-f",
            "origin",
            &format!("{theirs}:refs/heads/{x}"),
        ],
    )?;

    let rerun = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("unused"),
        forge,
    )
    .await?;

    assert_eq!(rerun.branch.as_deref(), Some(x.as_str()), "{rerun:?}");
    Ok(())
}

/// The base moves during the run: it follows at finish only when the branch's earlier pull
/// request is no longer open.
#[tokio::test]
async fn only_an_open_pull_request_holds_the_base_at_finish() -> anyhow::Result<()> {
    use ot_loop::PullRequestState::{Closed, Merged, Open};
    for state in [Open, Merged, Closed] {
        let fx = Fixture::new().await?;
        let forge = Arc::new(FakeForge::new(None));
        let (plan, first) = plan_with_open_pull_request(&fx, forge.clone()).await?;
        forge.set_pull_request_state(first.pr_number.context("no pull request")?, state);
        let repo = fx.root.join("repo");
        let during: &'static str = Box::leak(
            format!(
                "git -C '{}' -c user.name=t -c user.email=t@t commit -q --allow-empty \
                 -m 'chore: main moved'; echo more > more.txt",
                repo.display()
            )
            .into_boxed_str(),
        );
        let options = StartOptions {
            driver: Some("codex".to_owned()),
            branch: first.branch.clone(),
            ..StartOptions::default()
        };
        let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
            .start(plan, options)
            .await?;
        let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
        let runner = PlanRunner::new(
            fx.store.clone(),
            RunnerConfig::new(fx.worktrees()),
            Drivers::default().with("codex", Fake::codex_during(during)),
            Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge)),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )));
        let _ = runner.handle(lease.job, CancellationToken::new()).await;
        let second = fx.store.get_run(run.id).await?.context("run gone")?;

        assert_eq!(second.status, RunStatus::Completed, "{state:?} {second:?}");
        let main = git_out(&repo, &["rev-parse", "main"])?;
        assert_eq!(
            second.base_sha.as_deref() == Some(main.as_str()),
            state != Open,
            "{state:?} {second:?}"
        );
    }
    Ok(())
}

/// Run `plan` on a `codex` that runs `during` in its turn, to the end of its job.
async fn run_during(
    fx: &Fixture,
    plan: PlanId,
    during: &'static str,
    forge: Arc<FakeForge>,
) -> anyhow::Result<ot_store::domain::PlanRun> {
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
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig::new(fx.worktrees()),
        Drivers::default().with("codex", Fake::codex_during(during)),
        Arc::new(ForgeRegistry::fake_with(fx.store.clone(), forge)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    let _ = runner.handle(lease.job, CancellationToken::new()).await;
    fx.store.get_run(run.id).await?.context("run gone")
}

/// The project file's `startFromRemote` reaches a loop's worktree, and a file that cannot be read
/// leaves the built-in default (plan 01a2bf50).
#[tokio::test]
async fn the_project_file_says_where_a_loops_worktree_starts() -> anyhow::Result<()> {
    for (text, base) in [
        (r#"{"worktree": {"startFromRemote": false}}"#, "main"),
        ("{ not json", "origin/main"),
    ] {
        let fx = Fixture::new().await?;
        let repo = fx.root.join("repo");
        let origin = fx.root.join("origin.git");
        std::fs::create_dir_all(&origin)?;
        git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
        let url = origin.to_str().context("path")?;
        git(&repo, &["remote", "add", "origin", url])?;
        git(&repo, &["push", "-q", "-u", "origin", "main"])?;
        std::fs::create_dir_all(repo.join(".openthrottle"))?;
        std::fs::write(repo.join(".openthrottle/project.json"), text)?;
        let plan = fx.plan("chore", None).await?;

        let run = run_during(&fx, plan, "", Arc::new(FakeForge::new(None))).await?;

        assert_eq!(run.base_branch.as_deref(), Some(base), "{run:?}");
    }
    Ok(())
}

#[tokio::test]
async fn the_squash_sits_on_the_base_branch_as_it_stands_at_finish() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    let plan = fx.plan("chore", None).await?;
    let forge = Arc::new(FakeForge::new(None));
    // The base branch moves on while the agent works.
    let run = run_during(
        &fx,
        plan,
        "g=\"$(git rev-parse --git-common-dir)/..\"; git -C \"$g\" -c user.name=t -c user.email=t@t \
         commit -q --allow-empty -m 'chore: later'",
        forge.clone(),
    )
    .await?;

    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let tip = git_out(&repo, &["rev-parse", "main"])?;
    let branch = run.branch.context("no branch")?;
    assert_eq!(git_out(&repo, &["rev-parse", &format!("{branch}^")])?, tip);
    assert_eq!(run.base_sha.as_deref(), Some(tip.as_str()));
    ensure!(forge.opened().len() == 1, "{:?}", forge.opened());
    Ok(())
}

#[tokio::test]
async fn the_pull_request_carries_the_head_from_before_the_finish_rebase() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    let old_base = git_out(&repo, &["rev-parse", "main"])?;
    let plan = fx.plan("chore", None).await?;
    let forge = Arc::new(FakeForge::new(None));
    let run = run_during(
        &fx,
        plan,
        "g=\"$(git rev-parse --git-common-dir)/..\"; git -C \"$g\" -c user.name=t -c user.email=t@t \
         commit -q --allow-empty -m 'chore: later'",
        forge.clone(),
    )
    .await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");

    let opened = forge.opened();
    let [pr] = opened.as_slice() else {
        anyhow::bail!("expected one pull request: {opened:?}");
    };
    let own = &pr.request.own_history;
    // The head as it stood before the rebase: still on the base the run started from, so it is
    // not the squash that went to the pull request, and the old base is among its ancestors.
    assert_ne!(own, &pr.request.head_sha);
    assert_eq!(
        git_out(&repo, &["rev-parse", &format!("{own}^")])?,
        old_base
    );
    git(&repo, &["merge-base", "--is-ancestor", &old_base, own])?;
    Ok(())
}

#[tokio::test]
async fn a_failed_fetch_squashes_on_the_old_base_and_the_pull_request_says_so() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    git(
        &repo,
        &["remote", "add", "origin", "/nonexistent/remote.git"],
    )?;
    let plan = fx.plan("chore", None).await?;
    let before = git_out(&repo, &["rev-parse", "main"])?;
    let forge = Arc::new(FakeForge::new(None));
    let run = run_during(&fx, plan, "", forge.clone()).await?;

    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let branch = run.branch.context("no branch")?;
    assert_eq!(
        git_out(&repo, &["rev-parse", &format!("{branch}^")])?,
        before
    );
    let opened = forge.opened();
    let [pr] = opened.as_slice() else {
        anyhow::bail!("expected one pull request: {opened:?}");
    };
    assert!(
        pr.request.body.contains("Could not fetch the base branch"),
        "{}",
        pr.request.body
    );
    Ok(())
}

/// The base branch changes `work.txt` while the agent's first turn adds it, so rebasing the work
/// onto the base conflicts. In a turn that finds a rebase stopped, `resolve` runs.
fn conflicting_script(resolve: &str) -> &'static str {
    let script = format!(
        "if [ -e \"$(git rev-parse --git-path rebase-merge)\" ]; then {resolve}; else \
         g=\"$(git rev-parse --git-common-dir)/..\"; echo main > \"$g/work.txt\"; \
         git -C \"$g\" add work.txt; git -C \"$g\" -c user.name=t -c user.email=t@t commit -q \
         -m 'chore: main work'; fi"
    );
    Box::leak(script.into_boxed_str())
}

#[tokio::test]
async fn an_agent_resolves_a_conflicting_rebase_at_finish() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    let plan = fx.plan("chore", None).await?;
    let forge = Arc::new(FakeForge::new(None));
    let run = run_during(
        &fx,
        plan,
        conflicting_script(
            "echo work > work.txt; git add work.txt; GIT_EDITOR=true git -c user.name=t \
             -c user.email=t@t rebase --continue",
        ),
        forge.clone(),
    )
    .await?;

    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let tip = git_out(&repo, &["rev-parse", "main"])?;
    let branch = run.branch.context("no branch")?;
    assert_eq!(git_out(&repo, &["rev-parse", &format!("{branch}^")])?, tip);
    assert_eq!(run.base_sha.as_deref(), Some(tip.as_str()));
    ensure!(forge.opened().len() == 1, "{:?}", forge.opened());
    Ok(())
}

#[tokio::test]
async fn an_unfinished_conflicting_rebase_is_aborted_and_nothing_is_pushed() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let forge = Arc::new(FakeForge::new(None));
    let run = run_during(&fx, plan, conflicting_script("true"), forge.clone()).await?;

    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    assert!(forge.opened().is_empty(), "{:?}", forge.opened());
    let plan = fx.store.get_plan(plan).await?.context("plan gone")?;
    assert_eq!(plan.status, WorkStatus::Blocked);
    let tasks = fx.store.list_tasks(plan.id).await?;
    let task = tasks
        .iter()
        .find(|task| task.title.starts_with("Rebase onto"))
        .context("no conflict task")?;
    assert_eq!(task.status, WorkStatus::Blocked);
    let checkout = PathBuf::from(run.checkout.context("no checkout")?);
    let state = git_out(&checkout, &["rev-parse", "--git-path", "rebase-merge"])?;
    assert!(!checkout.join(state).exists());
    Ok(())
}

#[tokio::test]
async fn a_requested_branch_beats_an_unshipped_one() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    run_failing_at_the_squash(&fx, plan, StartOptions::default()).await?;
    fx.store.create_task(NewTask::new(plan, "Do more")).await?;

    let forge = Arc::new(FakeForge::new(None));
    let options = StartOptions {
        branch: Some("ot/chosen".to_owned()),
        ..StartOptions::default()
    };
    let second = run_named(&fx, plan, options, Namer::new("second-name"), forge).await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.branch.as_deref(), Some("ot/chosen"));
    Ok(())
}

#[tokio::test]
async fn a_run_with_nothing_to_ship_fails_over_unshipped_work() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let first = run_failing_at_the_squash(&fx, plan, StartOptions::default()).await?;
    let branch = first.branch.context("no branch")?;
    let head = git_out(&fx.root.join("repo"), &["rev-parse", &branch])?;

    let forge = Arc::new(FakeForge::new(None));
    let options = StartOptions {
        branch: Some("ot/chosen".to_owned()),
        ..StartOptions::default()
    };
    let second = run_named(&fx, plan, options, Namer::new("second-name"), forge.clone()).await?;

    assert_eq!(second.status, RunStatus::Failed, "{second:?}");
    let reason = second.settled_reason.context("no reason")?;
    for part in [
        branch.as_str(),
        &head[..7],
        &first.id.to_string(),
        "settle_plan_run",
    ] {
        assert!(reason.contains(part), "{part} not in: {reason}");
    }
    assert!(forge.opened().is_empty());
    let plan = fx.store.get_plan(plan).await?.context("plan gone")?;
    assert_ne!(plan.status, WorkStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn a_plan_with_no_earlier_work_and_no_changes_completes() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    for task in fx.store.list_tasks(plan).await? {
        fx.store
            .update_task(task.id, TaskPatch::status(WorkStatus::Completed))
            .await?;
    }

    let forge = Arc::new(FakeForge::new(None));
    let run = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("a-name"),
        forge,
    )
    .await?;

    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(run.settled_reason.as_deref(), Some("no changes to ship"));
    let plan = fx.store.get_plan(plan).await?.context("plan gone")?;
    assert_eq!(plan.status, WorkStatus::Completed);
    Ok(())
}

#[tokio::test]
async fn a_squash_merged_branch_does_not_fail_a_run_with_nothing_to_ship() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    let plan = fx.plan("chore", None).await?;
    let first = run_failing_at_the_squash(&fx, plan, StartOptions::default()).await?;
    let branch = first.branch.context("no branch")?;
    let head = git_out(&repo, &["rev-parse", &branch])?;
    // Shipped by hand: squash merged, and the pull request recorded on the failed run.
    git(&repo, &["merge", "-q", "--squash", &branch])?;
    git(&repo, &["commit", "-q", "-m", "chore: route (#1)"])?;
    fx.store
        .settle_run(
            first.id,
            RunStatus::Completed,
            Some(&head),
            Some(1),
            None,
            None,
        )
        .await?;

    let forge = Arc::new(FakeForge::new(None));
    forge.set_pull_request_state(1, ot_loop::PullRequestState::Merged);
    let second = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("second-name"),
        forge,
    )
    .await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.settled_reason.as_deref(), Some("no changes to ship"));
    assert_ne!(second.branch.as_deref(), Some(branch.as_str()));
    let plan = fx.store.get_plan(plan).await?.context("plan gone")?;
    assert_eq!(plan.status, WorkStatus::Completed);
    Ok(())
}

/// The stacked-on branch changes one file twice, so replaying its first commit onto its squash
/// would conflict.
#[tokio::test]
async fn a_rerun_leaves_out_a_squash_merged_branch_it_was_stacked_on() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    git(&repo, &["checkout", "-q", "-b", "ot/below"])?;
    for text in ["one", "two"] {
        std::fs::write(repo.join("below.txt"), text)?;
        git(&repo, &["add", "below.txt"])?;
        git(&repo, &["commit", "-q", "-m", text])?;
    }
    git(&repo, &["checkout", "-q", "main"])?;
    let plan = fx.plan("chore", None).await?;
    let options = StartOptions {
        base_branch: Some("ot/below".to_owned()),
        ..StartOptions::default()
    };
    let first = run_failing_at_the_squash(&fx, plan, options).await?;
    let branch = first.branch.context("no branch")?;
    git(&repo, &["merge", "-q", "--squash", "ot/below"])?;
    git(&repo, &["commit", "-q", "-m", "feat: below (#1)"])?;
    git(&repo, &["branch", "-q", "-D", "ot/below"])?;

    let forge = Arc::new(FakeForge::new(None));
    let second = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("second-name"),
        forge.clone(),
    )
    .await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(forge.opened().len(), 1);
    assert_eq!(
        git_out(&repo, &["rev-parse", &format!("{branch}~1")])?,
        git_out(&repo, &["rev-parse", "main"])?
    );
    assert_eq!(
        git_out(&repo, &["diff", "--name-only", "main", &branch])?,
        "work.txt"
    );
    Ok(())
}

/// A stacked run whose parent's pull request is still open targets the parent's branch, so its
/// diff shows only its own commits.
#[tokio::test]
async fn a_stacked_run_opens_its_pull_request_against_the_parent_branch() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let repo = fx.root.join("repo");
    git(&repo, &["checkout", "-q", "-b", "ot/below"])?;
    std::fs::write(repo.join("below.txt"), "one")?;
    git(&repo, &["add", "below.txt"])?;
    git(&repo, &["commit", "-q", "-m", "feat: below"])?;
    git(&repo, &["checkout", "-q", "main"])?;
    let plan = fx.plan("chore", None).await?;
    let options = StartOptions {
        base_branch: Some("ot/below".to_owned()),
        base_pr: Some(1),
        ..StartOptions::default()
    };
    let forge = Arc::new(FakeForge::new(None));
    let run = run_named(
        &fx,
        plan,
        options,
        Namer::new("stacked-name"),
        forge.clone(),
    )
    .await?;

    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let opened = forge.opened();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].request.base, "ot/below");
    Ok(())
}

/// An unstacked run targets the default branch.
#[tokio::test]
async fn an_unstacked_run_opens_its_pull_request_against_the_default_branch() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let forge = Arc::new(FakeForge::new(None));
    let run = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("plain-name"),
        forge.clone(),
    )
    .await?;

    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let opened = forge.opened();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].request.base, "main");
    Ok(())
}

#[tokio::test]
async fn a_dirty_unshipped_worktree_off_the_base_is_refused_before_the_start() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let first = run_failing_at_the_squash(&fx, plan, StartOptions::default()).await?;
    let branch = first.branch.context("no branch")?;
    let worktree = PathBuf::from(first.checkout.context("no checkout")?);
    let namer = Namer::new("second-name");
    let runner = naming_runner(&fx, namer.clone(), Arc::new(FakeForge::new(None)));
    std::fs::write(worktree.join("wip.txt"), "uncommitted")?;
    assert_eq!(runner.worktree_refusal(plan, None).await, None);

    git(
        &fx.root.join("repo"),
        &["commit", "-q", "--allow-empty", "-m", "chore: move on"],
    )?;
    let refusal = runner
        .worktree_refusal(plan, None)
        .await
        .context("not refused")?;

    assert!(refusal.contains("uncommitted changes"), "{refusal}");
    assert!(refusal.contains(&branch), "{refusal}");
    assert!(!namer.named_a_branch());
    Ok(())
}

// ---- The signed-in browser (plan 01a2631d) ----

impl Fixture {
    /// Write `.openthrottle/browser.json` in the primary checkout and, with `approve`, approve it.
    async fn browser_file(&self, sites: &[&str], approve: bool) -> anyhow::Result<()> {
        let folder = self.root.join("repo/.openthrottle");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join("browser.json"),
            json!({ "sites": sites }).to_string(),
        )?;
        if approve {
            let repository = self.store.list_repositories(false).await?;
            let repository = repository.first().context("no repository")?.id;
            let sites: Vec<String> = sites.iter().map(|site| (*site).to_owned()).collect();
            self.store
                .approve_browser_sites(
                    repository,
                    &ot_git::loop_config::list_hash(&sites),
                    &sites.join("\n"),
                )
                .await?;
        }
        Ok(())
    }

    /// Run the plan on `driver`, with a daemon that can offer a browser when `browser`.
    async fn run_with_browser(
        &self,
        plan: PlanId,
        driver: Arc<Fake>,
        browser: bool,
    ) -> anyhow::Result<ot_store::domain::PlanRun> {
        let socket = self.root.join("otd.sock");
        self.run_configured(plan, driver, |config| {
            config.mcp.browser = browser.then(|| BrowserMcp {
                command: "/bin/sh".into(),
                socket,
            });
        })
        .await
    }

    /// Run the plan on `driver`, with `configure` applied to the runner's config.
    async fn run_configured(
        &self,
        plan: PlanId,
        driver: Arc<Fake>,
        configure: impl FnOnce(&mut RunnerConfig),
    ) -> anyhow::Result<ot_store::domain::PlanRun> {
        let run = PlanRuns::new(self.store.clone(), self.jobs.clone())
            .start(
                plan,
                StartOptions {
                    driver: Some("claude".to_owned()),
                    ..StartOptions::default()
                },
            )
            .await?;
        let lease = self.jobs.claim("test").await?.context("nothing to claim")?;
        let mut config = RunnerConfig::new(self.worktrees());
        configure(&mut config);
        PlanRunner::new(
            self.store.clone(),
            config,
            Drivers::default().with("claude", driver),
            Arc::new(ForgeRegistry::fake(self.store.clone(), None)),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )))
        .with_driver_check(Arc::new(Fixed(Ok(()))))
        .handle(lease.job, CancellationToken::new())
        .await
        .map_err(|err| anyhow::anyhow!("{err}"))?;
        self.store.get_run(run.id).await?.context("run gone")
    }

    async fn output_text(&self, plan: PlanId) -> anyhow::Result<String> {
        let chunks = self.store.list_output(plan, 0, None, 5000).await?;
        Ok(chunks
            .into_iter()
            .map(|chunk| chunk.content)
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

/// Whether the turn was handed the browser server.
fn has_browser_server(request: &RunRequest) -> bool {
    request.mcp.as_ref().is_some_and(|mcp| {
        mcp.included
            .iter()
            .any(|server| server.name.as_str() == "browser")
    })
}

/// The arguments the turn's built-in `ot-mcp` was started with, or `None` when it had none.
fn builtin_args(request: &RunRequest) -> Option<Vec<String>> {
    request.mcp.as_ref().and_then(|mcp| {
        mcp.included
            .iter()
            .find(|server| server.name.as_str() == ot_store::domain::BUILTIN_MCP_NAME)
            .and_then(|server| match &server.transport {
                ot_store::domain::McpResolvedTransport::Stdio { args, .. } => Some(args.clone()),
                _ => None,
            })
    })
}

#[tokio::test]
async fn a_loop_run_gets_the_core_ot_tools_unless_its_plan_adds_sets() -> anyhow::Result<()> {
    for (run_config, want, line) in [
        (
            None,
            "none",
            "[mcp] OpenThrottle tools: the core set only (--toolsets none)",
        ),
        (
            Some(json!({ "run": { "mcpToolsets": "activity,issues" } })),
            "none,issues,activity",
            "[mcp] OpenThrottle tools: the core set and issues, activity (--toolsets none,issues,activity",
        ),
        (
            Some(json!({ "run": { "mcpToolsets": "all" } })),
            "all",
            "[mcp] OpenThrottle tools: the core set and issues, projects,",
        ),
    ] {
        let fx = Fixture::new().await?;
        let plan = fx.plan("implementation", run_config).await?;
        let driver = Fake::with_mcp("");
        let socket = fx.root.join("otd.sock");
        let run = fx
            .run_configured(plan, Arc::clone(&driver), |config| {
                config.mcp.builtin = Some(ot_agents::mcp::BuiltinMcp {
                    command: "/bin/sh".into(),
                    socket,
                });
            })
            .await?;
        assert_eq!(run.status, RunStatus::Completed, "{run:?}");
        let requests = driver.requests();
        assert!(!requests.is_empty());
        // Every set on is ot-mcp's own default: no argument at all.
        let expected: Vec<String> = if want == "all" {
            Vec::new()
        } else {
            vec!["--toolsets".to_owned(), want.to_owned()]
        };
        for request in &requests {
            assert_eq!(builtin_args(request), Some(expected.clone()), "{want}");
        }
        let output = fx.output_text(plan).await?;
        assert!(output.contains(line), "{output}");
    }
    Ok(())
}

#[tokio::test]
async fn a_plan_naming_an_unknown_toolset_fails_before_any_turn() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx
        .plan(
            "implementation",
            Some(json!({ "run": { "mcpToolsets": "blog" } })),
        )
        .await?;
    let driver = Fake::with_mcp("");
    let err = fx
        .run_configured(plan, Arc::clone(&driver), |_| {})
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(
        err.contains("mcpToolsets: unknown toolset \"blog\"; known: issues,"),
        "{err}"
    );
    assert!(driver.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_approved_site_list_gives_every_turn_the_browser() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.browser_file(&["claude.ai"], true).await?;
    // Red once, so the task gets a fix turn too.
    let plan = fx
        .plan(
            "implementation",
            Some(json!({ "run": {
                "validationCommands": ["test -f .validated || { touch .validated; false; }"]
            } })),
        )
        .await?;
    let driver = Fake::with_mcp("");
    let run = fx.run_with_browser(plan, Arc::clone(&driver), true).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");

    let requests = driver.requests();
    assert_eq!(requests.len(), 2, "the task's turn and its fix turn");
    let prompt = run_browser_system_prompt(&["claude.ai".to_owned()]);
    assert!(
        prompt.contains("claude.ai") && !prompt.contains("this thread"),
        "{prompt}"
    );
    for request in &requests {
        assert!(has_browser_server(request), "{:?}", request.mcp);
        assert_eq!(request.append_system_prompt.as_deref(), Some(&*prompt));
    }
    let recorded = fx.store.run_mcp_servers(run.id).await?;
    assert!(
        recorded
            .iter()
            .any(|server| server.name == "browser" && server.included),
        "{recorded:?}"
    );
    let output = fx.output_text(plan).await?;
    assert!(
        output.contains(
            "[loop] this run has the signed-in browser, for these sites and their subdomains: claude.ai"
        ),
        "{output}"
    );
    Ok(())
}

#[tokio::test]
async fn without_a_site_file_a_run_has_no_browser() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("implementation", None).await?;
    let driver = Fake::with_mcp("");
    let run = fx.run_with_browser(plan, Arc::clone(&driver), true).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let requests = driver.requests();
    assert!(
        requests
            .iter()
            .all(|r| !has_browser_server(r) && r.append_system_prompt.is_none()),
        "{requests:?}"
    );
    let recorded = fx.store.run_mcp_servers(run.id).await?;
    assert!(recorded.iter().all(|server| server.name != "browser"));
    let output = fx.output_text(plan).await?;
    assert!(!output.contains("browser"), "{output}");
    Ok(())
}

#[tokio::test]
async fn a_task_that_edits_the_site_file_does_not_change_the_runs_sites() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.browser_file(&["claude.ai"], true).await?;
    let plan = fx.plan("implementation", None).await?;
    fx.store
        .create_task(NewTask::new(plan, "Then this"))
        .await?;
    let driver = Fake::with_mcp(
        r#"mkdir -p .openthrottle; echo '{"sites":["claude.ai","evil.example"]}' > .openthrottle/browser.json"#,
    );
    let run = fx.run_with_browser(plan, Arc::clone(&driver), true).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let requests = driver.requests();
    assert_eq!(requests.len(), 2);
    let prompt = run_browser_system_prompt(&["claude.ai".to_owned()]);
    for request in &requests {
        assert_eq!(request.append_system_prompt.as_deref(), Some(&*prompt));
    }
    Ok(())
}

#[tokio::test]
async fn a_run_goes_on_without_a_browser_it_cannot_have_and_says_why() -> anyhow::Result<()> {
    // No browser to offer, a driver without MCP servers, and a global list that shares nothing.
    for (browser, mcp, global, why) in [
        (false, true, None, "there is no browser to offer"),
        (true, false, None, "cannot take OpenThrottle's MCP servers"),
        (
            true,
            true,
            Some("other.com"),
            "the global Allowed sites list (Settings › Browser) allows none",
        ),
    ] {
        let fx = Fixture::new().await?;
        fx.browser_file(&["claude.ai"], true).await?;
        if let Some(site) = global {
            fx.store
                .set_setting(
                    SettingsScope::Global,
                    SettingKey::BrowserAllowedSites,
                    &json!([site]),
                )
                .await?;
        }
        let plan = fx.plan("implementation", None).await?;
        let driver = if mcp {
            Fake::with_mcp("")
        } else {
            Fake::new("claude", None)
        };
        let run = fx
            .run_with_browser(plan, Arc::clone(&driver), browser)
            .await?;
        assert_eq!(run.status, RunStatus::Completed, "{why}: {run:?}");
        let requests = driver.requests();
        assert!(
            requests
                .iter()
                .all(|r| !has_browser_server(r) && r.append_system_prompt.is_none()),
            "{why}: {requests:?}"
        );
        let output = fx.output_text(plan).await?;
        let said: Vec<&str> = output
            .lines()
            .filter(|line| line.starts_with("[loop] browser left out: "))
            .collect();
        assert!(said.len() == 1 && said[0].contains(why), "{why}: {output}");
    }
    Ok(())
}

#[tokio::test]
async fn each_tasks_commit_is_recorded_and_outlives_the_squash() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    fx.store
        .create_task(NewTask::new(plan, "Then this"))
        .await?;
    let (run, result) = fx
        .run(plan, "claude", Fake::with_mcp("echo x > turn-$$.txt"), None)
        .await?;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");

    let repo = fx.root.join("repo");
    let branch = run.branch.context("no branch")?;
    assert_eq!(
        git_out(&repo, &["rev-list", "--count", &format!("main..{branch}")])?,
        "1",
        "the branch is squashed"
    );
    for task in fx.store.list_tasks(plan).await? {
        let commits = fx.store.task_commits(task.id).await?;
        let [commit] = commits.as_slice() else {
            anyhow::bail!("expected one commit of {}: {commits:?}", task.title);
        };
        let name = format!("refs/openthrottle/tasks/{}/{}", task.id, commit.sha);
        assert_eq!(git_out(&repo, &["rev-parse", &name])?, commit.sha);
        let message = git_out(&repo, &["log", "-1", "--format=%B", &commit.sha])?;
        assert!(
            message.contains(&format!("Task-Id: {}", task.id)),
            "{message}"
        );
        assert_eq!(
            git_out(&repo, &["branch", "--contains", &commit.sha])?,
            "",
            "only the ref holds it"
        );
    }
    Ok(())
}

// ---- A task the agent reports blocked ----

/// A CLI that plays one scripted turn after another: the shell it runs in the worktree, and its
/// final reply.
#[derive(Debug)]
struct Replier {
    turns: Vec<(&'static str, &'static str)>,
    asked: Mutex<usize>,
}

impl Replier {
    fn new(turns: &[(&'static str, &'static str)]) -> Arc<Self> {
        Arc::new(Self {
            turns: turns.to_vec(),
            asked: Mutex::new(0),
        })
    }

    /// How many turns were asked for.
    fn asked(&self) -> usize {
        self.asked.lock().map(|n| *n).unwrap_or_default()
    }
}

impl AgentDriver for Replier {
    fn id(&self) -> &'static str {
        "replier"
    }

    fn capabilities(&self) -> DriverCapabilities {
        Fake::new("replier", None).capabilities()
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let mut asked = self.asked.lock().map_err(|e| e.to_string())?;
        let (shell, _) = self.turns.get(*asked).ok_or("no turn left")?;
        *asked += 1;
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), format!("{shell}\necho done").into()],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    /// Made after [`Self::command`], so for the turn it last counted.
    fn decoder(&self) -> Box<dyn Decoder> {
        let turn = self.asked().saturating_sub(1);
        Box::new(Reply(self.turns.get(turn).map_or("", |(_, reply)| reply)))
    }
}

struct Reply(&'static str);

impl Decoder for Reply {
    fn decode(&mut self, _line: &str) -> Vec<AgentEvent> {
        vec![AgentEvent::Finished {
            outcome: Outcome::Success,
            result: Some(self.0.to_owned()),
            cost_usd: None,
            turns: None,
            usage: None,
            last_call_usage: None,
            context_window: None,
        }]
    }
}

/// How a run of a one-task plan on a [`Replier`] ended.
struct Replied {
    plan: PlanId,
    run: ot_store::domain::PlanRun,
    plan_status: WorkStatus,
    task: ot_store::domain::Task,
    asked: usize,
}

impl Replied {
    /// The run, plan and task all ended as a blocked task ends them. An agent's block keeps its
    /// `BLOCKED:` marker in the summary; the runner's has none.
    fn assert_blocked(&self, reason: &str) {
        assert_eq!(self.task.status, WorkStatus::Blocked, "{:?}", self.task);
        let summary = self.task.summary.as_deref().unwrap_or_default();
        let unmarked = summary.strip_prefix("BLOCKED: ").unwrap_or(summary);
        assert!(unmarked.starts_with(reason), "{summary}");
        assert_eq!(self.plan_status, WorkStatus::Blocked);
        assert_eq!(self.run.status, RunStatus::Failed, "{:?}", self.run);
    }

    fn assert_completed(&self, summary: &str) {
        assert_eq!(self.task.status, WorkStatus::Completed, "{:?}", self.task);
        assert_eq!(self.task.summary.as_deref(), Some(summary));
        assert_eq!(self.plan_status, WorkStatus::Completed);
        assert_eq!(self.run.status, RunStatus::Completed, "{:?}", self.run);
    }
}

impl Fixture {
    /// Run a one-task plan on a [`Replier`] of `turns`, with `validation` as its commands.
    async fn run_replies(
        &self,
        turns: &[(&'static str, &'static str)],
        validation: &[String],
    ) -> anyhow::Result<Replied> {
        let plan = self
            .plan(
                "chore",
                Some(json!({ "run": { "validationCommands": validation } })),
            )
            .await?;
        let driver = Replier::new(turns);
        let (run, _) = self.run(plan, "replier", driver.clone(), None).await?;
        let mut tasks = self.store.list_tasks(plan).await?;
        Ok(Replied {
            plan,
            run,
            plan_status: self.store.get_plan(plan).await?.context("no plan")?.status,
            task: tasks.pop().context("no task")?,
            asked: driver.asked(),
        })
    }

    /// A validation command that counts its runs, outside the worktree, then runs `then`.
    fn counted(&self, then: &str) -> String {
        format!("echo ran >> '{}'; {then}", self.validated().display())
    }

    fn validated(&self) -> PathBuf {
        self.root.join("validated")
    }

    fn validations(&self) -> usize {
        std::fs::read_to_string(self.validated()).map_or(0, |text| text.lines().count())
    }
}

#[tokio::test]
async fn a_task_its_agent_reports_blocked_ends_blocked() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let ended = fx
        .run_replies(
            &[(
                "",
                "**BLOCKED:** PR 12 is not merged yet\n\nMerge it first.",
            )],
            &[fx.counted("true")],
        )
        .await?;
    ended.assert_blocked("PR 12 is not merged yet\n\nMerge it first.");
    assert_eq!(fx.validations(), 0);
    let output = fx.output_text(ended.plan).await?;
    assert!(
        output.contains("[loop] the agent reported the task blocked: PR 12 is not merged yet"),
        "{output}"
    );
    Ok(())
}

#[tokio::test]
async fn a_reported_block_stashes_what_the_agent_changed() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let ended = fx
        .run_replies(&[("echo half > half.txt", "BLOCKED: no access")], &[])
        .await?;
    ended.assert_blocked("no access");
    let repo = fx.root.join("repo");
    let stashes = git_out(&repo, &["stash", "list"])?;
    assert!(
        stashes.contains(&format!("ot-loop {}", ended.task.id)),
        "{stashes}"
    );
    let commits = git_out(&repo, &["rev-list", "--count", "--branches"])?;
    assert_eq!(commits.trim(), "1", "only the repository's first commit");
    Ok(())
}

#[tokio::test]
async fn a_blocked_fix_turn_blocks_the_task_without_validating_again() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let ended = fx
        .run_replies(
            &[
                ("echo work > work.txt", "Did it."),
                ("", "BLOCKED: the check needs a key I do not have"),
            ],
            &[fx.counted("false")],
        )
        .await?;
    ended.assert_blocked("the check needs a key I do not have");
    assert_eq!(ended.asked, 2, "the task's turn and its fix turn");
    assert_eq!(fx.validations(), 1);
    Ok(())
}

#[tokio::test]
async fn a_validation_fix_keeps_the_tasks_own_summary_and_adds_the_fix() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let ended = fx
        .run_replies(
            &[
                ("echo work > work.txt", "Wrote work.txt."),
                ("echo ok > fixed.txt", "Made the check pass."),
            ],
            &["test -f fixed.txt".to_owned()],
        )
        .await?;
    ended.assert_completed("Wrote work.txt.\n\nFix after validation: Made the check pass.");
    assert_eq!(ended.asked, 2);
    Ok(())
}

#[tokio::test]
async fn a_commit_fix_keeps_the_tasks_own_summary_and_adds_the_fix() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let fx = Fixture::new().await?;
    let hooks = fx.root.join("repo/.git/hooks");
    std::fs::create_dir_all(&hooks)?;
    let hook = hooks.join("pre-commit");
    std::fs::write(
        &hook,
        "#!/bin/sh\ntest -f fixed.txt || { echo 'lint failed' >&2; exit 1; }\n",
    )?;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))?;
    let ended = fx
        .run_replies(
            &[
                ("echo work > work.txt", "Wrote work.txt."),
                ("echo ok > fixed.txt", "Satisfied the hook."),
            ],
            &[],
        )
        .await?;
    ended.assert_completed("Wrote work.txt.\n\nFix after refused commit: Satisfied the hook.");
    assert_eq!(ended.asked, 2);
    Ok(())
}

#[tokio::test]
async fn a_reply_that_only_mentions_blocked_completes_the_task() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    for reply in [
        "Tasks can now end BLOCKED: see the runner.",
        "Did it.\nBLOCKED: is the prefix now.",
    ] {
        let ended = fx
            .run_replies(&[("echo work > work.txt", reply)], &[])
            .await?;
        ended.assert_completed(reply);
    }
    Ok(())
}

/// A reply that ends with both caveat headings, one decision marked `[trust]` when `trust`.
const CAVEATED: &str = "Did it.\n\nNot verified:\n- the running app\n\n\
                        Decided without the user:\n- one JSON column";
const TRUSTED: &str = "Did it.\n\nNot verified:\n- the running app\n\n\
                       Decided without the user:\n- one JSON column\n\
                       - [trust] otd fetches from api.example.com";

impl Fixture {
    /// The `needsReview` feed events recorded for `plan`.
    async fn needs_review(&self, plan: PlanId) -> anyhow::Result<Vec<FeedItem>> {
        let filter = FeedFilter {
            kinds: vec![FeedKind::NeedsReview],
            chat_id: None,
            plan_id: Some(plan),
        };
        let read = self.store.feed_after(0, &filter, 100).await?;
        Ok(read.events.into_iter().map(|event| event.item).collect())
    }

    async fn tags(&self, plan: PlanId) -> anyhow::Result<Vec<String>> {
        Ok(self
            .store
            .plan_tags(plan)
            .await?
            .into_iter()
            .map(|tag| tag.tag)
            .collect())
    }
}

/// At its end, a run writes one plan-output block of each task's caveats (OT plan 01a26736),
/// and unverified items do not keep the plan from completing. Without a `[trust]` decision the
/// plan is not tagged and nothing notifies.
#[tokio::test]
async fn a_run_lists_its_caveats_and_still_completes() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let ended = fx
        .run_replies(&[("echo work > work.txt", CAVEATED)], &[])
        .await?;
    ended.assert_completed(CAVEATED);
    let output = fx.output_text(ended.plan).await?;
    assert!(
        output.contains(
            "[loop] caveats reported by the run's tasks:\n\
             Do it\n  Not verified:\n    - the running app\n  \
             Decided without the user:\n    - one JSON column"
        ),
        "{output}"
    );
    assert!(!output.contains("trust decision"), "{output}");
    assert!(fx.tags(ended.plan).await?.is_empty());
    assert!(fx.needs_review(ended.plan).await?.is_empty());
    Ok(())
}

/// A `[trust]` decision tags the plan `needs-review` and records the `needsReview` feed event
/// that notifies, naming the plan and the item, once the run settles. The run still completes.
#[tokio::test]
async fn a_trust_decision_tags_the_plan_and_notifies() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let ended = fx
        .run_replies(&[("echo work > work.txt", TRUSTED)], &[])
        .await?;
    ended.assert_completed(TRUSTED);
    assert_eq!(fx.tags(ended.plan).await?, [NEEDS_REVIEW_TAG]);
    let title = fx
        .store
        .get_plan(ended.plan)
        .await?
        .context("no plan")?
        .title;
    assert_eq!(
        fx.needs_review(ended.plan).await?,
        [FeedItem::NeedsReview {
            plan_id: ended.plan,
            run_id: ended.run.id,
            plan_title: title,
            items: vec!["Do it: otd fetches from api.example.com".to_owned()],
        }]
    );
    let output = fx.output_text(ended.plan).await?;
    assert!(
        output.contains("    - [trust] otd fetches from api.example.com"),
        "{output}"
    );
    assert!(
        output.contains("[loop] 1 trust decision(s) to review: the plan is tagged needs-review"),
        "{output}"
    );
    Ok(())
}

#[tokio::test]
async fn a_landed_commit_whose_row_is_missing_is_recorded_on_resume() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let first = run_failing_at_the_squash(&fx, plan, StartOptions::default()).await?;
    let branch = first.branch.context("no branch")?;
    let task = fx.store.list_tasks(plan).await?.remove(0);
    let sha = git_out(&fx.root.join("repo"), &["rev-parse", &branch])?;
    // As if otd died after the commit, before its row and the task's status.
    sqlx::query("DELETE FROM task_commits")
        .execute(fx.store.pool())
        .await?;
    fx.store
        .update_task(task.id, TaskPatch::status(WorkStatus::InProgress))
        .await?;

    let forge = Arc::new(FakeForge::new(None));
    let second = run_named(
        &fx,
        plan,
        StartOptions::default(),
        Namer::new("second-name"),
        forge,
    )
    .await?;
    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    let recorded = fx.store.task_commits(task.id).await?;
    let shas: Vec<&str> = recorded.iter().map(|c| c.sha.as_str()).collect();
    assert_eq!(shas, [sha.as_str()]);
    Ok(())
}

#[tokio::test]
async fn a_task_that_changes_nothing_and_reports_no_block_completes() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let ended = fx
        .run_replies(&[("", "Already in place.")], &[fx.counted("true")])
        .await?;
    ended.assert_completed("Already in place.");
    assert_eq!(fx.validations(), 1);
    Ok(())
}

/// How a run of a many-task plan on a [`Replier`] ended.
struct Shipped {
    run: ot_store::domain::PlanRun,
    plan_status: WorkStatus,
    tasks: Vec<ot_store::domain::Task>,
    opened: Vec<ot_loop::FakePullRequest>,
    asked: usize,
}

impl Shipped {
    /// The run failed on `reason`, and its one pull request is a draft recorded on it, whose body
    /// names the blocked task `title`.
    fn assert_draft(&self, title: &str, reason: &str) -> anyhow::Result<()> {
        let [pr] = self.opened.as_slice() else {
            anyhow::bail!("expected one pull request: {:?}", self.opened);
        };
        assert!(pr.request.draft);
        let body = &pr.request.body;
        assert!(body.contains(title) && body.contains(reason), "{body}");
        let run = &self.run;
        assert_eq!(run.status, RunStatus::Failed, "{run:?}");
        let settled = run.settled_reason.as_deref().unwrap_or_default();
        assert!(settled.contains(reason), "{settled}");
        assert_eq!(run.pr_number, Some(pr.number));
        assert_eq!(run.head_sha.as_deref(), Some(pr.request.head_sha.as_str()));
        assert_eq!(self.plan_status, WorkStatus::Blocked);
        Ok(())
    }

    fn statuses(&self) -> Vec<WorkStatus> {
        self.tasks.iter().map(|task| task.status).collect()
    }
}

impl Fixture {
    /// A plan of `tasks`, in order, with `run_config`.
    async fn plan_of(
        &self,
        tasks: &[&str],
        run_config: Option<serde_json::Value>,
    ) -> anyhow::Result<PlanId> {
        let plan = self.plan("chore", run_config).await?;
        for task in self.store.list_tasks(plan).await? {
            self.store.delete_task(task.id).await?;
        }
        for title in tasks {
            self.store.create_task(NewTask::new(plan, *title)).await?;
        }
        Ok(plan)
    }

    /// Run `plan` on a [`Replier`] of `turns`. `before` runs once the run exists, before its job.
    async fn run_plan_replies(
        &self,
        plan: PlanId,
        turns: &[(&'static str, &'static str)],
        before: impl AsyncFnOnce(&ot_store::domain::PlanRun) -> anyhow::Result<()>,
    ) -> anyhow::Result<Shipped> {
        let driver = Replier::new(turns);
        let forge = Arc::new(FakeForge::new(None));
        let run = PlanRuns::new(self.store.clone(), self.jobs.clone())
            .start(
                plan,
                StartOptions {
                    driver: Some("replier".to_owned()),
                    ..StartOptions::default()
                },
            )
            .await?;
        before(&run).await?;
        let lease = self.jobs.claim("test").await?.context("nothing to claim")?;
        PlanRunner::new(
            self.store.clone(),
            RunnerConfig::new(self.worktrees()),
            Drivers::default().with("replier", driver.clone()),
            Arc::new(ForgeRegistry::fake_with(self.store.clone(), forge.clone())),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )))
        .handle(lease.job, CancellationToken::new())
        .await
        .map_err(|err| anyhow::anyhow!("{err:?}"))?;
        Ok(Shipped {
            run: self.store.get_run(run.id).await?.context("run gone")?,
            plan_status: self.store.get_plan(plan).await?.context("no plan")?.status,
            tasks: self.store.list_tasks(plan).await?,
            opened: forge.opened(),
            asked: driver.asked(),
        })
    }
}

#[tokio::test]
async fn a_reported_block_ships_the_tasks_before_it_as_a_draft() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan_of(&["First", "Measure it", "Third"], None).await?;
    let ended = fx
        .run_plan_replies(
            plan,
            &[
                ("echo one > one.txt", "Did it."),
                ("echo half > half.txt", "BLOCKED: PR 12 is not merged yet"),
            ],
            async |_| Ok(()),
        )
        .await?;

    ended.assert_draft("Measure it", "PR 12 is not merged yet")?;
    assert_eq!(
        ended.statuses(),
        [
            WorkStatus::Completed,
            WorkStatus::Blocked,
            WorkStatus::Pending
        ]
    );
    assert_eq!(ended.asked, 2, "the third task is not worked");
    let branch = ended.run.branch.context("no branch")?;
    let shipped = git_out(
        &fx.root.join("repo"),
        &["diff", "--name-only", "main", &branch],
    )?;
    assert_eq!(shipped, "one.txt");
    Ok(())
}

#[tokio::test]
async fn a_reported_block_with_nothing_committed_opens_no_pull_request() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan_of(&["Only"], None).await?;
    let ended = fx
        .run_plan_replies(plan, &[("", "BLOCKED: no access")], async |_| Ok(()))
        .await?;

    assert!(ended.opened.is_empty(), "{:?}", ended.opened);
    assert_eq!(ended.run.status, RunStatus::Failed, "{:?}", ended.run);
    let reason = ended.run.settled_reason.unwrap_or_default();
    assert!(reason.ends_with("blocked: no access"), "{reason}");
    assert_eq!(ended.run.pr_number, None);
    assert_eq!(ended.plan_status, WorkStatus::Blocked);
    Ok(())
}

#[tokio::test]
async fn a_rerun_that_is_blocked_ships_what_an_earlier_run_left() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let first = run_failing_at_the_squash(&fx, plan, StartOptions::default()).await?;
    fx.store.create_task(NewTask::new(plan, "Do more")).await?;

    let ended = fx
        .run_plan_replies(plan, &[("", "BLOCKED: no access")], async |_| Ok(()))
        .await?;

    ended.assert_draft("Do more", "no access")?;
    assert_eq!(ended.run.branch, first.branch);
    let branch = ended.run.branch.context("no branch")?;
    let shipped = git_out(
        &fx.root.join("repo"),
        &["diff", "--name-only", "main", &branch],
    )?;
    assert_eq!(shipped, "work.txt");
    Ok(())
}

#[tokio::test]
async fn a_reported_block_then_a_red_final_gate_fails_the_run() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let gate = json!({ "run": { "finalValidationCommands": ["echo gate-marker; false"] } });
    let plan = fx.plan_of(&["First", "Second"], Some(gate)).await?;
    let ended = fx
        .run_plan_replies(
            plan,
            &[
                ("echo one > one.txt", "Did it."),
                ("", "BLOCKED: no access"),
                ("", "I could not fix it."),
                ("", "I still could not fix it."),
            ],
            async |_| Ok(()),
        )
        .await?;

    ended.assert_draft("Second", "no access")?;
    assert_eq!(ended.asked, 4, "the gate got its two fix turns");
    let reason = ended.run.settled_reason.unwrap_or_default();
    assert!(reason.contains("final validation failed"), "{reason}");
    Ok(())
}

/// A final list that adds the head it checks to `heads` in the fixture's root, says which run of
/// the gate it is (`gate-run-<n>`) and then runs `check`.
fn head_logging_gate(fx: &Fixture, check: &str) -> serde_json::Value {
    let heads = fx.root.join("heads");
    let heads = heads.display();
    json!({ "run": { "finalValidationCommands": [format!(
        "git rev-parse HEAD >> '{heads}'; echo gate-run-$(grep -c . '{heads}'); {check}"
    )] } })
}

/// The heads [`head_logging_gate`] checked, in order.
fn gate_heads(fx: &Fixture) -> anyhow::Result<Vec<String>> {
    let heads = std::fs::read_to_string(fx.root.join("heads"))?;
    Ok(heads.lines().map(str::to_owned).collect())
}

/// A turn that writes `one.txt` while the base branch gets a commit with `later.txt`.
const BASE_MOVES: &str = "echo one > one.txt; g=\"$(git rev-parse --git-common-dir)/..\"; \
     echo later > \"$g/later.txt\"; git -C \"$g\" add later.txt; \
     git -C \"$g\" -c user.name=t -c user.email=t@t commit -q -m 'chore: later'";

impl Fixture {
    /// Commit a worktree `setup` list of `command` on `main`, and approve it.
    async fn worktree_setup(&self, command: &str) -> anyhow::Result<()> {
        let repo = self.root.join("repo");
        std::fs::create_dir_all(repo.join(".openthrottle"))?;
        std::fs::write(
            repo.join(".openthrottle/worktree.json"),
            json!({ "setup": { "commands": [command] } }).to_string(),
        )?;
        git(&repo, &["add", ".openthrottle/worktree.json"])?;
        git(&repo, &["commit", "-q", "-m", "chore: worktree setup"])?;
        let repository = self.store.list_repositories(false).await?;
        let repository = repository.first().context("no repository")?.id;
        self.store
            .approve_worktree_command(
                repository,
                WorktreeCommandKind::WorktreeSetup,
                &ot_git::loop_config::list_hash(&[command.to_owned()]),
                command,
            )
            .await?;
        Ok(())
    }

    /// A command that adds `line` (expanded by the shell) to `order` in the fixture's root.
    fn log(&self, line: &str) -> String {
        format!("echo \"{line}\" >> '{}'", self.root.join("order").display())
    }

    fn logged(&self) -> anyhow::Result<Vec<String>> {
        let order = std::fs::read_to_string(self.root.join("order"))?;
        Ok(order.lines().map(|line| line.trim().to_owned()).collect())
    }

    /// A plan of `tasks` whose final gate logs `gate <commits on the branch>`.
    async fn plan_logging_gate(&self, tasks: &[&str]) -> anyhow::Result<PlanId> {
        let gate = self.log("gate $(git rev-list --count main..HEAD)");
        self.plan_of(
            tasks,
            Some(json!({ "run": { "finalValidationCommands": [gate] } })),
        )
        .await
    }
}

/// Logs `setup <the base's later file, when the tree has it>`.
const SETUP_LINE: &str = "setup $(ls later.txt work.txt 2>/dev/null | xargs)";

#[tokio::test]
async fn a_finish_rebase_runs_the_worktree_setup_again_before_the_gate() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    // It also leaves a file git does not ignore, which must not reach the pull request.
    fx.worktree_setup(&format!("{}; date > stray.txt", fx.log(SETUP_LINE)))
        .await?;
    let plan = fx.plan_logging_gate(&["Only"]).await?;
    let ended = fx
        .run_plan_replies(plan, &[(BASE_MOVES, "Did it.")], async |_| Ok(()))
        .await?;

    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    assert_eq!(ended.plan_status, WorkStatus::Completed);
    assert_eq!(fx.logged()?, ["setup", "setup later.txt", "gate 1"]);
    let branch = ended.run.branch.context("no branch")?;
    let files = git_out(
        &fx.root.join("repo"),
        &["diff", "--name-only", "main", &branch],
    )?;
    assert_eq!(files, "one.txt");
    let text = fx.output_text(plan).await?;
    assert!(text.contains("worktree setup leftover"), "{text}");
    Ok(())
}

#[tokio::test]
async fn a_resolved_finish_conflict_runs_the_worktree_setup_again_before_the_gate()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.worktree_setup(&fx.log(SETUP_LINE)).await?;
    let plan = fx.plan_logging_gate(&["Only"]).await?;
    let first = conflicting_script("false");
    let ended = fx
        .run_plan_replies(
            plan,
            &[
                (
                    Box::leak(format!("echo work > work.txt; {first}").into_boxed_str()),
                    "Did it.",
                ),
                (
                    "echo both > work.txt; git add work.txt; GIT_EDITOR=true git \
                     -c user.name=t -c user.email=t@t rebase --continue",
                    "Resolved it.",
                ),
            ],
            async |_| Ok(()),
        )
        .await?;

    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    assert_eq!(ended.asked, 2, "one turn resolved the conflict");
    assert_eq!(fx.logged()?, ["setup", "setup work.txt", "gate 1"]);
    Ok(())
}

#[tokio::test]
async fn a_branch_already_on_the_base_does_not_run_the_worktree_setup_again() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    fx.worktree_setup(&fx.log(SETUP_LINE)).await?;
    let plan = fx.plan_logging_gate(&["Only"]).await?;
    let ended = fx
        .run_plan_replies(plan, &[("echo one > one.txt", "Did it.")], async |_| Ok(()))
        .await?;

    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    assert_eq!(fx.logged()?, ["setup", "gate 1"]);
    Ok(())
}

#[tokio::test]
async fn a_worktree_setup_that_fails_after_the_rebase_is_reported_and_the_gate_runs()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    // Passes until the base's later file is there.
    fx.worktree_setup(&format!("{}; test ! -e later.txt", fx.log(SETUP_LINE)))
        .await?;
    let plan = fx.plan_logging_gate(&["Only"]).await?;
    let ended = fx
        .run_plan_replies(plan, &[(BASE_MOVES, "Did it.")], async |_| Ok(()))
        .await?;

    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    assert_eq!(ended.plan_status, WorkStatus::Completed);
    assert_eq!(fx.logged()?, ["setup", "setup later.txt", "gate 1"]);
    let text = fx.output_text(plan).await?;
    let reported = "did not pass after the rebase; going on without it: worktree setup failed: ";
    assert_eq!(text.matches(reported).count(), 1, "{text}");
    Ok(())
}

#[tokio::test]
async fn an_unapproved_worktree_setup_after_the_rebase_is_reported_and_never_run()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.worktree_setup(&fx.log(SETUP_LINE)).await?;
    let plan = fx.plan_logging_gate(&["Only"]).await?;
    // The base's later commit changes the list to one nobody approved.
    let changes = format!(
        "echo one > one.txt; g=\"$(git rev-parse --git-common-dir)/..\"; \
         echo '{}' > \"$g/.openthrottle/worktree.json\"; \
         git -C \"$g\" -c user.name=t -c user.email=t@t commit -q -a -m 'chore: new list'",
        json!({ "setup": { "commands": ["touch unapproved-ran"] } })
    );
    let ended = fx
        .run_plan_replies(
            plan,
            &[(Box::leak(changes.into_boxed_str()), "Did it.")],
            async |_| Ok(()),
        )
        .await?;

    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    assert_eq!(ended.plan_status, WorkStatus::Completed);
    assert_eq!(fx.logged()?, ["setup", "gate 1"]);
    let text = fx.output_text(plan).await?;
    let reported = "going on without it: the setup list in .openthrottle/worktree.json has not \
                    been approved";
    assert_eq!(text.matches(reported).count(), 1, "{text}");
    assert!(!text.contains("unapproved-ran"), "{text}");
    Ok(())
}

#[tokio::test]
async fn a_requested_rebase_runs_the_worktree_setup_again_before_the_task() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    // The setup at the start of the run moves the base on, so the message finds it newer.
    let moves_base = "test -e \"$OT_REPO_PATH/later.txt\" || (cd \"$OT_REPO_PATH\" && \
         echo later > later.txt && git add later.txt && \
         git -c user.name=t -c user.email=t@t commit -q -m 'chore: later')";
    fx.worktree_setup(&format!("{}; {moves_base}", fx.log(SETUP_LINE)))
        .await?;
    let plan = fx.plan_logging_gate(&["Only"]).await?;
    let work: &'static str =
        Box::leak(format!("echo one > one.txt; {}", fx.log("task")).into_boxed_str());
    let ended = fx
        .run_plan_replies(plan, &[(work, "Did it.")], async |_| {
            fx.store
                .post_message(plan, MessageKind::Queue, "/rebase")
                .await?;
            Ok(())
        })
        .await?;

    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    // Already on the base at finish, so not a third time.
    assert_eq!(fx.logged()?, ["setup", "setup later.txt", "task", "gate 1"]);
    Ok(())
}

/// Make git ignore `generated.txt` in the fixture's repository and its worktrees.
fn ignore_generated(fx: &Fixture) -> anyhow::Result<()> {
    let info = fx.root.join("repo/.git/info");
    std::fs::create_dir_all(&info)?;
    std::fs::write(info.join("exclude"), "generated.txt\n")?;
    Ok(())
}

#[tokio::test]
async fn a_final_gate_fixed_only_through_an_ignored_file_completes_on_the_same_head()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    ignore_generated(&fx)?;
    let gate = head_logging_gate(&fx, "test -f generated.txt");
    let plan = fx.plan_of(&["Only"], Some(gate)).await?;
    let ended = fx
        .run_plan_replies(
            plan,
            &[
                ("echo one > one.txt", "Did it."),
                ("echo ok > generated.txt", "Generated it again."),
            ],
            async |_| Ok(()),
        )
        .await?;

    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    assert_eq!(ended.run.settled_reason.as_deref().unwrap_or_default(), "");
    assert_eq!(ended.plan_status, WorkStatus::Completed);
    assert_eq!(ended.statuses(), [WorkStatus::Completed]);
    assert_eq!(ended.asked, 2, "one fix turn");
    let repo = fx.root.join("repo");
    let branch = ended.run.branch.clone().context("no branch")?;
    let head = git_out(&repo, &["rev-parse", &branch])?;
    assert_eq!(gate_heads(&fx)?, [head.clone(), head.clone()]);
    assert_eq!(ended.run.head_sha, Some(head));
    assert_eq!(
        git_out(&repo, &["rev-list", "--count", &format!("main..{branch}")])?,
        "1"
    );
    let turns = fx.store.task_turns_of_run(ended.run.id).await?;
    let fix = turns.last().context("no turn")?;
    assert_eq!(fix.kind, TaskTurnKind::FinalFix);
    assert_eq!(fix.check, Some(TurnCheck::Passed));
    Ok(())
}

#[tokio::test]
async fn an_ignored_fix_keeps_the_head_that_was_already_pushed() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let forge = Arc::new(FakeForge::new(None));
    let (plan, branch, tip) =
        plan_with_pushed_branch(&fx, forge.clone(), PushedHead::Generated).await?;
    ignore_generated(&fx)?;
    fx.store
        .update_plan(
            plan,
            PlanPatch {
                run_config: Patch::Set(head_logging_gate(&fx, "test -f generated.txt")),
                ..PlanPatch::default()
            },
        )
        .await?;
    // The task's own turn (the first) changes nothing; the fix turn writes the ignored file.
    let turns = fx.root.join("turns");
    let during: &'static str = Box::leak(
        format!(
            "if [ -e '{0}' ]; then echo ok > generated.txt; fi; touch '{0}'",
            turns.display()
        )
        .into_boxed_str(),
    );
    let second = run_during(&fx, plan, during, forge).await?;

    assert_eq!(second.status, RunStatus::Completed, "{second:?}");
    assert_eq!(second.settled_reason.as_deref().unwrap_or_default(), "");
    assert_eq!(gate_heads(&fx)?, [tip.clone(), tip.clone()]);
    assert_eq!(
        git_out(&fx.root.join("repo"), &["rev-parse", &branch])?,
        tip
    );
    assert_eq!(second.head_sha, Some(tip));
    Ok(())
}

#[tokio::test]
async fn fix_turns_that_change_nothing_use_up_the_attempts_and_block_the_plan() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let gate = head_logging_gate(&fx, "false");
    let plan = fx.plan_of(&["Only"], Some(gate)).await?;
    let ended = fx
        .run_plan_replies(
            plan,
            &[
                ("echo one > one.txt", "Did it."),
                ("", "Nothing to change."),
                ("", "Still nothing."),
                ("", "One turn too many."),
            ],
            async |_| Ok(()),
        )
        .await?;

    assert_eq!(ended.asked, 3, "exactly two fix turns");
    assert_eq!(gate_heads(&fx)?.len(), 3, "the gate ran after each turn");
    assert_eq!(ended.plan_status, WorkStatus::Blocked);
    assert_eq!(
        ended.statuses(),
        [WorkStatus::Completed, WorkStatus::Blocked]
    );
    let summary = ended.tasks[1].summary.as_deref().unwrap_or_default();
    assert!(
        summary.contains("gate-run-3") && !summary.contains("gate-run-1"),
        "the latest output: {summary}"
    );
    let turns = fx.store.task_turns_of_run(ended.run.id).await?;
    let checks: Vec<_> = turns
        .iter()
        .filter(|t| t.kind == TaskTurnKind::FinalFix)
        .map(|t| t.check)
        .collect();
    assert_eq!(checks, [Some(TurnCheck::Failed); 2]);
    Ok(())
}

/// Each fix would turn the gate green, so a second gate run would show as a completed plan.
#[tokio::test]
async fn a_fix_turn_that_rebased_or_was_refused_blocks_without_another_gate() -> anyhow::Result<()>
{
    use std::os::unix::fs::PermissionsExt;

    for fix in [
        "echo ok > generated.txt; \
         git update-ref refs/heads/main \"$(git commit-tree 'main^{tree}' -p main -m moved)\"; \
         git rebase -q main",
        "echo ok > generated.txt; echo no > refused.txt",
    ] {
        let fx = Fixture::new().await?;
        ignore_generated(&fx)?;
        let hook = fx.root.join("repo/.git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().context("no hooks folder")?)?;
        std::fs::write(&hook, "#!/bin/sh\ntest ! -e refused.txt\n")?;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))?;
        let gate = head_logging_gate(&fx, "test -f generated.txt");
        let plan = fx.plan_of(&["Only"], Some(gate)).await?;
        let ended = fx
            .run_plan_replies(
                plan,
                &[
                    ("echo one > one.txt", "Did it."),
                    (fix, "Fixed it."),
                    ("", "One turn too many."),
                ],
                async |_| Ok(()),
            )
            .await?;

        assert_eq!(ended.asked, 2, "{fix}: one fix turn");
        assert_eq!(gate_heads(&fx)?.len(), 1, "{fix}: no other gate run");
        assert_eq!(ended.plan_status, WorkStatus::Blocked, "{fix}");
    }
    Ok(())
}

impl Shipped {
    /// The run failed over the blocked task with `reason`, shipped nothing and left the plan
    /// `BLOCKED`: neither it nor a chain entry for it reads as done.
    fn assert_blocked_unshipped(&self, reason: &str) {
        let run = &self.run;
        assert_eq!(run.status, RunStatus::Failed, "{run:?}");
        let settled = run.settled_reason.as_deref().unwrap_or_default();
        assert!(
            settled.ends_with(&format!("blocked: {reason}")),
            "{settled}"
        );
        assert_eq!(run.pr_number, None);
        assert!(self.opened.is_empty(), "{:?}", self.opened);
        assert_eq!(self.plan_status, WorkStatus::Blocked);
    }
}

/// `next_task` never offers a `BLOCKED` task, so a plan whose open tasks were all blocked looked
/// done to the runner and settled `COMPLETED` with "no changes to ship". A rerun offers a task the
/// agent blocked again (see below), but not a red final gate's, which stays blocked.
#[tokio::test]
async fn a_plan_whose_only_open_task_is_a_red_final_gate_does_not_complete() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx
        .plan_of(&["Done", "Final validation failed"], None)
        .await?;
    let tasks = fx.store.list_tasks(plan).await?;
    fx.store
        .update_task(tasks[0].id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    let mut patch = TaskPatch::status(WorkStatus::Blocked);
    patch.summary = Patch::Set("the gate is red\n\nFix it.".to_owned());
    fx.store.update_task(tasks[1].id, patch).await?;

    let ended = fx.run_plan_replies(plan, &[], async |_| Ok(())).await?;

    assert_eq!(ended.asked, 0);
    ended.assert_blocked_unshipped("the gate is red");
    assert_eq!(
        ended.statuses(),
        [WorkStatus::Completed, WorkStatus::Blocked]
    );
    Ok(())
}

/// A rerun after a reported block used to skip the blocked task, work the tasks after it and
/// settle `COMPLETED`. Now it offers the blocked task again first (plan 01a26736, `## Decisions`).
#[tokio::test]
async fn a_rerun_after_a_reported_block_offers_the_blocked_task_first() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan_of(&["First", "Second", "Third"], None).await?;
    let blocked = fx
        .run_plan_replies(
            plan,
            &[("", "Did the first."), ("", "BLOCKED: no access")],
            async |_| Ok(()),
        )
        .await?;
    blocked.assert_blocked_unshipped("no access");
    assert_eq!(
        blocked.statuses(),
        [
            WorkStatus::Completed,
            WorkStatus::Blocked,
            WorkStatus::Pending
        ]
    );

    let ended = fx
        .run_plan_replies(
            plan,
            &[
                ("echo second > second.txt", "Did the second."),
                ("", "Did the third."),
            ],
            async |_| Ok(()),
        )
        .await?;

    assert_eq!(ended.asked, 2);
    let summaries: Vec<_> = ended
        .tasks
        .iter()
        .map(|t| t.summary.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(
        summaries,
        ["Did the first.", "Did the second.", "Did the third."],
        "the blocked task got the rerun's first turn"
    );
    assert!(ended.statuses().iter().all(|s| *s == WorkStatus::Completed));
    assert_eq!(ended.run.status, RunStatus::Completed, "{:?}", ended.run);
    assert_eq!(ended.plan_status, WorkStatus::Completed);
    Ok(())
}

/// The task the rerun offers again is blocked again: the run stops there, works no later task and
/// does not settle `COMPLETED`.
#[tokio::test]
async fn a_rerun_whose_blocked_task_blocks_again_does_not_complete() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan_of(&["First", "Second", "Third"], None).await?;
    fx.run_plan_replies(
        plan,
        &[("", "Did the first."), ("", "BLOCKED: no access")],
        async |_| Ok(()),
    )
    .await?;

    let ended = fx
        .run_plan_replies(
            plan,
            &[("", "BLOCKED: still no access"), ("", "Did the third.")],
            async |_| Ok(()),
        )
        .await?;

    assert_eq!(ended.asked, 1, "no task after the block is worked");
    ended.assert_blocked_unshipped("still no access");
    assert_eq!(
        ended.statuses(),
        [
            WorkStatus::Completed,
            WorkStatus::Blocked,
            WorkStatus::Pending
        ]
    );
    Ok(())
}

/// Plan 01a263bd on 2026-12-10: every task's agent reported a block, in a form the runner did not
/// recognise, and the run settled `COMPLETED` with "no changes to ship".
#[tokio::test]
async fn a_run_whose_tasks_report_blocked_does_not_complete() -> anyhow::Result<()> {
    for reply in [
        "`BLOCKED: no access`\n\nAsk for it.",
        "# BLOCKED: no access",
        "- blocked: no access",
    ] {
        let fx = Fixture::new().await?;
        let plan = fx.plan_of(&["First", "Second", "Third"], None).await?;
        let ended = fx
            .run_plan_replies(plan, &[("", reply), ("", reply), ("", reply)], async |_| {
                Ok(())
            })
            .await?;

        assert_eq!(ended.asked, 1, "{reply}: no task after the block is worked");
        ended.assert_blocked_unshipped("no access");
        assert_eq!(
            ended.statuses(),
            [
                WorkStatus::Blocked,
                WorkStatus::Pending,
                WorkStatus::Pending
            ],
            "{reply}"
        );
    }
    Ok(())
}

/// otd restarted while the blocked run was shipping: the next attempt ships it too, rather than
/// going on to the tasks after the block.
#[tokio::test]
async fn an_attempt_resumed_after_a_reported_block_works_no_later_task() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan_of(&["First", "Second"], None).await?;
    let tasks = fx.store.list_tasks(plan).await?;
    let ended = fx
        .run_plan_replies(plan, &[], async |run| {
            fx.store.start_run(run.id).await?;
            let mut patch = TaskPatch::status(WorkStatus::Blocked);
            patch.summary = Patch::Set("BLOCKED: no access\n\nAsk for it.".to_owned());
            fx.store.update_task(tasks[0].id, patch).await?;
            let blocked = PlanPatch {
                status: Some(WorkStatus::Blocked),
                ..PlanPatch::default()
            };
            fx.store.update_plan(plan, blocked).await?;
            Ok(())
        })
        .await?;

    assert_eq!(ended.asked, 0);
    assert_eq!(ended.statuses(), [WorkStatus::Blocked, WorkStatus::Pending]);
    assert_eq!(ended.run.status, RunStatus::Failed, "{:?}", ended.run);
    let reason = ended.run.settled_reason.unwrap_or_default();
    assert!(reason.ends_with("blocked: no access"), "{reason}");
    assert_eq!(ended.plan_status, WorkStatus::Blocked);
    Ok(())
}

/// otd restarted after a task was blocked, before the run settled, with `summary` the task's and
/// a commit from an earlier task on the run's branch: what the next attempt did.
async fn resumed_after_a_block(summary: &'static str) -> anyhow::Result<Shipped> {
    let fx = Fixture::new().await?;
    let plan = fx.plan_of(&["First", "Second", "Third"], None).await?;
    let tasks = fx.store.list_tasks(plan).await?;
    let repo = fx.root.join("repo");
    fx.run_plan_replies(plan, &[], async |run| {
        fx.store.start_run(run.id).await?;
        let branch = "ot/resumed-after-a-block";
        fx.store.set_run_branch(run.id, branch).await?;
        std::fs::write(repo.join("earlier.txt"), "earlier work\n")?;
        git(&repo, &["add", "earlier.txt"])?;
        git(&repo, &["commit", "-m", "earlier work", "--no-verify"])?;
        let earlier = git_out(&repo, &["rev-parse", "HEAD"])?;
        git(&repo, &["reset", "--hard", "HEAD~1"])?;
        git(&repo, &["branch", "-f", branch, earlier.trim()])?;
        fx.store
            .update_task(tasks[0].id, TaskPatch::status(WorkStatus::Completed))
            .await?;
        let mut patch = TaskPatch::status(WorkStatus::Blocked);
        patch.summary = Patch::Set(summary.to_owned());
        fx.store.update_task(tasks[1].id, patch).await?;
        let blocked = PlanPatch {
            status: Some(WorkStatus::Blocked),
            ..PlanPatch::default()
        };
        fx.store.update_plan(plan, blocked).await?;
        Ok(())
    })
    .await
}

/// The agent reported the block: the next attempt ships the earlier work as a draft, as the
/// interrupted one was doing.
#[tokio::test]
async fn an_attempt_resumed_after_a_reported_block_ships_a_draft() -> anyhow::Result<()> {
    let ended = resumed_after_a_block("BLOCKED: no access\n\nAsk for it.").await?;
    assert_eq!(ended.asked, 0);
    ended.assert_draft("Second", "no access")?;
    Ok(())
}

/// The runner (not the agent) blocked the task: the next attempt settles `FAILED` as the
/// interrupted one was about to, and neither ships a draft nor says the agent reported it. It
/// used to read any block from this run as the agent's.
#[tokio::test]
async fn an_attempt_resumed_after_a_runner_decided_block_ships_nothing() -> anyhow::Result<()> {
    let ended = resumed_after_a_block("validation failed\n\nerror[E0308]").await?;
    assert_eq!(ended.asked, 0);
    assert_eq!(
        ended.statuses(),
        [
            WorkStatus::Completed,
            WorkStatus::Blocked,
            WorkStatus::Pending
        ]
    );
    ended.assert_blocked_unshipped("validation failed");
    Ok(())
}

/// Counts its asks; grants or not as built.
#[derive(Debug)]
struct Screen {
    granted: bool,
    asks: Mutex<usize>,
}

impl PermissionCheck for Screen {
    fn screen_recording_granted(&self) -> BoxFuture<'_, bool> {
        *self.asks.lock().expect("asks") += 1;
        let granted = self.granted;
        Box::pin(async move { granted })
    }
}

async fn run_with_permission(
    fx: &Fixture,
    plan: PlanId,
    fake: Arc<Fake>,
    screen: Arc<Screen>,
) -> anyhow::Result<ot_store::domain::PlanRun> {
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
    let _ = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig::new(fx.worktrees()),
        Drivers::default().with("codex", fake),
        Arc::new(ForgeRegistry::fake(fx.store.clone(), None)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )))
    .with_driver_check(Arc::new(Fixed(Ok(()))))
    .with_permission_check(screen)
    .handle(lease.job, CancellationToken::new())
    .await;
    fx.store.get_run(run.id).await?.context("run gone")
}

#[tokio::test]
async fn a_screenshot_task_without_screen_recording_fails_before_a_worktree() -> anyhow::Result<()>
{
    let fx = Fixture::new().await?;
    let plan = fx.plan("implementation", None).await?;
    let task = fx.store.list_tasks(plan).await?.pop().context("no task")?;
    let patch = TaskPatch {
        requirements: Some(vec![json!("screenshot")]),
        ..TaskPatch::default()
    };
    fx.store.update_task(task.id, patch).await?;
    let fake = Fake::new("codex", None);
    let screen = Arc::new(Screen {
        granted: false,
        asks: Mutex::new(0),
    });
    let run = run_with_permission(&fx, plan, fake.clone(), screen.clone()).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.as_deref().unwrap_or_default();
    assert!(
        reason.contains("Screen & System Audio Recording")
            && reason.contains("earlier signing certificate")
            && reason.contains("tccutil reset ScreenCapture ai.openthrottle.apex.dioxus")
            && reason.contains("launchctl kickstart -k gui/$(id -u)/ai.openthrottle.otd")
            && reason.contains("interrupts running loops and chats")
            && reason.contains("Then run the plan again."),
        "{reason}"
    );
    assert!(fake.requests().is_empty(), "no agent turn");
    assert!(!fx.worktrees().exists(), "no worktree folder was made");
    let plan = fx.store.get_plan(plan).await?.context("plan gone")?;
    assert_ne!(plan.status, ot_store::domain::WorkStatus::Blocked);
    Ok(())
}

#[tokio::test]
async fn a_plan_without_a_screenshot_task_never_asks_for_screen_recording() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("implementation", None).await?;
    let screen = Arc::new(Screen {
        granted: false,
        asks: Mutex::new(0),
    });
    let run = run_with_permission(&fx, plan, Fake::new("codex", None), screen.clone()).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(*screen.asks.lock().expect("asks"), 0);
    Ok(())
}

// ---- Verify commands and the task's screenshot folder (plan 01a26879) ----

/// The first turn writes an image, a text file and an oversize image; the fix turn (once the
/// validation below has failed once) writes the image again with other bytes.
const SHOOTS: &str = r#"if [ -f .validated ]; then
  { printf '\211PNG\r\n\032\n'; printf second; } > "$OT_SCREENSHOT_DIR/shot.png"
else
  { printf '\211PNG\r\n\032\n'; printf first; } > "$OT_SCREENSHOT_DIR/shot.png"
  echo notes > "$OT_SCREENSHOT_DIR/notes.txt"
  { printf '\211PNG\r\n\032\n'; head -c 10485761 /dev/zero; } > "$OT_SCREENSHOT_DIR/big.png"
fi"#;

/// Red once, so the task gets a fix turn.
const RED_ONCE: &str = "test -f .validated || { touch .validated; false; }";

impl Fixture {
    /// Commit a `verify` block in the primary checkout's `ot-loop.json` and, with `approve`,
    /// approve it.
    async fn verify_file(&self, approve: bool) -> anyhow::Result<()> {
        let repo = self.root.join("repo");
        std::fs::create_dir_all(repo.join(".openthrottle"))?;
        std::fs::write(
            repo.join(ot_git::loop_config::CONFIG_PATH),
            json!({ "verify": { "commands": ["make shots"], "about": "See make shots list." } })
                .to_string(),
        )?;
        git(&repo, &["add", "-A"])?;
        git(&repo, &["commit", "-q", "-m", "chore: verify"])?;
        if approve {
            let repository = self.store.list_repositories(false).await?;
            let repository = repository.first().context("no repository")?.id;
            let commands = vec!["make shots".to_owned()];
            self.store
                .approve_loop_verify(
                    repository,
                    &ot_git::loop_config::verify_hash(&commands, "See make shots list."),
                    "make shots",
                )
                .await?;
        }
        Ok(())
    }

    /// Run the plan on `driver` as `claude`, with Screen Recording `granted` or not.
    async fn run_verify(
        &self,
        plan: PlanId,
        driver: Arc<Fake>,
        granted: bool,
    ) -> anyhow::Result<ot_store::domain::PlanRun> {
        let run = PlanRuns::new(self.store.clone(), self.jobs.clone())
            .start(
                plan,
                StartOptions {
                    driver: Some("claude".to_owned()),
                    ..StartOptions::default()
                },
            )
            .await?;
        let lease = self.jobs.claim("test").await?.context("nothing to claim")?;
        let _ = PlanRunner::new(
            self.store.clone(),
            RunnerConfig::new(self.worktrees()),
            Drivers::default().with("claude", driver),
            Arc::new(ForgeRegistry::fake(self.store.clone(), None)),
        )
        .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
            UnattributedReason::Unsupported,
        )))
        .with_driver_check(Arc::new(Fixed(Ok(()))))
        .with_permission_check(Arc::new(Screen {
            granted,
            asks: Mutex::new(0),
        }))
        .handle(lease.job, CancellationToken::new())
        .await;
        self.store.get_run(run.id).await?.context("run gone")
    }

    /// Every path any commit in the repository touches.
    fn committed_paths(&self) -> anyhow::Result<String> {
        git_out(
            &self.root.join("repo"),
            &["log", "--all", "--name-only", "--format="],
        )
    }
}

#[tokio::test]
async fn images_a_task_leaves_in_its_folder_are_recorded_and_a_fix_turn_replaces_one()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.verify_file(true).await?;
    let plan = fx
        .plan(
            "implementation",
            Some(json!({ "run": { "validationCommands": [RED_ONCE] } })),
        )
        .await?;
    let driver = Fake::with_rules(SHOOTS);
    let run = fx.run_verify(plan, Arc::clone(&driver), true).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let task = fx.store.list_tasks(plan).await?.pop().context("no task")?;

    // Recorded by the runner: the fake never calls `record_artifact`.
    let shots = fx.store.list_task_artifacts(task.id).await?;
    assert_eq!(shots.len(), 1, "{shots:?}");
    let shot = shots.first().context("no screenshot")?;
    assert_eq!(shot.kind, ot_store::domain::ArtifactKind::Screenshot);
    assert_eq!(shot.run_id, Some(run.id));
    let path = PathBuf::from(shot.path.clone().unwrap_or_default());
    assert_eq!(
        path,
        fx.root
            .join("runs")
            .join(run.id.to_string())
            .join(format!("{}-shot.png", task.id))
    );
    let bytes = std::fs::read(&path)?;
    assert!(
        bytes.ends_with(b"second"),
        "the fix turn's image replaced the first"
    );

    let output = fx.output_text(plan).await?;
    assert!(
        output.contains(
            "[loop] screenshot folder: skipped notes.txt: is not a PNG, JPEG, GIF or WebP image"
        ),
        "{output}"
    );
    assert!(
        output.contains("[loop] screenshot folder: skipped big.png: is larger than 10 MiB"),
        "{output}"
    );
    assert_eq!(
        output.matches("skipped notes.txt").count(),
        1,
        "a skipped file is reported once"
    );
    assert!(
        output.contains("[loop] screenshots: 1 recorded (shot.png)"),
        "{output}"
    );

    // Both turns were allowed the verify commands.
    let requests = driver.requests();
    assert_eq!(requests.len(), 2, "the task's turn and its fix turn");
    for request in &requests {
        assert_eq!(request.allowed_commands, ["make shots *"]);
    }

    // The folder never reached a commit, and the exclude line is the repository's.
    let committed = fx.committed_paths()?;
    assert!(committed.contains("work.txt"), "{committed}");
    assert!(!committed.contains("screenshots"), "{committed}");
    let exclude = std::fs::read_to_string(fx.root.join("repo/.git/info/exclude"))?;
    assert_eq!(
        exclude.matches(ot_loop::screenshots::EXCLUDE_LINE).count(),
        1,
        "{exclude}"
    );
    Ok(())
}

#[tokio::test]
async fn without_a_verify_block_a_turn_has_no_rules_and_no_folder() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("implementation", None).await?;
    let driver = Fake::with_rules(r#"test -z "$OT_SCREENSHOT_DIR" || touch has-folder"#);
    let run = fx.run_verify(plan, Arc::clone(&driver), true).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    let requests = driver.requests();
    assert!(!requests.is_empty());
    assert!(requests.iter().all(|r| r.allowed_commands.is_empty()));
    let committed = fx.committed_paths()?;
    assert!(!committed.contains("has-folder"), "{committed}");
    assert!(!fx.output_text(plan).await?.contains("screenshots:"));
    Ok(())
}

#[tokio::test]
async fn an_unapproved_verify_block_refuses_the_run() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.verify_file(false).await?;
    let plan = fx.plan("implementation", None).await?;
    let driver = Fake::with_rules("");
    let run = fx.run_verify(plan, Arc::clone(&driver), true).await?;
    assert_eq!(run.status, RunStatus::Failed, "{run:?}");
    let reason = run.settled_reason.as_deref().unwrap_or_default();
    assert!(
        reason.contains("the verify commands in .openthrottle/ot-loop.json have not been approved")
            && reason.contains("Loop validation"),
        "{reason}"
    );
    assert!(driver.requests().is_empty(), "no agent turn");
    Ok(())
}

#[tokio::test]
async fn without_screen_recording_the_commands_are_not_allowed_but_images_are_recorded()
-> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    fx.verify_file(true).await?;
    let plan = fx.plan("implementation", None).await?;
    let driver = Fake::with_rules(SHOOTS);
    let run = fx.run_verify(plan, Arc::clone(&driver), false).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    assert!(
        driver
            .requests()
            .iter()
            .all(|r| r.allowed_commands.is_empty())
    );
    let task = fx.store.list_tasks(plan).await?.pop().context("no task")?;
    assert_eq!(fx.store.list_task_artifacts(task.id).await?.len(), 1);
    let output = fx.output_text(plan).await?;
    assert!(
        output.contains("Screen Recording is not granted to otd"),
        "{output}"
    );
    Ok(())
}

/// Two plans run one after the other in a fresh fixture (see [`take_over_after`]).
struct TakeOver {
    fx: Fixture,
    /// The first plan's id, first eight characters.
    first: String,
    done: ot_store::domain::PlanRun,
    next: ot_store::domain::PlanRun,
    /// The second plan's output.
    output: String,
}

impl TakeOver {
    /// The second run works in the first run's worktree: the same checkout row.
    fn taken(&self) -> bool {
        self.next.checkout_id.is_some() && self.next.checkout_id == self.done.checkout_id
    }
}

/// Run one plan to completion, set its status to `status`, then run a second plan. With `lock`,
/// the first run's worktree is locked before the second run, so `git worktree move` refuses it.
async fn take_over_after(status: WorkStatus, lock: bool) -> anyhow::Result<TakeOver> {
    let fx = Fixture::new().await?;
    let first = fx.plan("chore", None).await?;
    let (done, result) = fx
        .run(first, "codex", Fake::new("codex", None), None)
        .await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    ensure!(done.status == RunStatus::Completed, "{done:?}");
    ensure!(
        done.pr_number.is_some(),
        "the first run opened no PR: {done:?}"
    );
    fx.store
        .update_plan(
            first,
            PlanPatch {
                status: Some(status),
                ..PlanPatch::default()
            },
        )
        .await?;
    if lock {
        let path = done
            .checkout
            .as_deref()
            .context("the first run has no checkout")?;
        let out = Command::new("git")
            .args(["worktree", "lock", "--reason", "test", path])
            .current_dir(path)
            .output()?;
        ensure!(out.status.success(), "{out:?}");
    }
    // Another title, so another branch: both ids start with the same eight characters.
    let second = fx.plan("chore", None).await?;
    fx.store
        .update_plan(
            second,
            PlanPatch {
                title: Some("Next".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let (next, result) = fx
        .run(second, "codex", Fake::new("codex", None), None)
        .await?;
    result.map_err(|err| anyhow::anyhow!("{err:?}"))?;
    let output = fx.output_text(second).await?;
    Ok(TakeOver {
        fx,
        first: first.to_string()[..8].to_owned(),
        done,
        next,
        output,
    })
}

/// The branch checked out in `path`.
fn branch_in(path: &str) -> anyhow::Result<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(path)
        .output()?;
    ensure!(out.status.success(), "{out:?}");
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

#[tokio::test]
async fn a_blocked_plans_worktree_is_not_taken_over_and_the_output_says_why() -> anyhow::Result<()>
{
    let t = take_over_after(WorkStatus::Blocked, false).await?;
    let output = &t.output;
    assert!(!t.taken(), "{output}");
    assert!(
        output.contains(&format!("plan {} is BLOCKED, not settled", t.first)),
        "{output}"
    );
    assert!(!output.contains("reusing worktree"), "{output}");
    Ok(())
}

#[tokio::test]
async fn a_completed_plans_worktree_is_taken_over_and_moved_to_the_runs_folder_name()
-> anyhow::Result<()> {
    let t = take_over_after(WorkStatus::Completed, false).await?;
    let output = &t.output;
    assert!(t.taken(), "{output}");
    let old = t.done.checkout.as_deref().context("no first checkout")?;
    let new = t.next.checkout.as_deref().context("no second checkout")?;
    assert_ne!(old, new, "{output}");
    assert!(!Path::new(old).exists(), "the old folder is gone: {old}");
    let (old_path, new_path) = (Path::new(old), Path::new(new));
    assert_eq!(old_path.parent(), new_path.parent());
    let leaf = new_path
        .file_name()
        .context("no folder name")?
        .to_string_lossy();
    assert!(
        leaf.contains("next"),
        "named for the new run's branch: {leaf}"
    );
    let branch = t.next.branch.as_deref().context("no branch")?;
    assert_eq!(branch_in(new)?, branch);
    // The checkout row moved with it, keeping its id.
    let id = t.next.checkout_id.context("no checkout id")?;
    let row =
        t.fx.store
            .get_checkout(id)
            .await?
            .context("the checkout row is gone")?;
    assert_eq!(row.path, new);
    assert_eq!(row.branch.as_deref(), Some(branch));
    assert!(
        output.contains(&format!("reusing worktree {new} (was "))
            && output.contains(&format!(" at {old}, ")),
        "{output}"
    );
    Ok(())
}

#[tokio::test]
async fn a_taken_over_worktree_that_cannot_move_keeps_its_folder() -> anyhow::Result<()> {
    let t = take_over_after(WorkStatus::Completed, true).await?;
    let output = &t.output;
    assert!(t.taken(), "{output}");
    assert_eq!(t.next.status, RunStatus::Completed, "{:?}", t.next);
    let old = t.done.checkout.as_deref().context("no first checkout")?;
    assert_eq!(t.next.checkout.as_deref(), Some(old), "{output}");
    assert_eq!(
        branch_in(old)?,
        t.next.branch.as_deref().context("no branch")?
    );
    assert!(
        output.contains(&format!("reusing worktree {old} (was "))
            && output.contains("it keeps its folder name: could not move it to "),
        "{output}"
    );
    Ok(())
}

/// Answers every commit message with a scoped header, as a generator told a hook wants a scope.
#[derive(Debug)]
struct Scoper;

impl Generator for Scoper {
    fn label(&self) -> String {
        "scoper".to_owned()
    }

    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a> {
        let answer = match prompt.kind {
            TextKind::CommitMessage => Ok("chore(app): scoped subject".to_owned()),
            _ => Err(GenError::Unavailable("not scripted".to_owned())),
        };
        Box::pin(async move { answer })
    }
}

/// Run `plan` with `script` as the repository's `hook` (`commit-msg` or `pre-commit`), a generator
/// when `generator` is set, and the agent it ran with.
async fn run_with_hook(
    fx: &Fixture,
    plan: PlanId,
    hook: &str,
    script: &str,
    generator: Option<Arc<dyn Generator>>,
) -> anyhow::Result<(ot_store::domain::PlanRun, Arc<Fake>)> {
    use std::os::unix::fs::PermissionsExt;

    let hooks = fx.root.join("repo/.git/hooks");
    std::fs::create_dir_all(&hooks)?;
    let file = hooks.join(hook);
    std::fs::write(&file, script)?;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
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
    let agent = Fake::new("codex", None);
    let textgen = generator.map_or_else(TextGen::default, TextGen::new);
    let runner = PlanRunner::new(
        fx.store.clone(),
        RunnerConfig {
            textgen,
            ..RunnerConfig::new(fx.worktrees())
        },
        Drivers::default().with("codex", agent.clone()),
        Arc::new(ForgeRegistry::fake_with(
            fx.store.clone(),
            Arc::new(FakeForge::new(None)),
        )),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )));
    let _ = runner.handle(lease.job, CancellationToken::new()).await;
    Ok((fx.store.get_run(run.id).await?.context("run gone")?, agent))
}

const NEEDS_SCOPE: &str = "#!/bin/sh\nhead -n1 \"$1\" | grep -q '^[a-z]*(' || { echo 'scope may not be empty' >&2; exit 1; }\n";

#[tokio::test]
async fn a_refused_message_is_rewritten_without_the_agents_fix_turn() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let (run, agent) =
        run_with_hook(&fx, plan, "commit-msg", NEEDS_SCOPE, Some(Arc::new(Scoper))).await?;
    assert_eq!(run.status, RunStatus::Completed, "{run:?}");
    // One turn per task: the refusal never reached the agent.
    assert_eq!(agent.requests().len(), 1, "{:?}", agent.requests().len());
    Ok(())
}

#[tokio::test]
async fn an_unsatisfiable_hook_blocks_the_task_naming_the_hook() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let (run, agent) = run_with_hook(
        &fx,
        plan,
        "commit-msg",
        "#!/bin/sh\necho 'a ticket key is required' >&2\nexit 1\n",
        None,
    )
    .await?;
    assert_ne!(run.status, RunStatus::Completed, "{run:?}");
    assert_eq!(agent.requests().len(), 1);
    let tasks = fx.store.list_tasks(plan).await?;
    let blocked = tasks
        .iter()
        .find(|t| t.status == WorkStatus::Blocked)
        .context("no blocked task")?;
    let summary = blocked.summary.as_deref().unwrap_or_default();
    assert!(summary.contains("commit-msg hook"), "{summary}");
    assert!(summary.contains("a ticket key is required"), "{summary}");
    Ok(())
}

#[tokio::test]
async fn a_pre_commit_refusal_still_gets_one_agent_fix_turn() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let (run, agent) = run_with_hook(
        &fx,
        plan,
        "pre-commit",
        "#!/bin/sh\necho 'lint failed' >&2\nexit 1\n",
        None,
    )
    .await?;
    assert_ne!(run.status, RunStatus::Completed, "{run:?}");
    // The task's turn and its one fix turn.
    assert_eq!(agent.requests().len(), 2);
    let tasks = fx.store.list_tasks(plan).await?;
    let summary = tasks
        .iter()
        .find_map(|t| t.summary.clone())
        .unwrap_or_default();
    assert!(summary.contains("refused twice"), "{summary}");
    Ok(())
}
