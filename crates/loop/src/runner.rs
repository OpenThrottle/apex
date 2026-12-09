//! The headless plan run: the `plan_run` job's handler.
//!
//! ```text
//! start ── worktree (create or reuse) ── hooks ──┐
//!                                                 ▼
//!   ┌──────────────────────── boundary: lease? cancel requested? ── yes ──▶ settle CANCELLED
//!   │                                 │ no
//!   │                     next task (IN_PROGRESS first, then PENDING/QUEUED, by sort order)
//!   │                                 │ none left ──▶ squash ── final gate (validation on the
//!   │                                 │      squashed head; red ──▶ unsquash, settle FAILED, no PR)
//!   │                                 │      ── forge PR ──▶ settle COMPLETED
//!   │                                 ▼
//!   │   resumed? already committed ──▶ COMPLETED │ else stash the interrupted attempt
//!   │   IN_PROGRESS ── session ── claim messages ── agent turn ── validate ── commit
//!   │        │ a `/rebase` message ──▶ fetch, rebase onto the base branch's tip, new run base
//!   │        │                         (a conflict aborts it; the task goes on from the old base)
//!   │        │ validation red ──▶ one fix turn (same agent session) ──▶ re-validate
//!   │        │ agent error / validation red twice / commit refused twice ──▶ stash, BLOCKED,
//!   │        │                                                         settle FAILED
//!   │        │ usage limit ──▶ stash, back to PENDING, settle FAILED
//!   │        │ cancel requested mid-turn ──▶ agent killed, stash, back to PENDING, settle CANCELLED
//!   └──── COMPLETED (summary = the agent's final answer)
//! ```
//!
//! Safe to re-run after a crash or a lost lease: completed tasks are skipped, a task whose commit
//! landed is completed without redoing it, and an interrupted task restarts from a clean tree.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use ot_agents::mcp::{McpContext, PreparedMcp};
use ot_agents::{
    AccountResolver, AgentDriver, AgentEvent, Drivers, HostEnv, Outcome, RunRequest, Session,
    child_env,
};
use ot_jobs::{Handler, HandlerError, Job};
use ot_store::domain::{
    BranchNaming, CheckoutKind, DriverCapabilities, NewCheckout, Patch, Plan, PlanPatch, PlanRun,
    Repository, RepositoryId, RunId, RunStatus, SessionId, Task, TaskId, TaskPatch, WorkStatus,
    WorktreeSettings, parse_commit_footers, unhideable_skills_warning,
};
use ot_store::{Refusal, Store, StoreError};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::availability::{DriverCheck, RegistryCheck};
use crate::config::RunConfig;
use crate::forge::{ForgeError, ForgeRegistry, PullRequestRequest, PullRequestState};
use crate::hooks::{self, HookConfig, LOOP_ID_ENV, RUN_ID_ENV, SOCKET_ENV};
use crate::output::{Lines, PlanOutput};
use crate::prompt::{PromptInput, build_prompt, commit_fix_prompt, tail, validation_fix_prompt};
use crate::routing;
use crate::summary;
use crate::worktree::{self, Committed, Workspace};
use crate::{PLAN_RUN, PlanRunPayload, RunOverrides, STUB_DRIVER, StubPlanRunner};
use ot_git::{Git, GitError, resolves, slug};
use ot_textgen::{PullRequestText, TextContext, TextGen, TextKind};

/// The longest task summary kept.
const MAX_SUMMARY: usize = 4000;
/// The longest commit header.
const MAX_HEADER: usize = 100;
/// How much of a failed validation's output goes to the plan output.
const VALIDATION_TAIL: usize = 40;

/// How the runner is set up. The daemon fills it from its flags; tests point it at temp folders.
#[derive(Clone, Debug)]
pub struct RunnerConfig {
    /// The fallback root for run worktrees, used when the effective settings name no location.
    pub worktrees_root: PathBuf,
    /// The built-in defaults the stored worktree settings are resolved over (OT plan 4ae66d2c). Its
    /// location is the root a repository with no stored setting gets.
    pub worktree_defaults: WorktreeSettings,
    /// The git program.
    pub git: OsString,
    /// Register `ot hook` in each run's worktree; `None` registers nothing.
    pub hooks: Option<HookConfig>,
    /// The stub runner's pause per task.
    pub stub_step: Duration,
    /// How long one validation command may run.
    pub validation_timeout: Duration,
    /// How often a running agent turn checks whether a cancel was requested (and beats the
    /// run's heartbeat).
    pub cancel_poll: Duration,
    /// Where the MCP servers' secrets come from (OT plan c95247a4).
    pub mcp: McpContext,
    /// Writes the branch name, the squash commit's message and the pull request (plan 01a23a7f);
    /// disabled, or failing, keeps the text derived from the plan.
    pub textgen: TextGen,
}

impl RunnerConfig {
    /// Defaults for everything but where worktrees go.
    #[must_use]
    pub fn new(worktrees_root: PathBuf) -> Self {
        Self {
            worktree_defaults: WorktreeSettings::built_in(worktrees_root.to_string_lossy()),
            worktrees_root,
            git: "git".into(),
            hooks: None,
            stub_step: Duration::from_secs(1),
            validation_timeout: Duration::from_secs(30 * 60),
            cancel_poll: Duration::from_secs(1),
            mcp: McpContext::default(),
            textgen: TextGen::disabled(),
        }
    }
}

/// Executes `plan_run` jobs.
#[derive(Clone, Debug)]
pub struct PlanRunner {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    store: Store,
    config: RunnerConfig,
    drivers: Drivers,
    /// Whether a run's driver can run, asked before the run gets a worktree.
    availability: Arc<dyn DriverCheck>,
    /// Which account a task session bills, resolved in the background as it begins.
    accounts: AccountResolver,
    forges: Arc<ForgeRegistry>,
    stub: StubPlanRunner,
    git: Git,
}

/// Why a run stopped before settling itself.
enum Stop {
    /// The job's lease was lost; the agent was killed and the new owner resumes the run.
    LeaseLost,
    Store(StoreError),
    /// The run cannot go on; it is settled `FAILED` with this reason.
    Fail(String),
}

impl From<StoreError> for Stop {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl From<GitError> for Stop {
    fn from(err: GitError) -> Self {
        match err {
            GitError::Cancelled => Self::LeaseLost,
            other => Self::Fail(format!("git: {other}")),
        }
    }
}

/// How a task ended.
enum TaskEnd {
    Completed,
    /// `BLOCKED`: the run stops and settles `FAILED` with this reason.
    Blocked(String),
    /// Put back to `PENDING` (a usage limit): the run stops and settles `FAILED`.
    Paused(String),
    /// A cancel was requested mid-turn: the task is back to `PENDING` and the run settles
    /// `CANCELLED`.
    Cancelled,
}

/// What one turn asks of the driver.
#[derive(Clone, Copy, Debug)]
struct Ask<'a> {
    model: Option<&'a str>,
    effort: Option<&'a str>,
}

/// The model choice for a task.
#[derive(Debug, Default)]
struct Choice {
    /// What the driver is asked to run; `None` leaves it to the CLI.
    model: Option<String>,
    /// What the session records; `None` waits for the model the CLI reports.
    recorded: Option<String>,
    /// The routed effort, used only when the plan pins none.
    effort: Option<String>,
}

/// One agent turn's result.
struct Turn {
    outcome: Outcome,
    result: Option<String>,
    session_id: Option<String>,
    /// The model the CLI reported when the session started, if it said.
    model: Option<String>,
    /// The run was asked to cancel while the agent worked; the agent was killed.
    cancelled: bool,
}

/// Everything one run's steps share.
struct Ctx<'a> {
    run: PlanRun,
    plan: Plan,
    config: RunConfig,
    driver: Arc<dyn AgentDriver>,
    ws: Workspace,
    out: PlanOutput,
    cancel: &'a CancellationToken,
    /// The run's MCP servers and the env vars their secrets travel in, resolved once per run.
    mcp: PreparedMcp,
    /// The skills the run's driver hides, by name (OT plan 01a23a7f); empty for a driver that
    /// cannot hide them.
    hidden_skills: Vec<String>,
    /// What the start asked beyond the run's row (the loop queue's effort, base and draft).
    overrides: RunOverrides,
}

fn plan_status(status: WorkStatus) -> PlanPatch {
    PlanPatch {
        status: Some(status),
        ..PlanPatch::default()
    }
}

fn summary_patch(status: WorkStatus, summary: &str) -> TaskPatch {
    let mut patch = TaskPatch::status(status);
    patch.summary = Patch::Set(cut(summary.trim(), MAX_SUMMARY));
    patch
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The conventional-commit type for a task category.
fn commit_type(category: Option<&str>) -> &'static str {
    match category.map(str::to_ascii_lowercase).as_deref() {
        Some("implementation" | "feature" | "feat") => "feat",
        Some("fix" | "bug" | "bugfix") => "fix",
        Some("documentation" | "docs") => "docs",
        Some("test" | "testing" | "tests") => "test",
        Some("refactor" | "refactoring") => "refactor",
        _ => "chore",
    }
}

/// `<kind>: <subject>`: the subject's first line, first letter lower-cased, no trailing period,
/// the whole header at most [`MAX_HEADER`] characters.
fn header(kind: &str, subject: &str) -> String {
    let line = subject
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('.');
    let mut chars = line.chars();
    let subject: String = chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_else(|| "update".to_owned());
    cut(&format!("{kind}: {subject}"), MAX_HEADER)
}

/// A task's commit message: header plus the `Plan-Id:` / `Task-Id:` footers.
fn task_message(plan: &Plan, task: &Task) -> String {
    format!(
        "{}\n\nPlan-Id: {}\nTask-Id: {}\n",
        header(commit_type(task.category.as_deref()), &task.title),
        plan.id,
        task.id
    )
}

/// The squash commit's message: a header for the plan, the task commits' subjects, and every
/// footer they carried.
fn squash_message(plan: &Plan, commits: &[worktree::Commit]) -> String {
    let kinds: Vec<&str> = commits
        .iter()
        .filter_map(|c| c.subject.split_once(':').map(|(kind, _)| kind.trim()))
        .map(|kind| kind.split('(').next().unwrap_or(kind).trim_end_matches('!'))
        .collect();
    let kind = ["feat", "fix"]
        .into_iter()
        .find(|k| kinds.contains(k))
        .or_else(|| kinds.first().copied())
        .unwrap_or("chore");
    let mut message = header(kind, &plan.title);
    message.push_str("\n\n");
    for commit in commits {
        message.push_str(&format!("- {}\n", commit.subject));
    }
    message.push_str(&squash_footers(plan, commits));
    message
}

/// The squash commit's footers: every `Plan-Id:` and `Task-Id:` the task commits carried, after
/// a blank line.
fn squash_footers(plan: &Plan, commits: &[worktree::Commit]) -> String {
    let mut message = String::new();
    let mut plan_ids = vec![plan.id];
    let mut task_ids = Vec::new();
    for commit in commits {
        let footers = parse_commit_footers(&commit.message);
        for id in footers.plan_ids {
            if !plan_ids.contains(&id) {
                plan_ids.push(id);
            }
        }
        for id in footers.task_ids {
            if !task_ids.contains(&id) {
                task_ids.push(id);
            }
        }
    }
    message.push('\n');
    for id in plan_ids {
        message.push_str(&format!("Plan-Id: {id}\n"));
    }
    for id in task_ids {
        message.push_str(&format!("Task-Id: {id}\n"));
    }
    message
}

/// Whether `header` reads as a conventional commit header: `type(scope)!: subject`, with a
/// lower-case ASCII type and a subject.
fn conventional(header: &str) -> bool {
    let Some((kind, subject)) = header.split_once(": ") else {
        return false;
    };
    let kind = kind.strip_suffix('!').unwrap_or(kind);
    let (kind, scope_ok) = match kind.split_once('(') {
        Some((kind, scope)) => (
            kind,
            scope
                .strip_suffix(')')
                .is_some_and(|s| !s.is_empty() && !s.contains(['(', ')', ' '])),
        ),
        None => (kind, true),
    };
    !kind.is_empty()
        && kind.chars().all(|c| c.is_ascii_lowercase())
        && scope_ok
        && !subject.trim().is_empty()
}

/// What the plan is about, for a generator: its title, and its description cut to size.
fn plan_context(plan: &Plan) -> TextContext {
    TextContext::new(plan.title.clone()).with_details(plan.description.clone().unwrap_or_default())
}

/// Why a run cannot start, in words the run's output and settled reason show the user. The
/// ambiguous case names every candidate so the user knows what to pick on the plan.
fn run_target_reason(refusal: &Refusal) -> String {
    match refusal {
        Refusal::RunTargetAmbiguous { candidates, .. } => {
            let names: Vec<&str> = candidates.iter().map(|r| r.name.as_str()).collect();
            format!(
                "the plan's project has {} repositories ({}): pick one on the plan",
                names.len(),
                names.join(", ")
            )
        }
        Refusal::RunTargetNone {
            project_id: Some(_),
            ..
        } => "the plan names no repository and its project has none: link one to the project or \
             pick one on the plan"
            .to_owned(),
        Refusal::RunTargetNone {
            project_id: None, ..
        } => "the plan names no repository and has no project".to_owned(),
        other => other.to_string(),
    }
}

/// The run's branch: the one it was started with, or `<prefix><plan slug>-<plan id prefix>`.
fn branch_name(run: &PlanRun, plan: &Plan, prefix: &str) -> String {
    branch_for(
        run.branch.as_deref(),
        &plan.title,
        &plan.id.to_string(),
        prefix,
    )
}

/// The base a run recorded when its worktree was first prepared, if it did: a resumed attempt
/// reuses it rather than resolve the base branch again.
fn recorded_base(run: &PlanRun) -> Option<(String, String)> {
    let branch = run
        .base_branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())?;
    let sha = run
        .base_sha
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some((branch.to_owned(), sha.to_owned()))
}

/// The commit `rev` names in `dir`.
async fn commit_of(
    git: &Git,
    dir: &Path,
    rev: &str,
    cancel: &CancellationToken,
) -> Result<String, GitError> {
    let object = format!("{rev}^{{commit}}");
    Ok(git
        .run(
            dir,
            &["rev-parse", "--verify", "--end-of-options", &object],
            cancel,
        )
        .await?
        .trim()
        .to_owned())
}

/// A plan message whose whole body is this (any case, either kind) asks the runner to rebase the
/// branch onto its base branch at the next task boundary ([`Inner::rebase_onto_base`]), rather
/// than leave the agent to do it with raw git. It is a request to the runner, not text for the
/// agent, so it is left out of the prompt.
pub(crate) const REBASE_REQUEST: &str = "/rebase";

fn is_rebase_request(body: &str) -> bool {
    body.trim().eq_ignore_ascii_case(REBASE_REQUEST)
}

/// `base` without its `<remote>/` prefix: the branch name a pull request targets.
fn branch_name_of<'a>(base: &'a str, remote: &str) -> &'a str {
    base.strip_prefix(remote)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(base)
}

/// What [`Inner::retarget`] decided before the pull request opens.
enum Retarget {
    /// The base stands (or the run never stacked).
    Kept,
    /// Rebased onto the default branch: the workspace that targets it.
    Moved(Box<Workspace>),
    /// The retarget could not be made; the run fails with this reason.
    Refused(String),
}

fn branch_for(explicit: Option<&str>, title: &str, plan_id: &str, prefix: &str) -> String {
    if let Some(branch) = explicit.map(str::trim).filter(|b| !b.is_empty()) {
        return branch.to_owned();
    }
    let id8 = plan_id.get(..8).unwrap_or(plan_id);
    match slug(title, 40) {
        s if s.is_empty() => format!("{prefix}plan-{id8}"),
        s => format!("{prefix}{s}-{id8}"),
    }
}

impl PlanRunner {
    #[must_use]
    pub fn new(
        store: Store,
        config: RunnerConfig,
        drivers: Drivers,
        forges: Arc<ForgeRegistry>,
    ) -> Self {
        let stub = StubPlanRunner::new(store.clone(), config.stub_step);
        let git = Git::new(config.git.clone());
        let accounts = AccountResolver::drivers(drivers.clone());
        let availability = Arc::new(RegistryCheck(drivers.clone()));
        Self {
            inner: Arc::new(Inner {
                store,
                config,
                drivers,
                availability,
                accounts,
                forges,
                stub,
                git,
            }),
        }
    }
}

impl PlanRunner {
    /// Resolve the account a task session bills through `accounts` instead of the drivers' own
    /// probes (tests give a stub).
    #[must_use]
    pub fn with_account_resolver(mut self, accounts: AccountResolver) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.accounts = accounts;
        }
        self
    }

    /// Decide whether a run's driver can run with `check` instead of the registry's status
    /// (tests give a stub).
    #[must_use]
    pub fn with_driver_check(mut self, check: Arc<dyn DriverCheck>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.availability = check;
        }
        self
    }
}

impl Inner {
    /// Run (or resume) the run to a settle.
    async fn execute(
        &self,
        plan_id: ot_store::domain::PlanId,
        run_id: RunId,
        overrides: RunOverrides,
        cancel: &CancellationToken,
    ) -> Result<(), Stop> {
        let run = self.store.start_run(run_id).await?;
        if run.status.is_settled() {
            return Ok(());
        }
        let plan = self
            .store
            .get_plan(plan_id)
            .await?
            .ok_or_else(|| Stop::Fail("the plan no longer exists".to_owned()))?;
        let mut config = RunConfig::from_plan(plan.run_config.as_ref())
            .map_err(|err| Stop::Fail(err.to_string()))?;
        // A delegated loop's agents never do more than its parent's (OT plan 01a25266).
        config.cap_access(overrides.access_cap);
        // Before the worktree: a driver that cannot run fails the run now, with the fix.
        self.availability
            .check(&run.driver)
            .await
            .map_err(Stop::Fail)?;
        let driver = self
            .drivers
            .get(&run.driver)
            .ok_or_else(|| Stop::Fail(format!("no agent driver named {:?}", run.driver)))?;
        let out = PlanOutput::new(self.store.clone(), plan.id);
        let ws = self
            .workspace(
                &run,
                &plan,
                &config,
                overrides.base_branch.as_deref(),
                overrides.base_pr,
                cancel,
            )
            .await?;
        self.store
            .update_plan(plan.id, plan_status(WorkStatus::InProgress))
            .await?;
        out.line(
            None,
            &format!(
                "[loop] run {} (attempt {}) in {} on {}",
                run.id,
                run.attempts,
                ws.path.display(),
                ws.branch
            ),
        )
        .await;
        let mcp = self.mcp(&run, &plan, &out).await?;
        let hidden_skills = self
            .hidden_skills(&run, &plan, &driver.capabilities(), &out)
            .await?;
        let mut ctx = Ctx {
            run,
            plan,
            config,
            driver,
            ws,
            out,
            cancel,
            mcp,
            hidden_skills,
            overrides,
        };
        loop {
            if self.at_boundary(&ctx).await? {
                return Ok(());
            }
            let tasks = self.store.list_tasks(ctx.plan.id).await?;
            let next = tasks
                .iter()
                .find(|t| t.status == WorkStatus::InProgress)
                .or_else(|| {
                    tasks
                        .iter()
                        .find(|t| matches!(t.status, WorkStatus::Pending | WorkStatus::Queued))
                });
            let Some(task) = next.cloned() else {
                break;
            };
            match self.work_task(&mut ctx, &task).await? {
                TaskEnd::Completed => {}
                TaskEnd::Blocked(reason) => {
                    self.store
                        .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
                        .await?;
                    self.settle(&ctx, RunStatus::Failed, None, None, &reason)
                        .await?;
                    return Ok(());
                }
                TaskEnd::Paused(reason) => {
                    self.settle(&ctx, RunStatus::Failed, None, None, &reason)
                        .await?;
                    return Ok(());
                }
                TaskEnd::Cancelled => {
                    ctx.out
                        .line(None, "[loop] cancel requested; stopping")
                        .await;
                    self.settle(&ctx, RunStatus::Cancelled, None, None, "cancelled")
                        .await?;
                    return Ok(());
                }
            }
        }
        self.finish(&ctx).await
    }

    /// A task boundary: stop for a lost lease, or settle `CANCELLED` for a cancel request (or a
    /// run settled from outside). Returns whether the run is over.
    async fn at_boundary(&self, ctx: &Ctx<'_>) -> Result<bool, Stop> {
        if ctx.cancel.is_cancelled() {
            return Err(Stop::LeaseLost);
        }
        let run = self.store.heartbeat_run(ctx.run.id).await?;
        if run.status.is_settled() {
            return Ok(true);
        }
        if run.cancel_requested_at.is_some() {
            ctx.out
                .line(None, "[loop] cancel requested; stopping")
                .await;
            self.settle(ctx, RunStatus::Cancelled, None, None, "cancelled")
                .await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn settle(
        &self,
        ctx: &Ctx<'_>,
        status: RunStatus,
        head_sha: Option<&str>,
        pr: Option<(i64, Option<&str>)>,
        reason: &str,
    ) -> Result<(), StoreError> {
        let reason = (!reason.is_empty()).then_some(reason);
        let (pr_number, pr_url) = pr.map_or((None, None), |(number, url)| (Some(number), url));
        self.store
            .settle_run(ctx.run.id, status, head_sha, pr_number, pr_url, reason)
            .await?;
        ctx.out
            .line(
                None,
                &format!(
                    "[loop] run settled {status}{}",
                    reason.map(|r| format!(": {r}")).unwrap_or_default()
                ),
            )
            .await;
        Ok(())
    }

    /// The repository the plan works in (the shared run-target rule, ADR-25) and its primary
    /// checkout's folder. Refused before any worktree is made when the rule finds none or several.
    async fn repository(&self, plan: &Plan) -> Result<(Repository, PathBuf), Stop> {
        let repository = match self.store.resolve_run_target(plan.id).await {
            Ok(target) => target.repository,
            Err(StoreError::Refused(refusal)) => {
                return Err(Stop::Fail(run_target_reason(&refusal)));
            }
            Err(err) => return Err(err.into()),
        };
        let id: RepositoryId = repository.id;
        let primary = self
            .store
            .list_checkouts(Some(id))
            .await?
            .into_iter()
            .find(|c| c.kind == CheckoutKind::Primary)
            .ok_or_else(|| {
                Stop::Fail(format!(
                    "repository {} has no primary checkout to branch from",
                    repository.name
                ))
            })?;
        Ok((repository, PathBuf::from(primary.path)))
    }

    /// Worktrees that may already be on the run's branch, most likely first: the run's recorded
    /// checkout, the registered worktrees of the repository on that branch (so one made under an
    /// earlier layout or root is still found), and the folder the pre-OT plan 4ae66d2c layout used.
    async fn existing_worktrees(
        &self,
        run: &PlanRun,
        repository: &Repository,
        branch: &str,
    ) -> Result<Vec<PathBuf>, Stop> {
        let mut found: Vec<PathBuf> = run.checkout.iter().map(PathBuf::from).collect();
        for checkout in self.store.list_checkouts(Some(repository.id)).await? {
            if checkout.kind == CheckoutKind::Worktree && checkout.branch.as_deref() == Some(branch)
            {
                found.push(PathBuf::from(checkout.path));
            }
        }
        found.push(self.config.worktrees_root.join(format!(
            "{}-{}",
            slug(&repository.name, 40),
            slug(branch, 80)
        )));
        Ok(found)
    }

    /// The run's worktree: reused when an earlier attempt made it, else created, registered as a
    /// checkout and recorded on the run. Writes the hook settings either way.
    ///
    /// A new branch starts from `stack_on` when given (the loop queue stacking on an earlier
    /// run's branch, which is local and used as it is), else from the repository's base branch.
    async fn workspace(
        &self,
        run: &PlanRun,
        plan: &Plan,
        config: &RunConfig,
        stack_on: Option<&str>,
        base_pr: Option<i64>,
        cancel: &CancellationToken,
    ) -> Result<Workspace, Stop> {
        let (repository, primary) = self.repository(plan).await?;
        let settings = self
            .store
            .resolve_worktree_settings(Some(repository.id), &self.config.worktree_defaults)
            .await?
            .settings;
        let generated = match settings.branch_naming {
            BranchNaming::Generated => {
                self.generated_branch(run, plan, &settings.branch_prefix)
                    .await
            }
            BranchNaming::StaticPrefix => None,
        };
        let mut branch =
            generated.unwrap_or_else(|| branch_name(run, plan, &settings.branch_prefix));
        if !ot_git::valid_branch(&self.git, &primary, &branch, cancel).await? {
            branch = branch_name(run, plan, &settings.branch_prefix);
        }
        if !ot_git::valid_branch(&self.git, &primary, &branch, cancel).await? {
            return Err(Stop::Fail(format!("{branch:?} is not a valid branch name")));
        }
        let forge = self
            .forges
            .resolve(&repository, config.remote.as_deref())
            .await
            .map_err(|err| Stop::Fail(err.to_string()))?;
        let requested = stack_on.map(str::trim).filter(|b| !b.is_empty());
        if requested.is_some_and(|on| on == branch) {
            return Err(Stop::Fail(format!(
                "the run's branch {branch:?} cannot stack on itself"
            )));
        }
        let default_branch = forge
            .base
            .clone()
            .or_else(|| repository.default_branch.clone())
            .filter(|b| !b.trim().is_empty());
        let (base, base_sha) = match recorded_base(run) {
            // A resumed attempt: the base was fixed when the worktree was first prepared, and
            // is never looked up by name again.
            Some(recorded) => recorded,
            None => {
                self.resolve_base(
                    run,
                    &primary,
                    &forge.remote,
                    requested,
                    default_branch.as_deref(),
                    settings.start_from_remote,
                    cancel,
                )
                .await?
            }
        };
        let stacked = requested
            .filter(|on| *on == base)
            .map(|on| worktree::StackedBase {
                branch: on.to_owned(),
                pr: base_pr,
            });
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let root = match settings.location.as_deref().map(str::trim) {
            Some(location) if !location.is_empty() => {
                worktree::expand_home(location, home.as_deref())
            }
            _ => self.config.worktrees_root.clone(),
        };
        let path = worktree::layout(
            &root,
            repository.remote_url.as_deref(),
            &repository.name,
            &branch,
        )?;
        let existing = self.existing_worktrees(run, &repository, &branch).await?;
        let (path, created) = worktree::prepare(
            &self.git,
            worktree::Placement {
                primary: &primary,
                path: &path,
                existing: &existing,
                branch: &branch,
                // The recorded commit, not the ref: a stacked-on branch may be gone by a retry.
                base: &base_sha,
                submodules: settings.submodules,
            },
            cancel,
        )
        .await?;
        let path_text = path.to_string_lossy().into_owned();
        if created || run.checkout.as_deref() != Some(path_text.as_str()) {
            self.store
                .register_checkout(NewCheckout {
                    repository_id: repository.id,
                    kind: CheckoutKind::Worktree,
                    path: path_text.clone(),
                    branch: Some(branch.clone()),
                    display_name: None,
                    foreign_skill_injection_enabled: false,
                    managed: true,
                })
                .await?;
            self.store.set_run_checkout(run.id, &path_text).await?;
        }
        if run.branch.as_deref().map(str::trim) != Some(branch.as_str()) {
            self.store.set_run_branch(run.id, &branch).await?;
        }
        if let Some(hooks) = &self.config.hooks
            && let Err(err) = hooks::write_settings(&path, &hooks.ot_bin)
        {
            tracing::warn!(run_id = %run.id, %err, "could not register the agent hooks");
        }
        let managed_ignored = worktree::managed_ignored(&self.git, &path, cancel).await?;
        let ws = Workspace {
            path,
            branch,
            base,
            base_sha,
            stacked,
            primary,
            default_branch,
            forge,
            managed_ignored,
        };
        self.align_to_base(run, ws, cancel).await
    }

    /// Put a reused worktree's branch on the run's recorded base (see [`Workspace::align`]) and
    /// say what happened in one `[loop]` line. When a rebase onto it conflicts, the run's base
    /// becomes the one the branch really has, so the recorded base and the tree agree.
    async fn align_to_base(
        &self,
        run: &PlanRun,
        ws: Workspace,
        cancel: &CancellationToken,
    ) -> Result<Workspace, Stop> {
        let (line, ws) = match ws.align(&self.git, cancel).await? {
            worktree::Aligned::OnBase => return Ok(ws),
            worktree::Aligned::Reset { from } => (
                format!(
                    "[loop] the reused worktree's branch was at {} with no commits of its own; \
                     reset it to the run's base {} ({})",
                    short(&from),
                    ws.base,
                    short(&ws.base_sha)
                ),
                ws,
            ),
            worktree::Aligned::Rebased { from, head } => (
                format!(
                    "[loop] the reused worktree's branch left the base at {}; rebased its commits \
                     onto the run's base {} ({}), now at {}",
                    short(&from),
                    ws.base,
                    short(&ws.base_sha),
                    short(&head)
                ),
                ws,
            ),
            worktree::Aligned::Conflict { kept, output } => {
                self.store.set_run_base(run.id, &ws.base, &kept).await?;
                (
                    format!(
                        "[loop] rebasing the reused worktree's commits onto the run's base {} ({}) \
                         conflicted, so the rebase was aborted; the run's base is now {}, where \
                         the branch really left it\n{}",
                        ws.base,
                        short(&ws.base_sha),
                        short(&kept),
                        tail(&output, VALIDATION_TAIL)
                    ),
                    Workspace {
                        base_sha: kept,
                        ..ws
                    },
                )
            }
        };
        PlanOutput::new(self.store.clone(), run.plan_id)
            .line(None, &line)
            .await;
        Ok(ws)
    }

    /// Fix a new run's base and record it on the run: the ref its branch starts from (the
    /// stacked-on branch `stack_on`, else the default branch, fetched first under
    /// `start_from_remote`) and the commit it points at. A stacked-on branch that no longer exists
    /// locally (its loop's pull request merged and the branch was deleted) is not stacked on: the
    /// run starts from the default branch, and records that as a retarget, chain entry included.
    #[allow(clippy::too_many_arguments)]
    async fn resolve_base(
        &self,
        run: &PlanRun,
        primary: &Path,
        remote: &str,
        stack_on: Option<&str>,
        default_branch: Option<&str>,
        start_from_remote: bool,
        cancel: &CancellationToken,
    ) -> Result<(String, String), Stop> {
        // Fetching the base writes the primary checkout's refs and `FETCH_HEAD`: one loop at a
        // time per repository. Released before `prepare`, which takes the lock itself.
        let locked = ot_git::lock_repository(primary, cancel).await?;
        let mut gone = None;
        let stack_on = match stack_on {
            Some(on)
                if !resolves(&self.git, primary, &format!("refs/heads/{on}"), cancel).await =>
            {
                gone = Some(on);
                None
            }
            other => other,
        };
        let base = ot_git::base_ref(
            &self.git,
            primary,
            stack_on.or(default_branch),
            remote,
            // An earlier run's branch is this daemon's own work: the local one is the truth.
            start_from_remote && stack_on.is_none(),
            cancel,
        )
        .await?;
        let base_sha = commit_of(&self.git, primary, &base, cancel).await?;
        drop(locked);
        match gone {
            Some(on) => {
                let entry_base = default_branch.unwrap_or(&base);
                self.store
                    .retarget_run(run.id, &base, &base_sha, entry_base)
                    .await?;
                PlanOutput::new(self.store.clone(), run.plan_id)
                    .line(
                        None,
                        &format!(
                            "[loop] retargeted: the stacked-on branch {on} no longer exists, so \
                             this loop starts from {base} ({}) instead",
                            short(&base_sha)
                        ),
                    )
                    .await;
            }
            None => {
                self.store.set_run_base(run.id, &base, &base_sha).await?;
            }
        }
        Ok((base, base_sha))
    }

    /// A branch name written by the text generator, for the `generated` branch naming (OT plan
    /// f2995bf7): `<prefix><generated slug>-<plan id prefix>`. `None` when the run already has a
    /// branch (a retry keeps the one it recorded) or nothing was generated in time.
    async fn generated_branch(&self, run: &PlanRun, plan: &Plan, prefix: &str) -> Option<String> {
        if run.branch.as_deref().is_some_and(|b| !b.trim().is_empty()) {
            return None;
        }
        let slug = self
            .config
            .textgen
            .generate_branch_name(&plan_context(plan))
            .await?;
        let id = plan.id.to_string();
        Some(format!("{prefix}{slug}-{}", id.get(..8).unwrap_or(&id)))
    }

    /// The squash commit's message from the text generator, with the task commits' footers;
    /// `None` when nothing usable was generated (or the header is not a conventional one).
    async fn generated_squash_message(
        &self,
        plan: &Plan,
        commits: &[worktree::Commit],
    ) -> Option<String> {
        let subjects: Vec<String> = commits.iter().map(|c| format!("- {}", c.subject)).collect();
        let mut details = format!("The commits being squashed:\n{}", subjects.join("\n"));
        if let Some(description) = plan.description.as_deref().filter(|d| !d.trim().is_empty()) {
            details = format!("{description}\n\n{details}");
        }
        let text = self
            .config
            .textgen
            .generate(
                TextKind::CommitMessage,
                &TextContext::new(plan.title.clone()).with_details(details),
            )
            .await?;
        if !conventional(text.lines().next().unwrap_or_default()) {
            return None;
        }
        // A generated footer would be wrong; only the commits' own are kept.
        let body: Vec<&str> = text
            .lines()
            .filter(|line| !line.starts_with("Plan-Id:") && !line.starts_with("Task-Id:"))
            .collect();
        Some(format!(
            "{}\n{}",
            body.join("\n").trim_end(),
            squash_footers(plan, commits)
        ))
    }

    /// The pull request's title and body from the text generator; `None` when nothing usable
    /// was generated.
    async fn generated_pull_request(&self, plan: &Plan, message: &str) -> Option<(String, String)> {
        let mut details = format!("The squashed commit:\n{message}");
        if let Some(description) = plan.description.as_deref().filter(|d| !d.trim().is_empty()) {
            details = format!("{description}\n\n{details}");
        }
        let text = self
            .config
            .textgen
            .generate(
                TextKind::PullRequest,
                &TextContext::new(plan.title.clone()).with_details(details),
            )
            .await?;
        let pr = PullRequestText::split(&text);
        (!pr.title.is_empty()).then_some((pr.title, pr.body))
    }

    /// The MCP servers the run's repository gets (OT plan c95247a4): the global set, plus what
    /// the repository turns on, minus what it turns off. Each server that cannot be set up is
    /// left out with a warning in the run's output; every decision is recorded on the run.
    async fn mcp(&self, run: &PlanRun, plan: &Plan, out: &PlanOutput) -> Result<PreparedMcp, Stop> {
        let (repository, _) = self.repository(plan).await?;
        let instances = self
            .store
            .resolve_effective_mcp(Some(repository.id))
            .await?;
        let prepared = self.config.mcp.prepare(&instances).await;
        for warning in prepared.warnings() {
            out.line(None, &format!("[mcp] {warning}")).await;
        }
        let repository_transports = self
            .store
            .mcp_repository_transport_names(repository.id)
            .await?;
        self.store
            .record_run_mcp_servers(run.id, &prepared.record(), &repository_transports)
            .await?;
        Ok(prepared)
    }

    /// The skills the run hides (OT plan 01a23a7f): hidden globally and not shown by the run's
    /// repository, or hidden by it. Each is recorded on the run as left out, with why. A driver
    /// that cannot hide skills gets none, and the run's output warns that they may load.
    async fn hidden_skills(
        &self,
        run: &PlanRun,
        plan: &Plan,
        capabilities: &DriverCapabilities,
        out: &PlanOutput,
    ) -> Result<Vec<String>, Stop> {
        let (repository, _) = self.repository(plan).await?;
        let hidden = self
            .store
            .resolve_hidden_skills(Some(repository.id))
            .await?;
        if hidden.is_empty() {
            return Ok(Vec::new());
        }
        if !capabilities.hide_skills {
            out.line(
                None,
                &format!(
                    "[skills] {}",
                    unhideable_skills_warning(&capabilities.name, &hidden)
                ),
            )
            .await;
            return Ok(Vec::new());
        }
        self.store.record_run_hidden_skills(run.id, &hidden).await?;
        Ok(hidden
            .into_iter()
            .map(|skill| skill.name.to_string())
            .collect())
    }

    /// Work one task to an end.
    /// Resolve the account `driver` bills in the background and stamp session `id` with it.
    fn attach_account(&self, id: SessionId, driver: String) {
        let (store, accounts) = (self.store.clone(), self.accounts.clone());
        tokio::spawn(async move {
            let account = accounts.resolve(&driver).await;
            if let Some(identity) = account.identity()
                && let Err(err) = store.attach_session_account(id, identity).await
            {
                tracing::warn!(session = %id, error = %err, "could not record the session's agent account");
            }
        });
    }

    async fn work_task(&self, ctx: &mut Ctx<'_>, task: &Task) -> Result<TaskEnd, Stop> {
        let git = &self.git;
        let cancel = ctx.cancel;
        if task.status == WorkStatus::InProgress {
            // Left by an interrupted attempt. Commit-then-COMPLETED means a landed commit is
            // finished work: complete it rather than redo it.
            if ctx.ws.has_task_commit(git, task.id, cancel).await? {
                ctx.out
                    .line(
                        Some(task.id),
                        "[loop] already committed before the run was interrupted; completing it",
                    )
                    .await;
                let summary = task
                    .summary
                    .clone()
                    .unwrap_or_else(|| "Committed before the run was interrupted.".to_owned());
                self.store
                    .update_task(task.id, summary_patch(WorkStatus::Completed, &summary))
                    .await?;
                return Ok(TaskEnd::Completed);
            }
            let name = format!("ot-loop {} interrupted attempt", task.id);
            if ctx.ws.stash(git, &name, cancel).await? {
                ctx.out
                    .line(
                        Some(task.id),
                        &format!("[loop] restarting from a clean tree; the interrupted attempt is stashed as {name:?}"),
                    )
                    .await;
            }
        } else {
            let name = format!("ot-loop run {} leftover", ctx.run.id);
            if ctx.ws.stash(git, &name, cancel).await? {
                ctx.out
                    .line(
                        None,
                        &format!("[loop] the tree was not clean; stashed it as {name:?}"),
                    )
                    .await;
            }
        }

        self.store
            .update_task(task.id, TaskPatch::status(WorkStatus::InProgress))
            .await?;
        let Choice {
            model,
            recorded,
            effort,
        } = Self::model_for(ctx, task);
        // The session begins at once; the account it bills is stamped when the probe answers,
        // which can take its full timeouts on a CLI that hangs. A probe that cannot tell leaves
        // it unset: it never fails or delays the task.
        let session = self
            .store
            .begin_task_session(ctx.plan.id, task.id, recorded.as_deref())
            .await?;
        self.attach_account(session.id, ctx.run.driver.clone());
        let (rebase_requests, messages): (Vec<_>, Vec<_>) = self
            .store
            .claim_messages(ctx.plan.id, Some(ctx.run.id), Some(task.id))
            .await?
            .into_iter()
            .partition(|m| is_rebase_request(&m.body));
        let done: Vec<Task> = self
            .store
            .list_tasks(ctx.plan.id)
            .await?
            .into_iter()
            .filter(|t| t.status == WorkStatus::Completed)
            .collect();
        let prompt = build_prompt(PromptInput {
            plan: &ctx.plan,
            task,
            done: &done,
            messages: &messages,
        });
        ctx.out
            .line(
                Some(task.id),
                &format!("[loop] task started: {}", task.title.trim()),
            )
            .await;
        for message in rebase_requests.iter().chain(&messages) {
            ctx.out
                .line(
                    Some(task.id),
                    &format!("[loop] delivered {}: {}", message.kind, message.body.trim()),
                )
                .await;
        }
        if !rebase_requests.is_empty() {
            self.rebase_onto_base(ctx, task.id).await?;
        }

        let start = ctx.ws.head(git, cancel).await?;
        let effort = ctx
            .config
            .effort
            .clone()
            .or_else(|| ctx.overrides.effort.clone())
            .or(effort);
        let ask = Ask {
            model: model.as_deref(),
            effort: effort.as_deref(),
        };
        let mut turn = self
            .turn(ctx, task.id, Session::New(Uuid::now_v7()), prompt, ask)
            .await?;
        if recorded.is_none()
            && let Some(reported) = turn
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
        {
            // Nothing was routed, so the session takes the model the CLI says it ran; a CLI
            // that says nothing leaves it unrecorded rather than guessed.
            self.store.set_session_model(session.id, reported).await?;
        }
        let mut fix_used = false;
        let mut validation_fix_used = false;
        let summary = loop {
            if turn.cancelled {
                return self.cancel_task(ctx, task, session.id).await;
            }
            self.uncommit(ctx, task.id, &start).await?;
            match &turn.outcome {
                Outcome::Success => {}
                Outcome::Error { message } => {
                    let reason = format!("the agent failed: {}", message.trim());
                    return self.block(ctx, task, session.id, &reason).await;
                }
                Outcome::UsageLimited(limit) => {
                    let reason = match limit.resets_at {
                        Some(at) => format!("usage limit reached; it resets at unix {at}"),
                        None => "usage limit reached".to_owned(),
                    };
                    return self.pause(ctx, task, session.id, &reason).await;
                }
            }
            if let Some(reason) = self.validate(ctx, Some(task.id)).await? {
                if validation_fix_used {
                    return self.block(ctx, task, session.id, &reason).await;
                }
                validation_fix_used = true;
                ctx.out
                    .line(Some(task.id), "[loop] validation failed; one fix attempt")
                    .await;
                let session = turn
                    .session_id
                    .clone()
                    .map_or_else(|| Session::New(Uuid::now_v7()), Session::Resume);
                turn = self
                    .turn(ctx, task.id, session, validation_fix_prompt(&reason), ask)
                    .await?;
                continue;
            }
            match ctx
                .ws
                .commit(git, &task_message(&ctx.plan, task), cancel)
                .await?
            {
                Committed::Sha(sha) => {
                    ctx.out
                        .line(Some(task.id), &format!("[loop] committed {}", short(&sha)))
                        .await;
                    break turn.result;
                }
                Committed::Nothing => {
                    ctx.out
                        .line(Some(task.id), "[loop] no changes, so no commit")
                        .await;
                    break turn.result;
                }
                Committed::Refused(output) if !fix_used => {
                    fix_used = true;
                    ctx.out
                        .line(
                            Some(task.id),
                            &format!(
                                "[loop] the commit was refused; one fix attempt:\n{}",
                                tail(&output, 20)
                            ),
                        )
                        .await;
                    let session = turn
                        .session_id
                        .clone()
                        .map_or_else(|| Session::New(Uuid::now_v7()), Session::Resume);
                    turn = self
                        .turn(ctx, task.id, session, commit_fix_prompt(&output), ask)
                        .await?;
                }
                Committed::Refused(output) => {
                    let reason = format!("the commit was refused twice:\n{}", tail(&output, 20));
                    return self.block(ctx, task, session.id, &reason).await;
                }
            }
        };

        self.store.end_session(session.id).await?;
        // The summary outlives the worktree, so links into it are made repo-relative.
        let summary = summary.filter(|s| !s.trim().is_empty()).map_or_else(
            || "Done.".to_owned(),
            |s| summary::relativize(&s, &ctx.ws.path),
        );
        self.store
            .update_task(task.id, summary_patch(WorkStatus::Completed, &summary))
            .await?;
        ctx.out
            .line(
                Some(task.id),
                &format!("[loop] task completed: {}", task.title.trim()),
            )
            .await;
        Ok(TaskEnd::Completed)
    }

    /// The model a task runs on: what the driver is asked for, what the session records, and the
    /// effort the routing asks for. A model pinned in the plan's run config wins, then the run's
    /// own, then the routing policy by the task's category, for a driver that has a tier entry.
    /// A pinned model brings no routed effort. Effort likewise: a plan-pinned one beats the one
    /// the start named (the loop queue's), which beats a routed one (applied in
    /// [`Self::work_task`]).
    /// Undo what the agent committed on its own during a task (see [`Workspace::uncommit_since`])
    /// and say so. When the agent rebased onto a newer commit of the base branch, that becomes
    /// the run's base, on the row and in the workspace, so later commits, the squash and the pull
    /// request all work from it.
    async fn uncommit(&self, ctx: &mut Ctx<'_>, task_id: TaskId, start: &str) -> Result<(), Stop> {
        let line = match ctx.ws.uncommit_since(&self.git, start, ctx.cancel).await? {
            worktree::Uncommitted::Nothing => return Ok(()),
            worktree::Uncommitted::Undone => {
                "[loop] the agent committed on its own; its commits were undone (changes kept)"
                    .to_owned()
            }
            worktree::Uncommitted::Rebased { onto, undone } => {
                self.store
                    .set_run_base(ctx.run.id, &ctx.ws.base, &onto)
                    .await?;
                let mut line = format!(
                    "[loop] the agent rebased the branch onto {} ({}), past the run's base {}; \
                     kept the rebase and made {} the run's base",
                    ctx.ws.base,
                    short(&onto),
                    short(&ctx.ws.base_sha),
                    short(&onto)
                );
                if undone > 0 {
                    line.push_str(&format!(
                        "; its {undone} commit(s) of its own were undone (changes kept)"
                    ));
                }
                ctx.ws.base_sha = onto;
                line
            }
        };
        ctx.out.line(Some(task_id), &line).await;
        Ok(())
    }

    /// The runner's own rebase, asked for by a [`REBASE_REQUEST`] message and run at the start of
    /// the next task (a boundary, on a clean tree): fetch the base branch, rebase the branch's own
    /// commits onto its tip (see [`Workspace::refresh`]) and make that tip the run's base, on the
    /// row and in the workspace. A conflict aborts the rebase and the task goes on from the base
    /// the run already had; it neither pauses nor fails the run. One `[loop]` line says which.
    async fn rebase_onto_base(&self, ctx: &mut Ctx<'_>, task_id: TaskId) -> Result<(), Stop> {
        let git = &self.git;
        let line = match ctx.ws.refresh(git, ctx.cancel).await {
            Err(GitError::Cancelled) => return Err(Stop::LeaseLost),
            Err(err) => format!(
                "[loop] could not rebase onto the base branch {}, so the task starts from the \
                 run's base {}: {err}",
                ctx.ws.base,
                short(&ctx.ws.base_sha)
            ),
            Ok(worktree::Refreshed::UpToDate { base, base_sha }) => {
                // Already in the branch's history, by an earlier rebase say: a newer tip still
                // becomes the run's base, so the squash and the pull request work from it.
                let newer = base_sha != ctx.ws.base_sha
                    && ot_git::is_ancestor(
                        git,
                        &ctx.ws.path,
                        &ctx.ws.base_sha,
                        &base_sha,
                        ctx.cancel,
                    )
                    .await?;
                if newer {
                    self.set_base(ctx, base, base_sha).await?;
                }
                format!(
                    "[loop] rebase requested: the branch already has {} ({}); nothing to do",
                    ctx.ws.base,
                    short(&ctx.ws.base_sha)
                )
            }
            Ok(worktree::Refreshed::Rebased {
                base,
                base_sha,
                from,
                head,
            }) => {
                self.set_base(ctx, base, base_sha).await?;
                format!(
                    "[loop] rebase requested: rebased the branch's commits after {} onto {} \
                     ({}), now the run's base; the branch is at {}",
                    short(&from),
                    ctx.ws.base,
                    short(&ctx.ws.base_sha),
                    short(&head)
                )
            }
            Ok(worktree::Refreshed::Conflict {
                base,
                base_sha,
                output,
            }) => format!(
                "[loop] rebase requested: rebasing onto {base} ({}) conflicted, so the rebase was \
                 aborted and the task starts from the run's base {} as before\n{}",
                short(&base_sha),
                short(&ctx.ws.base_sha),
                tail(&output, VALIDATION_TAIL)
            ),
        };
        ctx.out.line(Some(task_id), &line).await;
        Ok(())
    }

    /// Make `base` at `base_sha` the run's base, on the row and in the workspace.
    async fn set_base(
        &self,
        ctx: &mut Ctx<'_>,
        base: String,
        base_sha: String,
    ) -> Result<(), Stop> {
        self.store
            .set_run_base(ctx.run.id, &base, &base_sha)
            .await?;
        ctx.ws.base = base;
        ctx.ws.base_sha = base_sha;
        Ok(())
    }

    fn model_for(ctx: &Ctx<'_>, task: &Task) -> Choice {
        if let Some(model) = ctx.config.model.as_ref().or(ctx.run.model.as_ref()) {
            return Choice {
                model: Some(model.clone()),
                recorded: Some(model.clone()),
                effort: None,
            };
        }
        if let Some(route) = routing::route(ctx.driver.id(), task.category.as_deref()) {
            return Choice {
                model: Some(route.agent_model),
                recorded: Some(route.record_as),
                effort: route.effort,
            };
        }
        Choice::default()
    }

    /// A cancel arrived mid-turn: stash the task's work (`ot-loop <id> cancelled`) and put the
    /// task back to `PENDING`.
    async fn cancel_task(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        session: SessionId,
    ) -> Result<TaskEnd, Stop> {
        let name = format!("ot-loop {} cancelled", task.id);
        let stashed = ctx.ws.stash(&self.git, &name, ctx.cancel).await?;
        self.store.end_session(session).await?;
        self.store
            .update_task(task.id, TaskPatch::status(WorkStatus::Pending))
            .await?;
        ctx.out
            .line(
                Some(task.id),
                &format!(
                    "[loop] task cancelled mid-turn{}",
                    if stashed {
                        format!("; its work is stashed as {name:?}")
                    } else {
                        String::new()
                    }
                ),
            )
            .await;
        Ok(TaskEnd::Cancelled)
    }

    /// The variables only this run's processes get, on top of the allowlist.
    fn run_env(&self, ctx: &Ctx<'_>, task_id: Option<TaskId>) -> Vec<(OsString, OsString)> {
        let mut env: Vec<(OsString, OsString)> = vec![
            (RUN_ID_ENV.into(), ctx.run.id.to_string().into()),
            ("OT_PLAN_ID".into(), ctx.plan.id.to_string().into()),
        ];
        // The loop the attempt belongs to: what `ot-mcp` names as the parent when its agent
        // delegates a loop or chain, as `OT_CHAT_ID` names a chat's.
        if let Some(loop_id) = ctx.overrides.loop_id.or(ctx.run.loop_id) {
            env.push((LOOP_ID_ENV.into(), loop_id.to_string().into()));
        }
        if let Some(task_id) = task_id {
            env.push(("OT_TASK_ID".into(), task_id.to_string().into()));
        }
        if let Some(hooks) = &self.config.hooks {
            env.push((SOCKET_ENV.into(), hooks.socket.clone().into_os_string()));
        }
        env
    }

    /// Wait until the run is asked to cancel (`true`) or settled from outside (`false`),
    /// beating its heartbeat meanwhile.
    async fn watch_cancel(&self, ctx: &Ctx<'_>) -> Result<bool, StoreError> {
        loop {
            tokio::time::sleep(self.config.cancel_poll).await;
            let run = self.store.heartbeat_run(ctx.run.id).await?;
            if run.status.is_settled() {
                return Ok(false);
            }
            if run.cancel_requested_at.is_some() {
                return Ok(true);
            }
        }
    }

    /// End a task `BLOCKED`: its leftover work is stashed (named for the task) so nothing leaks
    /// into a later commit, and the summary says so.
    async fn block(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        session: SessionId,
        reason: &str,
    ) -> Result<TaskEnd, Stop> {
        let name = format!("ot-loop {}", task.id);
        // Relative before the stash note goes on, which names the worktree on purpose.
        let mut summary = summary::relativize(reason, &ctx.ws.path);
        if ctx.ws.stash(&self.git, &name, ctx.cancel).await? {
            summary.push_str(&format!(
                "\n\nIts uncommitted changes were not kept in the branch: they are stashed as \
                 {name:?} in {}.",
                ctx.ws.path.display()
            ));
        }
        self.store.end_session(session).await?;
        self.store
            .update_task(task.id, summary_patch(WorkStatus::Blocked, &summary))
            .await?;
        ctx.out
            .line(Some(task.id), &format!("[loop] task blocked: {summary}"))
            .await;
        Ok(TaskEnd::Blocked(format!(
            "task {} blocked: {}",
            task.id,
            reason.lines().next().unwrap_or(reason)
        )))
    }

    /// Put a task back to `PENDING` for a later run (its work stashed).
    async fn pause(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        session: SessionId,
        reason: &str,
    ) -> Result<TaskEnd, Stop> {
        let name = format!("ot-loop {} paused", task.id);
        let stashed = ctx.ws.stash(&self.git, &name, ctx.cancel).await?;
        self.store.end_session(session).await?;
        self.store
            .update_task(task.id, TaskPatch::status(WorkStatus::Pending))
            .await?;
        ctx.out
            .line(
                Some(task.id),
                &format!(
                    "[loop] task paused: {reason}{}",
                    if stashed {
                        format!("; its work is stashed as {name:?}")
                    } else {
                        String::new()
                    }
                ),
            )
            .await;
        Ok(TaskEnd::Paused(reason.to_owned()))
    }

    /// One agent turn in the worktree, its events streamed to the plan output. Dropping it (the
    /// lease lost) kills the agent.
    async fn turn(
        &self,
        ctx: &Ctx<'_>,
        task_id: TaskId,
        session: Session,
        prompt: String,
        ask: Ask<'_>,
    ) -> Result<Turn, Stop> {
        let request = RunRequest {
            prompt,
            session,
            model: ask.model.map(str::to_owned),
            permission: ctx.config.permission,
            effort: ask.effort.map(str::to_owned),
            append_system_prompt: None,
            cwd: Some(ctx.ws.path.clone()),
            add_dirs: Vec::new(),
            partial: true,
            permission_prompts: false,
            mcp: Some(ctx.mcp.resolution.clone()),
            allowed_commands: Vec::new(),
            hidden_skills: ctx.hidden_skills.clone(),
        };
        let mut spec = match ctx.driver.command(&request) {
            Ok(spec) => spec,
            Err(why) => {
                return Ok(Turn {
                    outcome: Outcome::Error { message: why },
                    result: None,
                    session_id: None,
                    model: None,
                    cancelled: false,
                });
            }
        };
        spec.env.extend(self.run_env(ctx, Some(task_id)));
        spec.env.extend(ctx.mcp.env_extras());

        let (tx, mut rx) = mpsc::unbounded_channel();
        let driver = Arc::clone(&ctx.driver);
        let process = async move { ot_agents::process::run(driver.as_ref(), spec, tx, None).await };
        let consume = async {
            let mut lines = Lines::default();
            let mut finished = None;
            let mut session_id = None;
            let mut reported_model = None;
            while let Some(event) = rx.recv().await {
                ctx.out.lines(Some(task_id), lines.push(&event)).await;
                match event {
                    AgentEvent::SessionStarted {
                        session_id: id,
                        model,
                    } => {
                        session_id = Some(id);
                        reported_model = model;
                    }
                    AgentEvent::Finished {
                        outcome, result, ..
                    } => finished = Some((outcome, result)),
                    _ => {}
                }
            }
            ctx.out.lines(Some(task_id), lines.flush()).await;
            (finished, session_id, reported_model)
        };
        let (exit, (finished, session_id, model)) = tokio::select! {
            joined = async { tokio::join!(process, consume) } => joined,
            () = ctx.cancel.cancelled() => return Err(Stop::LeaseLost),
            watched = self.watch_cancel(ctx) => {
                // Leaving the select drops the process future, which kills the agent.
                return if watched? {
                    Ok(Turn {
                        outcome: Outcome::Error { message: "cancelled".to_owned() },
                        result: None,
                        session_id: None,
                        model: None,
                        cancelled: true,
                    })
                } else {
                    Err(Stop::LeaseLost)
                };
            }
        };
        let (outcome, result) = match (exit, finished) {
            (Err(err), _) => (
                Outcome::Error {
                    message: err.to_string(),
                },
                None,
            ),
            (Ok(_), Some(finished)) => finished,
            (Ok(_), None) => (
                Outcome::Error {
                    message: "the agent ended without a result".to_owned(),
                },
                None,
            ),
        };
        Ok(Turn {
            outcome,
            result,
            session_id,
            model,
            cancelled: false,
        })
    }

    /// Run the plan's validation commands in order, with the same allowlisted environment as the
    /// agent (minus its login). `Some(reason)` when one fails. `task_id` tags the output; `None`
    /// is the final gate.
    async fn validate(
        &self,
        ctx: &Ctx<'_>,
        task_id: Option<TaskId>,
    ) -> Result<Option<String>, Stop> {
        for command in &ctx.config.validation_commands {
            ctx.out
                .line(task_id, &format!("[validate] {command}"))
                .await;
            let env = child_env::current(HostEnv::NONE, &self.run_env(ctx, task_id));
            let mut child = Command::new("/bin/sh");
            child
                .env_clear()
                .envs(env.vars)
                .arg("-c")
                .arg(command)
                .current_dir(&ctx.ws.path)
                .stdin(Stdio::null())
                .kill_on_drop(true);
            let output = tokio::select! {
                output = tokio::time::timeout(self.config.validation_timeout, child.output()) => output,
                () = ctx.cancel.cancelled() => return Err(Stop::LeaseLost),
            };
            let (code, text) = match output {
                Err(_) => (
                    Some(124),
                    format!("timed out after {:?}", self.config.validation_timeout),
                ),
                Ok(Err(err)) => (None, format!("could not run it: {err}")),
                Ok(Ok(output)) if output.status.success() => continue,
                Ok(Ok(output)) => (
                    output.status.code(),
                    format!(
                        "{}{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    ),
                ),
            };
            let tail = tail(&text, VALIDATION_TAIL);
            ctx.out.line(task_id, &tail).await;
            let code = code.map_or_else(|| "on a signal".to_owned(), |c| c.to_string());
            return Ok(Some(format!(
                "validation failed: `{command}` exited {code}\n{tail}"
            )));
        }
        Ok(None)
    }

    /// Before a stacked run opens its pull request: if the loop it stacked on has had its pull
    /// request merged, or its branch is gone, rebase this run's own commits (those after the
    /// recorded base commit) onto the default branch, record the retarget, and hand back the
    /// workspace that targets the default branch. A rebase conflict is aborted and refused with
    /// the reason, so no pull request opens against the wrong base.
    async fn retarget(&self, ctx: &Ctx<'_>) -> Result<Retarget, Stop> {
        let ws = &ctx.ws;
        let Some(stacked) = &ws.stacked else {
            return Ok(Retarget::Kept);
        };
        let Some(why) = self.base_landed(ctx, stacked).await? else {
            return Ok(Retarget::Kept);
        };
        let git = &self.git;
        // Neither the forge nor the repository record named a default branch: fall back to the
        // one the remote's HEAD points at, rather than strand a finished run.
        let remote_head = match ws.default_branch {
            Some(_) => None,
            None => {
                ot_git::remote_default_branch(git, &ws.primary, &ws.forge.remote, ctx.cancel).await
            }
        };
        let Some(default_branch) = ws.default_branch.as_deref().or(remote_head.as_deref()) else {
            return Ok(Retarget::Refused(format!(
                "the base branch {} {why}, and the repository has no default branch to retarget \
                 the pull request to (none is recorded, and {}/HEAD is not set; set the \
                 repository's default branch, or run `git remote set-head {} --auto`)",
                stacked.branch, ws.forge.remote, ws.forge.remote
            )));
        };
        let locked = ot_git::lock_repository(&ws.primary, ctx.cancel).await?;
        let onto = match ot_git::base_ref(
            git,
            &ws.primary,
            Some(default_branch),
            &ws.forge.remote,
            true,
            ctx.cancel,
        )
        .await
        {
            Ok(onto) => onto,
            Err(GitError::Cancelled) => return Err(Stop::LeaseLost),
            Err(err) => {
                return Ok(Retarget::Refused(format!(
                    "the base branch {} {why}, and the default branch {default_branch} could \
                     not be found to retarget onto: {err}",
                    stacked.branch
                )));
            }
        };
        let onto_sha = commit_of(git, &ws.primary, &onto, ctx.cancel).await?;
        drop(locked);
        let upstream = ws.merge_base(git, ctx.cancel).await?;
        ctx.out
            .line(
                None,
                &format!(
                    "[loop] the base branch {} {why}: rebasing this loop's commits after {} onto \
                     {onto} ({})",
                    stacked.branch,
                    short(&upstream),
                    short(&onto_sha)
                ),
            )
            .await;
        match ws
            .rebase_onto(git, &onto_sha, &upstream, ctx.cancel)
            .await?
        {
            worktree::Rebased::Sha(head) => {
                self.store
                    .retarget_run(ctx.run.id, &onto, &onto_sha, default_branch)
                    .await?;
                ctx.out
                    .line(
                        None,
                        &format!(
                            "[loop] retargeted: the pull request targets {default_branch} \
                             instead of {}; the branch is now at {}",
                            stacked.branch,
                            short(&head)
                        ),
                    )
                    .await;
                Ok(Retarget::Moved(Box::new(Workspace {
                    base: onto,
                    base_sha: onto_sha,
                    stacked: None,
                    ..ws.clone()
                })))
            }
            worktree::Rebased::Conflict(output) => Ok(Retarget::Refused(format!(
                "the base branch {} {why}, and rebasing this loop's commits onto {onto} \
                 conflicted, so no pull request was opened (it would have had the wrong base). \
                 Rebase by hand in {} with `git rebase --onto {onto} {upstream}`, then open the \
                 pull request against {default_branch}.\n{}",
                stacked.branch,
                ws.path.display(),
                tail(&output, VALIDATION_TAIL)
            ))),
        }
    }

    /// Why the stacked-on loop's branch is no longer a base, if it is not: its pull request has
    /// merged (asked of the forge), or the branch is gone (deleted locally, or deleted on the
    /// remote after it was pushed there). `None` when it still stands, or the forge could not
    /// say and the branch is still there.
    async fn base_landed(
        &self,
        ctx: &Ctx<'_>,
        stacked: &worktree::StackedBase,
    ) -> Result<Option<String>, Stop> {
        let ws = &ctx.ws;
        if let Some(number) = stacked.pr {
            match ws
                .forge
                .forge
                .pull_request(&ws.path, number, ctx.cancel)
                .await
            {
                Ok(pr) if pr.state == PullRequestState::Merged => {
                    return Ok(Some(format!("merged as pull request #{number}")));
                }
                Ok(_) => {}
                Err(ForgeError::Cancelled) => return Err(Stop::LeaseLost),
                Err(ForgeError::Failed(why)) => {
                    tracing::info!(run_id = %ctx.run.id, number, %why, "could not ask whether the base's pull request merged");
                }
            }
        }
        let git = &self.git;
        let local = format!("refs/heads/{}", stacked.branch);
        if !resolves(git, &ws.path, &local, ctx.cancel).await {
            return Ok(Some("was deleted".to_owned()));
        }
        // Only a branch that was pushed can be gone from the remote: one that never left this
        // machine still stands.
        let remote = &ws.forge.remote;
        let tracking = format!("refs/remotes/{remote}/{}", stacked.branch);
        if !remote.starts_with('-') && resolves(git, &ws.path, &tracking, ctx.cancel).await {
            let listed = git
                .output(
                    &ws.path,
                    &["ls-remote", "--heads", remote, &local],
                    ctx.cancel,
                )
                .await?;
            if listed.success && listed.stdout.trim().is_empty() {
                return Ok(Some(format!("was deleted from {remote}")));
            }
        }
        Ok(None)
    }

    /// After the last task: squash the branch, open its pull request and settle the run.
    async fn finish(&self, ctx: &Ctx<'_>) -> Result<(), Stop> {
        if self.at_boundary(ctx).await? {
            return Ok(());
        }
        let retargeted = match self.retarget(ctx).await? {
            Retarget::Kept => None,
            Retarget::Moved(ws) => Some(*ws),
            Retarget::Refused(reason) => {
                self.settle(ctx, RunStatus::Failed, None, None, &reason)
                    .await?;
                return Ok(());
            }
        };
        let ws = retargeted.as_ref().unwrap_or(&ctx.ws);
        let git = &self.git;
        let commits = ws.commits(git, ctx.cancel).await?;
        if commits.is_empty() {
            self.complete_plan(ctx).await?;
            self.settle(ctx, RunStatus::Completed, None, None, "no changes to ship")
                .await?;
            return Ok(());
        }
        let derived = squash_message(&ctx.plan, &commits);
        let already = matches!(commits.as_slice(), [only] if only.message.trim() == derived.trim());
        let before = ws.head(git, ctx.cancel).await?;
        let mut message = derived.clone();
        let head = if already {
            before.clone()
        } else {
            let generated = self.generated_squash_message(&ctx.plan, &commits).await;
            let head = match generated {
                Some(generated) => match ws.squash(git, &generated, ctx.cancel).await {
                    Ok(head) => {
                        message = generated;
                        head
                    }
                    // A hook refused the generated message: the plan's own is the fallback.
                    Err(err) => {
                        tracing::info!(run_id = %ctx.run.id, %err, "the generated squash message was refused");
                        ws.squash(git, &derived, ctx.cancel).await?
                    }
                },
                None => ws.squash(git, &derived, ctx.cancel).await?,
            };
            ctx.out
                .line(
                    None,
                    &format!(
                        "[loop] squashed {} commits into {}",
                        commits.len(),
                        short(&head)
                    ),
                )
                .await;
            head
        };
        if !ctx.config.validation_commands.is_empty() {
            ctx.out
                .line(None, "[loop] final gate: validating the squashed head")
                .await;
            if let Some(failure) = self.validate(ctx, None).await? {
                if !already {
                    ws.restore(git, &before, ctx.cancel).await?;
                    ctx.out
                        .line(
                            None,
                            &format!("[loop] the branch is back at {}", short(&before)),
                        )
                        .await;
                }
                let reason = format!("final validation failed: {failure}");
                self.settle(ctx, RunStatus::Failed, None, None, &reason)
                    .await?;
                return Ok(());
            }
        }
        let (title, body) = match self.generated_pull_request(&ctx.plan, &message).await {
            Some(generated) => generated,
            None => (
                message.lines().next().unwrap_or_default().to_owned(),
                message
                    .split_once("\n\n")
                    .map_or("", |(_, rest)| rest)
                    .trim()
                    .to_owned(),
            ),
        };
        let body = format!("{body}\n\nOpened by the OT Loop (run {}).", ctx.run.id);
        let resolved = &ws.forge;
        let request = PullRequestRequest {
            kind: resolved.kind,
            worktree: ws.path.clone(),
            remote: resolved.remote.clone(),
            branch: ws.branch.clone(),
            base: branch_name_of(&ws.base, &resolved.remote).to_owned(),
            draft: resolved.draft || ctx.overrides.draft,
            head_sha: head.clone(),
            title,
            body,
        };
        if request.branch == request.base {
            // Never push the base branch itself.
            let reason = format!(
                "the run's branch {:?} is its pull request's base",
                request.branch
            );
            self.settle(ctx, RunStatus::Failed, Some(&head), None, &reason)
                .await?;
            return Ok(());
        }
        match resolved.forge.open_pull_request(&request, ctx.cancel).await {
            Ok(number) => {
                // The address is the forge's (GitHub, GitLab and Gerrit differ), so read it back
                // rather than build it. Best-effort: the PR is open either way, and the PR watch
                // fills a missing address in when it merges.
                let url = match resolved
                    .forge
                    .pull_request(&request.worktree, number, ctx.cancel)
                    .await
                {
                    Ok(found) if !found.url.trim().is_empty() => Some(found.url),
                    Ok(_) => None,
                    Err(err) => {
                        tracing::warn!(run_id = %ctx.run.id, number, %err, "could not read back an opened pull request");
                        None
                    }
                };
                ctx.out
                    .line(
                        None,
                        &format!(
                            "[loop] opened pull request #{number}{}",
                            url.as_deref().map(|u| format!(" {u}")).unwrap_or_default()
                        ),
                    )
                    .await;
                self.complete_plan(ctx).await?;
                self.settle(
                    ctx,
                    RunStatus::Completed,
                    Some(&head),
                    Some((number, url.as_deref())),
                    "",
                )
                .await?;
                Ok(())
            }
            Err(ForgeError::Cancelled) => Err(Stop::LeaseLost),
            Err(ForgeError::Failed(why)) => {
                let reason = format!("could not open the pull request: {why}");
                self.settle(ctx, RunStatus::Failed, Some(&head), None, &reason)
                    .await?;
                Ok(())
            }
        }
    }

    /// Mark the plan `COMPLETED` when nothing in it is left open; otherwise leave it.
    async fn complete_plan(&self, ctx: &Ctx<'_>) -> Result<(), StoreError> {
        match self
            .store
            .update_plan(ctx.plan.id, plan_status(WorkStatus::Completed))
            .await
        {
            Ok(_) => Ok(()),
            Err(StoreError::Invalid(why)) => {
                tracing::info!(plan_id = %ctx.plan.id, %why, "plan left open");
                Ok(())
            }
            Err(err) => Err(err),
        }
    }
}

impl Handler for PlanRunner {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        if job.kind != PLAN_RUN {
            return Err(HandlerError::fatal(format!(
                "unknown job kind {:?}",
                job.kind
            )));
        }
        let inner = &self.inner;
        let payload: PlanRunPayload = serde_json::from_value(job.payload.clone())
            .map_err(|err| HandlerError::fatal(format!("bad plan_run payload: {err}")))?;
        let driver = match inner.store.get_run(payload.run_id).await {
            Ok(Some(run)) => run.driver,
            Ok(None) => return Err(HandlerError::fatal("the run no longer exists")),
            Err(err) => return Err(HandlerError::retry(err.to_string())),
        };
        if driver == STUB_DRIVER {
            return inner.stub.handle(job, cancel).await;
        }
        let last_attempt = job.attempts >= job.max_attempts;
        let (reason, retryable) = match inner
            .execute(payload.plan_id, payload.run_id, payload.overrides, &cancel)
            .await
        {
            Ok(()) => return Ok(()),
            Err(Stop::LeaseLost) => {
                return Err(HandlerError::retry("lease lost; agent stopped"));
            }
            Err(Stop::Fail(reason)) => (reason, false),
            Err(Stop::Store(err)) => {
                let retryable = !matches!(
                    err,
                    StoreError::NotFound(_) | StoreError::Corrupt(_) | StoreError::Invalid(_)
                );
                (err.to_string(), retryable)
            }
        };
        if !retryable || last_attempt {
            // No further attempt will settle the run, so do it here.
            if let Err(err) = inner
                .store
                .settle_run(
                    payload.run_id,
                    RunStatus::Failed,
                    None,
                    None,
                    None,
                    Some(&reason),
                )
                .await
            {
                tracing::error!(run_id = %payload.run_id, %err, "could not settle a failed run");
            }
            if let Err(err) = inner
                .store
                .append_output(
                    payload.plan_id,
                    None,
                    None,
                    &format!("[loop] run failed: {reason}"),
                )
                .await
            {
                tracing::warn!(%err, "could not append plan output");
            }
        }
        Err(if retryable {
            HandlerError::retry(reason)
        } else {
            HandlerError::fatal(reason)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bare_rebase_message_asks_the_runner_to_rebase() {
        assert!(is_rebase_request("/rebase"));
        assert!(is_rebase_request("  /REBASE\n"));
        assert!(!is_rebase_request("please /rebase onto main"));
        assert!(!is_rebase_request("rebase"));
    }

    #[test]
    fn headers_are_conventional_and_short() {
        assert_eq!(
            header("feat", "Create hello.txt."),
            "feat: create hello.txt"
        );
        assert_eq!(header("chore", ""), "chore: update");
        assert_eq!(header("fix", &"x".repeat(300)).chars().count(), MAX_HEADER);
        assert_eq!(commit_type(Some("Implementation")), "feat");
        assert_eq!(commit_type(None), "chore");
    }

    #[test]
    fn the_branch_takes_the_effective_prefix() {
        let id = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";
        assert_eq!(
            branch_for(None, "Add the Loop!", id, "ot/"),
            "ot/add-the-loop-9be2c046"
        );
        assert_eq!(
            branch_for(None, "Add the Loop!", id, ""),
            "add-the-loop-9be2c046"
        );
        assert_eq!(
            branch_for(None, "Add the Loop!", id, "team/ot/"),
            "team/ot/add-the-loop-9be2c046"
        );
        assert_eq!(branch_for(None, "!!!", id, "ot/"), "ot/plan-9be2c046");
        assert_eq!(
            branch_for(Some(" feature/x "), "Add", id, "ot/"),
            "feature/x"
        );
        assert_eq!(branch_for(Some(""), "Add", id, ""), "add-9be2c046");
    }

    #[test]
    fn only_a_conventional_header_is_kept_from_a_generator() {
        for good in [
            "feat: add it",
            "fix(loop): mend it",
            "feat(textgen)!: break it",
        ] {
            assert!(conventional(good), "{good}");
        }
        for bad in [
            "Add it",
            "Feat: add it",
            "feat(): add it",
            "feat(a b): add it",
            "feat: ",
            "feat:add it",
        ] {
            assert!(!conventional(bad), "{bad}");
        }
    }
}
