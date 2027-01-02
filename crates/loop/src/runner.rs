//! The headless plan run: the `plan_run` job's handler.
//!
//! ```text
//! start ── worktree (create or reuse) ── hooks ──┐
//!                                                 ▼
//!   ┌──────────────────────── boundary: lease? cancel requested? ── yes ──▶ settle CANCELLED
//!   │                                 │ no
//!   │                     next task (IN_PROGRESS first, then PENDING/QUEUED, by sort order)
//!   │                                 │ none left ──▶ stamp the run as finishing ──▶ fetch the base branch, rebase onto
//!   │                                 │      its tip (new run base; a failed fetch carries on and says so in the PR body;
//!   │                                 │      a conflict ──▶ abort, BLOCKED "Rebase onto <base> conflicted", FAILED, no push)
//!   │                                 │      ──▶ squash ── final gate (finalValidationCommands on
//!   │                                 │      the squashed head) ── forge PR ──▶ settle COMPLETED
//!   │                                 │      gate red ──▶ fix turn ── commit ── squash again ── gate
//!   │                                 │      again, at most twice (the last task's agent session)
//!   │                                 │      still red, or the fix turn could not fix it ──▶ BLOCKED
//!   │                                 │      "Final validation failed" task, plan BLOCKED, the PR
//!   │                                 │      opens as a draft
//!   │                                 │ first task of an attempt ──▶ worktree.json `setup`, then
//!   │                                 │      setupCommands (either red: FAILED)
//!   │                                 ▼
//!   │   review comments sent? ──▶ the turn below answers them, its commit carrying `Review-Id`
//!   │   resumed? already committed ──▶ COMPLETED │ else stash the interrupted attempt
//!   │   IN_PROGRESS (the plan too, at the run's first task) ── session ── claim messages ── agent turn ── validate ── commit
//!   │        │ a `/rebase` message ──▶ fetch, rebase onto the base branch's tip, new run base
//!   │        │                         (a conflict aborts it; the task goes on from the old base)
//!   │        │ a turn (a fix turn too) replies `BLOCKED: <reason>` ──▶ no validate, no commit: stash,
//!   │        │      task and plan BLOCKED, no later task ──▶ what is committed goes through squash,
//!   │        │      final gate and a draft PR as above ──▶ settle FAILED (with no PR when nothing is)
//!   │        │ validation red ──▶ one fix turn (same agent session) ──▶ re-validate
//!   │        │ agent error / validation red twice / commit refused twice ──▶ stash, BLOCKED,
//!   │        │                                                         settle FAILED
//!   │        │ usage limit ──▶ stash, back to PENDING, settle FAILED (the plan stays IN_PROGRESS)
//!   │        │ cancel requested mid-turn ──▶ agent killed, stash, back to PENDING, settle CANCELLED
//!   │        │ a turn (a fix turn too) outlives `turnTimeoutMinutes` ──▶ agent killed, BLOCKED
//!   │        │      naming the limit, settle FAILED (the review gate's wait is outside the turn)
//!   │        │ the run's known cost has reached `maxRunCostUsd` before a turn ──▶ the turn is not
//!   │        │      started, BLOCKED naming the ceiling and the spend, settle FAILED
//!   │        │ a run that settles CANCELLED or FAILED with the plan still IN_PROGRESS puts it back
//!   │        │ to PENDING; one that stops before its first task leaves the plan's status as it was
//!   │        │ committed, and the plan's `reviewEachTask` is on ──▶ the review gate: the task stays
//!   │        │ IN_PROGRESS and the run waits until the user approves it (COMPLETED), sends comments
//!   │        │ (worked as above) or cancels
//!   └──── COMPLETED (summary = the agent's final answer)
//! ```
//!
//! Every check runs the lists the attempt started with (`Inner::start_commands`): a task that edits
//! `.openthrottle/ot-loop.json` never runs its edit. The pull request reports the change, and a
//! changed final list also adds a `BLOCKED` review task and blocks the plan, keeping the PR a draft.
//!
//! Safe to re-run after a crash or a lost lease: completed tasks are skipped, a task whose commit
//! landed is completed without redoing it, and an interrupted task restarts from a clean tree.

use ot_trace::Ending;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tracing::Instrument as _;
use tracing::field::Empty;

use ot_agents::browser_grant::BrowserGrant;
use ot_agents::mcp::{BROWSER_MCP_NAME, McpContext, PreparedMcp, run_browser_system_prompt};
use ot_agents::process::Input;
use ot_agents::{
    AccountResolver, AgentDriver, AgentEvent, Drivers, HostEnv, Outcome, PermissionDecision,
    PermissionMode, RunRequest, Session, child_env,
};
use ot_jobs::{Handler, HandlerError, Job};
use ot_store::domain::{
    ArtifactKind, AttemptEnding, CheckoutId, CheckoutKind, ContextSource, DriverCapabilities,
    McpToolsets, NEEDS_REVIEW_TAG, NewArtifact, NewCheckout, NewTask, NewTaskAttempt, NewTaskTurn,
    OpenTaskReview, Patch, Plan, PlanPatch, PlanRun, Repository, RepositoryId, RunId, RunStatus,
    SessionId, Task, TaskAttemptFinish, TaskAttemptKind, TaskCaveats, TaskCheckOutcome, TaskDraft,
    TaskId, TaskPatch, TaskReviewId, TaskReviewState, TaskTurnKind, TurnCheck, TurnTokens,
    UnixMillis, WorkStatus, WorktreeCommandKind, WorktreeSettings, parse_commit_footers,
    unhideable_skills_warning,
};
use ot_store::{Refusal, Store, StoreError};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::availability::{
    AssumeBrowser, AssumeGranted, AssumeRoom, BrowserCheck, DiskCheck, DriverCheck,
    PermissionCheck, RegistryCheck, screen_recording_refusal,
};
use crate::browser_sites::{BrowserSitesError, LoopBrowserSites, loop_browser_sites};
use crate::caveat_report;
use crate::caveats;
use crate::commands::{
    FILE_APPROVAL_PLACE, ListChange, ResolveError, ResolvedCommands, ResolvedVerify, list_changes,
    resolve_loop_commands, resolve_loop_file,
};
use crate::config::{CommandList, RunConfig, configured_driver};
use crate::context::{
    ContextMedia, PromptContext, VisualRenderer, clear_context_files, resolve_context,
};
use crate::forge::{ForgeError, ForgeRegistry, PullRequestRequest, PullRequestState};
use crate::gate::GateLog;
use crate::guard::{self, RefusalWatch, TurnGuard};
use crate::hooks::{self, HookConfig, LOOP_ID_ENV, RUN_ID_ENV, SOCKET_ENV, shell_quote};
use crate::output::{self, Lines, PlanOutput};
use crate::pr_body::{self, BodyTask};
use crate::prompt::{
    PromptInput, PromptVerify, build_prompt, commit_fix_prompt, final_fix_prompt,
    rebase_conflict_prompt, tail, validation_fix_prompt,
};
use crate::race::{
    self, CandidateResult, DiffSize, Finish, RaceCandidate, RaceConfig, Tiebreak, Validation,
    Verdict, run_race,
};
use crate::reaper;
use crate::routing;
use crate::screenshots::{self, CopyError, SCREENSHOT_DIR_ENV};
use crate::share;
use crate::summary;
use crate::task_usage::{self, AttemptSlot};
use crate::timing::{self, Stage, Timings};
use crate::unshipped::{
    OpenPullRequestBranch, UnshippedBranch, UnshippedError, free_branch, newest_unshipped,
    open_pull_request_branch, pushed_branch, spent_pull_request,
};
use crate::worktree::{self, Committed, Workspace};
use crate::{PLAN_RUN, PlanRunPayload, RunOverrides, STUB_DRIVER, StubPlanRunner};
use ot_git::browser_config::CONFIG_PATH as BROWSER_CONFIG_PATH;
use ot_git::commit_conventions::{self, CommitConventions, CommitStyle, ConfigCommand};
use ot_git::custom_worktree::{self, ListDecision, ListKind};
use ot_git::loop_config::{self, CONFIG_PATH, LoopFile};
use ot_git::project_config::read_worktree_defaults;
use ot_git::{Git, GitError, HookCheck, check_commit_msg, resolves, slug};
use ot_store::domain::blocked_reply;
use ot_textgen::{PullRequestText, TextContext, TextGen, TextKind};

/// The longest task summary kept.
const MAX_SUMMARY: usize = 4000;

/// Adds one turn's reply to the replies before it: the task turn's as it is, a fix turn's under
/// its label. An empty reply adds nothing.
fn add_reply(earlier: Option<String>, label: Option<&str>, reply: Option<&str>) -> Option<String> {
    let reply = reply.map(str::trim).filter(|r| !r.is_empty());
    let Some(reply) = reply else { return earlier };
    let part = match label {
        Some(label) => format!("{label}: {reply}"),
        None => reply.to_owned(),
    };
    Some(match earlier {
        Some(earlier) => format!("{earlier}\n\n{part}"),
        None => part,
    })
}

/// The task's summary: the replies of its earlier turns and the last turn's.
fn final_reply(
    earlier: Option<String>,
    label: Option<&str>,
    reply: Option<String>,
) -> Option<String> {
    if label.is_none() {
        return reply;
    }
    add_reply(earlier, label, reply.as_deref())
}
/// The longest commit header.
const MAX_HEADER: usize = 100;
/// How much of a failed validation's output goes to the plan output.
const VALIDATION_TAIL: usize = 40;
/// The exit code a command that outlived its timeout is reported with (as `timeout(1)` does).
const TIMEOUT_EXIT: i32 = 124;
/// How many fix turns a red final gate gets before the plan is blocked.
const FINAL_FIX_ATTEMPTS: u32 = 2;
/// The title of the task a red final validation adds.
/// What [`Inner::refresh_for_finish`] did.
enum FinishRefresh {
    /// Went on; the note, when the fetch failed, goes in the pull request body. `rebased` says
    /// the branch was moved onto a newer base.
    Went { note: Option<String>, rebased: bool },
    /// The rebase conflicted and was aborted.
    Conflicted { base: String, output: String },
}

/// Whether the run goes on after [`Inner::setup_after_rebase`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterRebase {
    GoOn,
    /// The run was asked to cancel while the setup list ran.
    Cancelled,
}

/// What [`Inner::commit_fix`] made of a final gate's fix turn.
enum FixCommit {
    /// The fix is committed on the branch.
    Committed,
    /// The turn left nothing to commit; it may still have changed ignored files.
    NothingToCommit,
    /// The agent rebased, or the commit or its message was refused: the plan is blocked.
    Unusable,
}

const FINAL_FAILED_TITLE: &str = "Final validation failed";
/// The `BLOCKED` task added when a run's branch changes the final validation commands: the gate
/// that passed it is the old one, so a person reviews the new one before the pull request is
/// marked ready.
const FINAL_CHANGED_TITLE: &str = "Review the changed final validation commands";
/// The `BLOCKED` task added when the commit-msg hook refuses the squash message every time.
const SQUASH_REFUSED_TITLE: &str = "Squash commit message refused";
/// How many corrected messages the generator is asked for after a commit-msg hook refuses one.
const SQUASH_MESSAGE_RETRIES: usize = 2;
/// The placeholder per-task commands may use for the commit the task started from.
const TASK_START_SHA: &str = "{taskStartSha}";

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
    /// Where the checkouts new worktrees are cloned from live (the `fast_clone` setting); `None`
    /// makes every worktree with a normal checkout.
    pub worktree_caches: Option<PathBuf>,
    /// Register `ot hook` in each run's worktree; `None` registers nothing.
    pub hooks: Option<HookConfig>,
    /// The stub runner's pause per task.
    pub stub_step: Duration,
    /// How often a running agent turn checks whether a cancel was requested (and beats the
    /// run's heartbeat).
    pub cancel_poll: Duration,
    /// How long one minute of `turnTimeoutMinutes` is: a minute, but tests shrink it so a turn
    /// limit is reached in milliseconds.
    pub turn_minute: Duration,
    /// Where the MCP servers' secrets come from (OT plan c95247a4).
    pub mcp: McpContext,
    /// Writes the branch name, the squash commit's message and the pull request (plan 01a23a7f);
    /// disabled, or failing, keeps the text derived from the plan.
    pub textgen: TextGen,
    /// The machine's cores, which running loops split between them (see `share`). Defaults to the
    /// available parallelism; tests set it so the share does not depend on the machine.
    pub cores: usize,
    /// Where each run's screenshots are copied, one folder per run: `<data dir>/runs`, as
    /// `ledger.recordArtifact` copies them. Defaults to `runs` beside `worktrees_root`.
    pub runs_folder: PathBuf,
}

impl RunnerConfig {
    /// Defaults for everything but where worktrees go.
    #[must_use]
    pub fn new(worktrees_root: PathBuf) -> Self {
        Self {
            worktree_defaults: WorktreeSettings::built_in(worktrees_root.to_string_lossy()),
            runs_folder: worktrees_root.with_file_name(screenshots::RUNS_FOLDER),
            worktrees_root,
            git: "git".into(),
            worktree_caches: None,
            hooks: None,
            stub_step: Duration::from_secs(1),
            cancel_poll: Duration::from_secs(1),
            turn_minute: Duration::from_secs(60),
            mcp: McpContext::default(),
            textgen: TextGen::disabled(),
            cores: std::thread::available_parallelism().map_or(1, usize::from),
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
    /// Whether there is disk space to start a task (the daemon's host notices).
    disk: Arc<dyn DiskCheck>,
    /// Whether there is a browser to give a run whose repository asks for one.
    browser: Arc<dyn BrowserCheck>,
    /// Whether otd holds Screen Recording, asked only for a plan with a screenshot task left or
    /// a repository with approved verify commands.
    permissions: Arc<dyn PermissionCheck>,
    /// Which account a task session bills, resolved in the background as it begins.
    accounts: AccountResolver,
    forges: Arc<ForgeRegistry>,
    stub: StubPlanRunner,
    git: Git,
    /// Draws a visual design to a PNG for the agent; `None` leaves the agent the HTML.
    visual_renderer: Option<Arc<dyn VisualRenderer>>,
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

impl From<UnshippedError> for Stop {
    fn from(err: UnshippedError) -> Self {
        match err {
            UnshippedError::Store(err) => err.into(),
            UnshippedError::Git(err) => err.into(),
            UnshippedError::Forge {
                source: ForgeError::Cancelled,
                ..
            } => Self::LeaseLost,
            err @ UnshippedError::Forge { .. } => Self::Fail(err.to_string()),
        }
    }
}

/// How a task ended.
enum TaskEnd {
    Completed,
    /// Its turn or its wait at the review gate is over and the task is not: the loop looks again
    /// at what comes next.
    Open,
    /// `BLOCKED`: the run stops and settles `FAILED` with this reason.
    Blocked(String),
    /// `BLOCKED` too, but the agent reported it (see [`blocked_reply`]) rather than the runner
    /// deciding it: no later task is worked, but what is committed still ships as a draft.
    ReportedBlocked(ReportedBlock),
    /// Put back to `PENDING` (a usage limit): the run stops and settles `FAILED`.
    Paused(String),
    /// A cancel was requested mid-turn: the task is back to `PENDING` and the run settles
    /// `CANCELLED`.
    Cancelled,
}

/// A task its agent reported blocked: the run works no later task, ships what is committed as a
/// draft pull request and settles `FAILED`.
struct ReportedBlock {
    task_id: TaskId,
    title: String,
    /// Why, in one line.
    reason: String,
}

/// The block an earlier attempt of a run stopped on before it settled (see
/// [`ReportedBlock::interrupted`]).
enum Interrupted {
    /// The agent reported it: this attempt ships what is committed, as that one was doing.
    Reported(ReportedBlock),
    /// The runner decided it (a failed turn, a red check its fix turns did not mend): this
    /// attempt settles `FAILED` with this reason, as that one was about to, and ships nothing.
    Decided(String),
}

impl ReportedBlock {
    /// The block an earlier attempt of `run` stopped on and was interrupted before settling, if
    /// any: without it this attempt would work the tasks after it. The plan is still `BLOCKED`
    /// (a run that works a task marks it `IN_PROGRESS`), as is a task that changed since the run
    /// was created; one blocked by an earlier run did not. The task's summary says who blocked
    /// it: an agent's keeps its `BLOCKED:` marker
    /// ([`ot_store::domain::BlockedReply::marked_summary`]), the runner's never has one.
    fn interrupted(run: &PlanRun, plan: &Plan, tasks: &[Task]) -> Option<Interrupted> {
        if run.attempts <= 1 || plan.status != WorkStatus::Blocked {
            return None;
        }
        let task = tasks.iter().find(|t| {
            t.status == WorkStatus::Blocked
                && t.updated_at >= run.created_at
                && t.title != FINAL_FAILED_TITLE
        })?;
        let summary = task.summary.as_deref().unwrap_or_default();
        Some(match blocked_reply(summary) {
            Some(_) => Interrupted::Reported(Self::of(task)),
            None => Interrupted::Decided(format!(
                "task {} blocked: {}",
                task.id,
                reason_line(summary)
            )),
        })
    }

    /// The plan's first `BLOCKED` task, whenever it was blocked: a plan that still has one is not
    /// done, however little a run left to ship.
    fn first(tasks: &[Task]) -> Option<Self> {
        tasks
            .iter()
            .find(|t| t.status == WorkStatus::Blocked)
            .map(Self::of)
    }

    fn of(task: &Task) -> Self {
        let summary = task.summary.as_deref().unwrap_or_default();
        Self {
            task_id: task.id,
            title: task.title.clone(),
            reason: blocked_reply(summary).map_or_else(|| reason_line(summary), |b| b.reason),
        }
    }

    /// The reason the run settles with; `also` is what else went wrong while shipping.
    fn run_reason(&self, also: Option<&str>) -> String {
        let reason = format!("task {} blocked: {}", self.task_id, self.reason);
        match also {
            Some(also) => format!("{reason}; {also}"),
            None => reason,
        }
    }

    /// What the pull request says of it. `root` is the worktree, whose paths are made relative.
    fn notice(&self, root: &Path) -> String {
        format!(
            "**Blocked:** the agent could not do the task \"{}\": {}\n\nThe run stopped there. \
             This pull request has only what was committed before it.",
            self.title.trim(),
            summary::relativize(&self.reason, root)
        )
    }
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

/// The error of a turn whose CLI exited without reporting anything.
const NO_RESULT: &str = "the agent ended without a result";

/// One agent turn's result.
struct Turn {
    outcome: Outcome,
    result: Option<String>,
    session_id: Option<String>,
    /// The model the CLI reported when the session started, if it said.
    model: Option<String>,
    /// The run was asked to cancel while the agent worked; the agent was killed.
    cancelled: bool,
    /// The turn outlived the run's [`crate::config::TurnLimit`]; the agent was killed and the
    /// outcome is an error naming the limit.
    timed_out: bool,
    /// A run limit ended the turn (`timed_out`) or kept it from starting (the run's cost
    /// ceiling): the reason its task is blocked.
    limit: Option<String>,
    /// The turn's cost: the CLI's session total at the result acted on, when it reports one.
    cost_usd: Option<f64>,
    /// The CLI's turn count and token usage at that result, when it reports them.
    turns: Option<u32>,
    tokens: Option<TurnTokens>,
    /// The turn's `task_turns` row, once written.
    record: Option<i64>,
}

/// The agent of the last task this attempt worked: a red final gate's fix turns go to it, and
/// their commits carry its footers. It matters most when that task skipped its own validation
/// (`validation.skipBeforeFinal`), but every red gate gets the fix turns.
#[derive(Clone)]
struct LastWorked {
    task: Task,
    /// The agent session of the task's last turn, resumed for the fix turns; `None` starts one.
    session_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

/// Everything one run's steps share.
struct Ctx<'a> {
    run: PlanRun,
    plan: Plan,
    config: RunConfig,
    /// The repository the plan works in, whose setting and approvals the loop commands use.
    repository: RepositoryId,
    driver: Arc<dyn AgentDriver>,
    ws: Workspace,
    out: PlanOutput,
    cancel: &'a CancellationToken,
    /// Set once the run (or an earlier attempt of it) has started a task: only then does a stop
    /// put the plan's status back, and only then is the plan marked `IN_PROGRESS`.
    started: &'a AtomicBool,
    /// The run's MCP servers and the env vars their secrets travel in, resolved once per run.
    mcp: PreparedMcp,
    /// The signed-in browser, when the attempt has it. Dropped with the context, which ends the
    /// browser's access.
    browser: Option<RunBrowser>,
    /// The skills the run's driver hides, by name (OT plan 01a23a7f); empty for a driver that
    /// cannot hide them.
    hidden_skills: Vec<String>,
    /// The plan's project context, resolved before the attempt's first task and given to every
    /// task's prompt; `None` until then.
    context: Option<Vec<PromptContext>>,
    /// What the start asked beyond the run's row (the loop queue's effort, base and draft).
    overrides: RunOverrides,
    /// How long each stage took, for the plan output.
    timings: Timings,
    /// Set as each task completes; `None` while this attempt has worked none.
    last_worked: Option<LastWorked>,
    /// The agent session of each task this attempt worked: the turn that answers the task's review
    /// resumes it.
    sessions: HashMap<TaskId, String>,
    /// Every agent session this attempt's turns ran in, whose driver folders go with the attempt.
    session_folders: SessionFolders,
    /// The share of cores last announced in the plan output (0: none), so a line is written only
    /// when it changes.
    announced_share: AtomicUsize,
    /// What the run's checks found, saved on the run as it goes and at settle (OT plan 01a26736).
    gate: GateLog,
    /// The repository's approved verify commands (plan 01a26879); `None` when it has none, and
    /// then no task gets a screenshot folder.
    verify: Option<RunVerify>,
    /// The repository's commit style, detected once when the worktree was ready.
    conventions: Arc<CommitConventions>,
    /// The task attempt in hand, for its `task_attempts` row (plan 01a28f12).
    attempt: AttemptSlot,
    /// A race candidate's context: its index and driver, for its turns' rows.
    candidate: Option<(u32, String)>,
}

/// A run's approved verify commands, and whether its agents are offered them.
#[derive(Clone, Debug)]
struct RunVerify {
    list: ResolvedVerify,
    /// Whether otd holds Screen Recording. Without it the turns are not allowed the commands (and
    /// the prompt does not offer them); each task still gets its folder, and what lands there is
    /// recorded.
    granted: bool,
}

impl RunVerify {
    /// The commands as the prompt offers them: `None` without the grant.
    fn offered(verify: Option<&Self>) -> Option<PromptVerify<'_>> {
        verify
            .filter(|verify| verify.granted)
            .map(|verify| PromptVerify {
                commands: &verify.list.commands,
                about: &verify.list.about,
            })
    }

    /// The allow rules a turn of `driver` gets: the commands, when they are offered and the driver
    /// takes rules.
    fn allowed_commands(verify: Option<&Self>, driver: &dyn AgentDriver) -> Vec<String> {
        verify
            .filter(|verify| verify.granted && driver.capabilities().allowed_commands)
            .map(|verify| verify.list.allowed_patterns())
            .unwrap_or_default()
    }
}

/// What a task's screenshot folder held, for its one plan-output line.
#[derive(Debug, Default)]
struct TaskShots {
    /// The names recorded, in order.
    recorded: std::collections::BTreeSet<String>,
    /// The names skipped once already, so a file left there is reported once.
    skipped: std::collections::BTreeSet<String>,
}

impl TaskShots {
    /// The task's one line on its screenshots: how many and their names.
    fn summary_line(&self) -> String {
        match self.recorded.len() {
            0 => "[loop] screenshots: none recorded from the task's screenshot folder".to_owned(),
            count => format!(
                "[loop] screenshots: {count} recorded ({})",
                self.recorded
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

/// The agent sessions of one attempt. Dropped with the attempt, it has the driver remove what it
/// keeps for each ([`AgentDriver::forget_session`]: a Hermes home with its copy of the keys, a
/// Cline thread's transcripts): no later attempt resumes them, as [`Ctx::sessions`] starts empty.
struct SessionFolders {
    driver: Arc<dyn AgentDriver>,
    ids: std::sync::Mutex<Vec<String>>,
}

impl SessionFolders {
    fn new(driver: Arc<dyn AgentDriver>) -> Self {
        Self {
            driver,
            ids: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Note the session `session` runs in: the id OT gave a new one, or the one it resumes.
    fn note(&self, session: &Session) {
        let id = match session {
            Session::New(id) | Session::Fork { new: id, .. } => id.to_string(),
            Session::Resume(id) => id.clone(),
        };
        let mut ids = self
            .ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
}

impl Drop for SessionFolders {
    fn drop(&mut self) {
        let ids = std::mem::take(
            self.ids
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for id in ids {
            if let Err(err) = self.driver.forget_session(&id) {
                tracing::warn!(driver = self.driver.id(), session = %id, %err, "could not remove a run's session folder");
            }
        }
    }
}

/// An attempt's hold on the signed-in browser.
struct RunBrowser {
    /// What each of its turns is told: that it has the browser, and for which sites.
    prompt: String,
    /// The hosts it is held to, as recorded on the run.
    sites: Vec<String>,
    /// The browser server serves the attempt only while this lives.
    _grant: BrowserGrant,
}

/// How a command list ended.
enum ListEnd {
    Passed,
    /// A command failed; the reason names it and carries the output tail.
    Failed(String),
    /// The run was asked to cancel while a command ran; the command was killed.
    Cancelled,
}

/// The output line that says which of the built-in `ot-mcp`'s toolsets a run's agents get, and
/// how a plan adds more (plan 01a28f12).
fn toolsets_line(toolsets: McpToolsets) -> String {
    let on: Vec<&str> = toolsets.on().map(|set| set.name()).collect();
    if on.is_empty() {
        "[mcp] OpenThrottle tools: the core set only (--toolsets none); a plan adds sets with \
         run.mcpToolsets in its run config"
            .to_owned()
    } else {
        format!(
            "[mcp] OpenThrottle tools: the core set and {} (--toolsets {toolsets}, from \
             run.mcpToolsets)",
            on.join(", ")
        )
    }
}

fn plan_status(status: WorkStatus) -> PlanPatch {
    PlanPatch {
        status: Some(status),
        ..PlanPatch::default()
    }
}

/// Put a plan the run left `IN_PROGRESS` back to `PENDING`; any other status stays.
async fn park_plan(store: &Store, plan_id: ot_store::domain::PlanId) -> Result<(), StoreError> {
    if let Some(plan) = store.get_plan(plan_id).await?
        && plan.status == WorkStatus::InProgress
    {
        store
            .update_plan(plan_id, plan_status(WorkStatus::Pending))
            .await?;
    }
    Ok(())
}

fn summary_patch(status: WorkStatus, summary: &str) -> TaskPatch {
    let mut patch = TaskPatch::status(status);
    patch.summary = Patch::Set(cut(summary.trim(), MAX_SUMMARY));
    patch
}

/// A blocked task's summary: what `reason` says of the failure, with its links made relative to
/// the worktree `root`, then `note` (which names the worktree on purpose), within
/// [`MAX_SUMMARY`]. The plan output keeps the whole failure; this keeps the part that names it.
fn blocked_summary(reason: &str, root: &Path, note: &str) -> String {
    let reason = summary::relativize(reason, root);
    let room = MAX_SUMMARY.saturating_sub(note.chars().count());
    format!("{}{note}", summary::excerpt(&reason, room))
}

/// The one line a blocked task or run gives as its reason: the first line of `reason`, then the
/// tests nextest reports failed in it, so the reason names what broke.
fn reason_line(reason: &str) -> String {
    let first = reason.lines().next().unwrap_or(reason);
    let failed = summary::failing_tests(reason);
    match failed.as_slice() {
        [] => first.to_owned(),
        [one] => format!("{first} ({one})"),
        [one, two] => format!("{first} ({one}, {two})"),
        [one, two, rest @ ..] => format!("{first} ({one}, {two} and {} more)", rest.len()),
    }
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The pull request's section on a branch that changes the loop's own lists (`changed` from
/// [`Inner::changed_lists`]), or `None` when it changes none. `held` says the plan was blocked
/// for the final list.
fn list_change_notice(changed: &Result<Vec<ListChange>, String>, held: bool) -> Option<String> {
    let mut text = String::from("## Loop commands changed\n\n");
    match changed {
        Ok(changes) if changes.is_empty() => return None,
        Ok(changes) => {
            text.push_str(&format!(
                "This pull request changes the commands in `{CONFIG_PATH}`. This run did not use \
                 the new ones: every check ran the commands approved when it started. After it \
                 merges, update the primary checkout and approve the new commands on \
                 {FILE_APPROVAL_PLACE}. Until then, new loop runs on this repository are \
                 refused at start.\n"
            ));
            if held {
                text.push_str(
                    "\n**The final gate changed.** The gate that passed this pull request is the \
                     old one, so the plan is blocked and this pull request stays a draft until a \
                     person has reviewed the new `finalValidation` commands.\n",
                );
            }
            for change in changes {
                let block = |lines: &[String]| {
                    if lines.is_empty() {
                        "(none)".to_owned()
                    } else {
                        format!("```text\n{}\n```", lines.join("\n"))
                    }
                };
                text.push_str(&format!(
                    "\n### `{}`\n\nBefore:\n\n{}\n\nAfter:\n\n{}\n",
                    change.key,
                    block(&change.before),
                    block(&change.after)
                ));
            }
        }
        Err(why) => text.push_str(&format!(
            "This pull request leaves `{CONFIG_PATH}` unreadable ({why}). After it merges, every \
             loop run on this repository fails at start, so the plan is blocked and this pull \
             request stays a draft until a person has looked.\n"
        )),
    }
    Some(text.trim_end().to_owned())
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The conventional-commit type a task or plan category maps to; `None` when it maps to none.
fn category_type(category: &str) -> Option<&'static str> {
    match category.trim().to_ascii_lowercase().as_str() {
        "implementation" | "feature" | "feat" => Some("feat"),
        "fix" | "bug" | "bugfix" => Some("fix"),
        "documentation" | "docs" => Some("docs"),
        "test" | "testing" | "tests" => Some("test"),
        "refactor" | "refactoring" => Some("refactor"),
        "chore" => Some("chore"),
        _ => None,
    }
}

/// The conventional-commit type for a task category.
fn commit_type(category: Option<&str>) -> &'static str {
    category.and_then(category_type).unwrap_or("chore")
}

/// The type of a run's squash commit and pull request title (OT plan 01a26736): the plan's
/// category when it maps to one, otherwise the roll-up of the task commits' types (`feat`, then
/// `fix`, then the first found, else `chore`). Never the text generator's.
fn run_type<'a>(plan: &Plan, commits: &'a [worktree::Commit]) -> &'a str {
    if let Some(kind) = category_type(&plan.category) {
        return kind;
    }
    let kinds: Vec<&str> = commits
        .iter()
        .filter(|c| c.subject.contains(':'))
        .map(|c| header_type(&c.subject))
        .collect();
    ["feat", "fix"]
        .into_iter()
        .find(|k| kinds.contains(k))
        .or_else(|| kinds.first().copied())
        .unwrap_or("chore")
}

/// The subject of a conventional `header` (`feat(x): add y` is `add y`); the whole line when it
/// has no type.
fn header_subject(header: &str) -> &str {
    let line = header.lines().next().unwrap_or_default().trim();
    match line.split_once(':') {
        Some((kind, subject)) if !kind.trim().is_empty() && !kind.contains(' ') => subject.trim(),
        _ => line,
    }
}

/// The scope of a conventional `header` (`feat(loop): add y` is `loop`); `None` when it has none.
fn header_scope(header: &str) -> Option<&str> {
    let (kind, _) = header.trim().split_once(':')?;
    if kind.contains(' ') {
        return None;
    }
    let (_, scope) = kind.split_once('(')?;
    let scope = scope.trim_end_matches('!').strip_suffix(')')?.trim();
    (!scope.is_empty() && !scope.contains(' ')).then_some(scope)
}

/// The conventional-commit type of `header` (`feat(loop)!: …` is `feat`); `chore` when it has
/// none.
fn header_type(header: &str) -> &str {
    header
        .split_once(':')
        .map(|(kind, _)| {
            kind.split('(')
                .next()
                .unwrap_or(kind)
                .trim_end_matches('!')
                .trim()
        })
        .filter(|kind| !kind.is_empty() && !kind.contains(' '))
        .unwrap_or("chore")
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

/// Why a task is blocked when the commit-msg hook refused its message after every corrected try.
fn commit_message_blocked(output: &str) -> String {
    format!(
        "the commit-msg hook refused the commit's message, even after the corrected tries:\n{}",
        tail(output, 20)
    )
}

/// What a generator is told when asked to correct a message the commit-msg hook refused.
fn refusal_details(refused: &str, output: &str) -> String {
    format!(
        "\n\nThe commit message below was refused by the repository's commit-msg hook. \
         Write a corrected message that breaks none of the rules the hook reports: if it \
         asks for a scope, give one in the header as `type(scope): subject`, and if the \
         header is too long, shorten it.\n\nRefused message:\n{}\n\nHook output:\n{}",
        refused.trim(),
        tail(output, 20)
    )
}

/// A generated header line in the repository's style: the type is the runner's `kind`, but a
/// scope the generator wrote after a refusal is kept (the hook may demand one).
fn restyled_header(conv: &CommitConventions, kind: &str, first: &str, keep_scope: bool) -> String {
    let subject = header_subject(first);
    match (
        conv.style,
        keep_scope.then(|| header_scope(first)).flatten(),
    ) {
        (CommitStyle::FreeForm, _) => styled_header(conv, kind, first, &[]),
        (CommitStyle::Conventional, Some(scope)) => header(&format!("{kind}({scope})"), subject),
        (CommitStyle::Conventional, None) => styled_header(conv, kind, subject, &[]),
    }
}

/// A header in the repository's style (OT plan 01a2801b). Conventional with no rules is exactly
/// [`header`]; with rules it gains the scope they require and respects `header-max-length`,
/// cutting the subject and never the scope. Free-form has no type: the subject alone, capitalised
/// when most of the repository's recent subjects are.
fn styled_header(conv: &CommitConventions, kind: &str, subject: &str, paths: &[String]) -> String {
    let line = subject
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('.');
    let max = conv.max_header().map_or(MAX_HEADER, |m| m.min(MAX_HEADER));
    match conv.style {
        CommitStyle::FreeForm => {
            let mut chars = line.chars();
            let text: String = match chars.next() {
                Some(first) if conv.capitalises() => first.to_uppercase().chain(chars).collect(),
                Some(first) => std::iter::once(first).chain(chars).collect(),
                None => "Update".to_owned(),
            };
            cut(&text, max)
        }
        CommitStyle::Conventional => {
            let scope = conv.scope(paths);
            if scope.is_none() && conv.max_header().is_none() {
                return header(kind, subject);
            }
            let prefix = match scope {
                Some(scope) => format!("{kind}({scope}): "),
                None => format!("{kind}: "),
            };
            let mut chars = line.chars();
            let text: String = chars
                .next()
                .map(|first| first.to_lowercase().chain(chars).collect())
                .unwrap_or_else(|| "update".to_owned());
            let room = max.saturating_sub(prefix.chars().count());
            format!("{prefix}{}", cut(&text, room).trim_end())
        }
    }
}

/// A task's commit message: header plus the `Plan-Id:` / `Task-Id:` footers.
fn task_message(plan: &Plan, task: &Task, conv: &CommitConventions, paths: &[String]) -> String {
    format!(
        "{}\n\nPlan-Id: {}\nTask-Id: {}\n",
        styled_header(
            conv,
            commit_type(task.category.as_deref()),
            &task.title,
            paths
        ),
        plan.id,
        task.id
    )
}

/// The message of a commit that answers round `round` of a task's review. Its type is the one the
/// task's first commit took (the task's category, else the plan's), so a review never turns a
/// `docs` or `chore` plan's squash into a `fix:`.
fn review_message(
    plan: &Plan,
    task: &Task,
    round: TaskReviewId,
    conv: &CommitConventions,
    paths: &[String],
) -> String {
    let category = task.category.as_deref().unwrap_or(&plan.category);
    format!(
        "{}\n\nPlan-Id: {}\nTask-Id: {}\nReview-Id: {round}\n",
        styled_header(
            conv,
            commit_type(Some(category)),
            &format!("address review of {}", task.title.trim_start()),
            paths
        ),
        plan.id,
        task.id
    )
}

/// The squash commit's message: a header for the plan, the task commits' subjects, and every
/// footer they carried.
fn squash_message(plan: &Plan, commits: &[worktree::Commit], conv: &CommitConventions) -> String {
    let mut message = styled_header(conv, run_type(plan, commits), &plan.title, &[]);
    message.push_str("\n\n");
    for commit in commits {
        message.push_str(&format!("- {}\n", commit.subject));
    }
    message.push_str(&squash_footers(plan, commits));
    wrap_body(&message)
}

/// `message` with every body line longer than [`MAX_HEADER`] characters wrapped at spaces, so a
/// repository's commit lint (apex's `cargo xtask lint-commit` allows 100 per line) does not refuse
/// it. A bullet's continuation lines are indented under its text. The header is left as it is, and
/// so is a line holding a URL, which commit lints exempt, and a single word too long to break.
fn wrap_body(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for (number, line) in message.lines().enumerate() {
        if number == 0 || line.chars().count() <= MAX_HEADER || line.contains("://") {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let text = line.trim_start();
        let lead = line.get(..line.len() - text.len()).unwrap_or_default();
        let marker = ["- ", "* "]
            .into_iter()
            .find(|marker| text.starts_with(marker))
            .unwrap_or_default();
        let hang = format!("{lead}{}", " ".repeat(marker.len()));
        let mut current = format!("{lead}{marker}");
        let words = text
            .get(marker.len()..)
            .unwrap_or_default()
            .split_whitespace();
        for (index, word) in words.enumerate() {
            if index > 0 && current.chars().count() + 1 + word.chars().count() > MAX_HEADER {
                out.push_str(&current);
                out.push('\n');
                current.clone_from(&hang);
            } else if index > 0 {
                current.push(' ');
            }
            current.push_str(word);
        }
        out.push_str(&current);
        out.push('\n');
    }
    out
}

/// The squash commit's footers: every `Plan-Id:` and `Task-Id:` the branch's own commits
/// ([`Workspace::commits`]) carried, other plans' included, after a blank line.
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

/// What the plan is about, for a generator: its title, and its description cut to size.
fn plan_context(plan: &Plan) -> TextContext {
    TextContext::new(plan.title.clone()).with_details(plan.description.clone().unwrap_or_default())
}

/// The most characters of a plan's description sent along with the work it led to: enough for the
/// why, without crowding out what landed.
const MAX_PLAN_CONTEXT: usize = 2_000;

/// What a generator is told of finished work: `landed` (what the commits say) first, since the
/// generator cuts long details from the end, then the plan's description cut short.
fn finished_work(plan: &Plan, landed: String) -> String {
    match plan.description.as_deref().map(str::trim) {
        Some(description) if !description.is_empty() => {
            let context: String = description.chars().take(MAX_PLAN_CONTEXT).collect();
            format!(
                "{landed}\n\nPlan context (what was asked for before the work was done):\n{context}"
            )
        }
        _ => landed,
    }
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

/// The tree of the commit `rev` names in `dir`.
async fn tree_of(
    git: &Git,
    dir: &Path,
    rev: &str,
    cancel: &CancellationToken,
) -> Result<String, GitError> {
    let object = format!("{rev}^{{tree}}");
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
        let git = Git::new(config.git.clone()).with_worktree_caches(config.worktree_caches.clone());
        let accounts = AccountResolver::drivers(drivers.clone());
        let availability = Arc::new(RegistryCheck(drivers.clone()));
        Self {
            inner: Arc::new(Inner {
                store,
                config,
                drivers,
                availability,
                browser: Arc::new(AssumeBrowser),
                disk: Arc::new(AssumeRoom),
                permissions: Arc::new(AssumeGranted),
                accounts,
                forges,
                stub,
                git,
                visual_renderer: None,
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

    /// Ask `check` for disk space before the run's worktree and before each task it starts (the
    /// daemon asks its host readings; the default assumes there is room).
    #[must_use]
    pub fn with_disk_check(mut self, check: Arc<dyn DiskCheck>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.disk = check;
        }
        self
    }

    /// Draw the visual designs of a run's context to PNGs for its agents with `renderer`.
    #[must_use]
    pub fn with_visual_renderer(mut self, renderer: Arc<dyn VisualRenderer>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.visual_renderer = Some(renderer);
        }
        self
    }

    /// Ask `check` whether a browser is installed before giving a run one (the daemon asks its
    /// browser host; the default assumes there is).
    #[must_use]
    pub fn with_browser_check(mut self, check: Arc<dyn BrowserCheck>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.browser = check;
        }
        self
    }
}

impl PlanRunner {
    /// Ask `check` whether otd holds Screen Recording before a run whose remaining tasks need a
    /// screenshot (the daemon asks `ot-permissions`; the default assumes it does).
    #[must_use]
    pub fn with_permission_check(mut self, check: Arc<dyn PermissionCheck>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.permissions = check;
        }
        self
    }
}

impl PlanRunner {
    /// Why a run of `plan_id` started now would be refused at its claim for its reused worktree
    /// (`branch` is the branch the start names, if any), read only. `None` when it would not be, or when the check cannot tell.
    pub async fn worktree_refusal(
        &self,
        plan_id: ot_store::domain::PlanId,
        branch: Option<&str>,
    ) -> Option<String> {
        let inner = &self.inner;
        let plan = inner.store.get_plan(plan_id).await.ok().flatten()?;
        inner
            .worktree_refusal(&plan, branch, &CancellationToken::new())
            .await
            .ok()
            .flatten()
    }

    /// Why a run of `plan_id` on `driver` (`None`: the plan's own) started now would be refused
    /// at its claim for its repository's browser sites, read only. `None` when it would not be,
    /// or when the check cannot tell.
    pub async fn browser_refusal(
        &self,
        plan_id: ot_store::domain::PlanId,
        driver: Option<&str>,
    ) -> Option<(RepositoryId, String)> {
        let inner = &self.inner;
        let plan = inner.store.get_plan(plan_id).await.ok().flatten()?;
        let driver = driver
            .map(str::to_owned)
            .or_else(|| configured_driver(plan.run_config.as_ref()));
        // The stub driver never reaches the claim's check.
        if driver.as_deref() == Some(STUB_DRIVER) {
            return None;
        }
        let (repository, _) = inner.repository(&plan).await.ok()?;
        match inner.browser_sites(repository.id).await {
            Err(Stop::Fail(reason)) => Some((repository.id, reason)),
            _ => None,
        }
    }

    /// Why a run of `plan_id` on `driver` (`None`: the plan's own) started now would be refused at
    /// its claim for its agent being switched off there, read only. `None` when it would not be,
    /// or when the check cannot tell.
    pub async fn agent_refusal(
        &self,
        plan_id: ot_store::domain::PlanId,
        driver: Option<&str>,
    ) -> Option<String> {
        let inner = &self.inner;
        let plan = inner.store.get_plan(plan_id).await.ok().flatten()?;
        let driver = driver
            .map(str::to_owned)
            .or_else(|| configured_driver(plan.run_config.as_ref()))
            .unwrap_or_else(|| crate::DEFAULT_DRIVER.to_owned());
        // The stub driver may run a plan that has no repository.
        if driver == STUB_DRIVER {
            return None;
        }
        let (repository, _) = inner.repository(&plan).await.ok()?;
        inner
            .agent_refusal(repository.id, &driver)
            .await
            .ok()
            .flatten()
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
        started: &AtomicBool,
    ) -> Result<(), Stop> {
        let run = self.store.start_run(run_id).await?;
        if run.status.is_settled() {
            return Ok(());
        }
        // A cancel that landed while the run waited for a slot, or as it was claimed: settle it
        // before anything prepares or resets a worktree. The plan is untouched.
        if run.cancel_requested_at.is_some() {
            self.store
                .settle_run(
                    run.id,
                    RunStatus::Cancelled,
                    None,
                    None,
                    None,
                    Some("cancelled before it started"),
                )
                .await?;
            if let Err(err) = self
                .store
                .append_output(
                    plan_id,
                    None,
                    None,
                    "[loop] cancel requested before the run started; not starting",
                )
                .await
            {
                tracing::warn!(%err, "could not append plan output");
            }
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
        // With no tasks the loop below would go straight to `finish` and report the plan done.
        // Checked at the claim, so tasks added while the run waited for a slot count.
        if self.store.list_tasks(plan.id).await?.is_empty() {
            return Err(Stop::Fail(
                "the plan has no tasks to work on: add tasks, then run it again".to_owned(),
            ));
        }
        // Before the worktree: a screenshot task cannot finish without Screen Recording, so a run
        // that lacks it fails now instead of after the work. The plan's status is left alone.
        if self
            .store
            .list_tasks(plan.id)
            .await?
            .iter()
            .any(|task| !task.status.is_resolved() && task.needs_screenshot())
            && !self.permissions.screen_recording_granted().await
        {
            return Err(Stop::Fail(screen_recording_refusal()));
        }
        // A worktree and its build need disk too.
        if let Some(why) = self.disk.refusal().await {
            return Err(Stop::Fail(why));
        }
        // An agent switched off for the plan's project or repository gets no worktree either.
        let target = self.repository(&plan).await?.0.id;
        if let Some(why) = self.agent_refusal(target, &run.driver).await? {
            return Err(Stop::Fail(why));
        }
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
        // The run's own worktree decides which commands it uses (a branch may bring its own),
        // so this waits for it; it comes before anything touches the plan's status, so a refusal
        // leaves the plan as it was.
        let repository = self.repository(&plan).await?.0.id;
        let commands = self
            .start_commands(repository, &config, &ws, &out, cancel)
            .await?;
        // Asked only for a repository with verify commands. A run that reached here without the
        // grant has no screenshot task (that refused it above), so it goes on, without offering
        // the commands.
        let verify = match commands.approved_verify().cloned() {
            Some(list) => Some(RunVerify {
                granted: self.permissions.screen_recording_granted().await,
                list,
            }),
            None => None,
        };
        let worktree_setup = self.worktree_setup(repository, &ws.path).await?;
        // Read once per attempt, from the primary checkout: nothing a task writes in the
        // worktree changes what this attempt may open.
        let browser_sites = self.browser_sites(repository).await?;
        config.setup = commands.setup.command_list();
        config.validation = commands.validation.command_list();
        config.final_validation = commands.final_validation.command_list();
        config.skip_validation_before_final = commands.skip_validation_before_final;
        config.turn_limit = commands.turn_limit;
        config.cost_ceiling = commands.cost_ceiling;
        // The plan is marked `IN_PROGRESS` when the run starts its first task (`work_task`), so a
        // run that stops before that leaves the plan's status as it was. A resumed attempt of a
        // run that worked tasks before finds the plan already `IN_PROGRESS`.
        if run.attempts > 1 && plan.status == WorkStatus::InProgress {
            started.store(true, Ordering::Release);
        }
        for line in commands.describe() {
            out.line(None, &line).await;
        }
        out.line(None, &config.turn_limit.describe()).await;
        if let Some(ceiling) = config.cost_ceiling {
            out.line(None, &ceiling.describe()).await;
        }
        if let Some(verify) = &verify {
            out.line(
                None,
                &format!(
                    "[loop] verify commands from {CONFIG_PATH}: {}; each task's screenshots \
                     go in {SCREENSHOT_DIR_ENV} and are recorded on it",
                    verify.list.commands.join(", ")
                ),
            )
            .await;
            if !verify.granted {
                out.line(
                    None,
                    "[loop] Screen Recording is not granted to otd, so the agent is not offered \
                     the verify commands",
                )
                .await;
            }
        }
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
        // What the guard covers on this driver, before any turn (plan 01a28f12, D4): a driver
        // that enforces nothing still runs, and says so here.
        let guard_line = if config.guard {
            TurnGuard::new(
                driver.as_ref(),
                &ws.path,
                None,
                vec![ws.primary.clone()],
                self.config
                    .hooks
                    .as_ref()
                    .map(|hooks| hooks.ot_bin.as_path()),
            )
            .notice(driver.as_ref(), &run.driver)
        } else {
            guard::OFF_NOTICE.to_owned()
        };
        out.line(None, &guard_line).await;
        let (mcp, browser) = self
            .mcp(
                &run,
                &plan,
                &driver.capabilities(),
                browser_sites,
                config.mcp_toolsets,
                &out,
            )
            .await?;
        let hidden_skills = self
            .hidden_skills(&run, &plan, &driver.capabilities(), &out)
            .await?;
        let session_folders = SessionFolders::new(Arc::clone(&driver));
        let run_gate = run.gate.clone();
        let conventions = Arc::new(
            commit_conventions::collect(
                &self.git,
                &ws.path,
                Some(&ws.primary),
                &ws.base,
                &ConfigCommand::default(),
                cancel,
            )
            .await,
        );
        let mut ctx = Ctx {
            run,
            plan,
            config,
            repository,
            driver,
            ws,
            out,
            cancel,
            started,
            mcp,
            browser,
            hidden_skills,
            context: None,
            overrides,
            timings: Timings::start(),
            last_worked: None,
            sessions: HashMap::new(),
            session_folders,
            announced_share: AtomicUsize::new(0),
            gate: GateLog::new(run_gate),
            verify,
            conventions,
            attempt: AttemptSlot::default(),
            candidate: None,
        };
        // Once per attempt of the run, before the first task it works: a resumed attempt or a
        // reused worktree may have lost its setup or hold a stale one, and a command that is
        // already satisfied is cheap to run again. An attempt with no task left skips it. The
        // worktree's own setup comes first, since the loop's commands may need what it makes.
        let loop_setup = Some(ctx.config.setup.clone()).filter(|list| !list.commands.is_empty());
        let mut setups: Vec<(Stage, CommandList)> = [
            (Stage::WorktreeSetup, worktree_setup),
            (Stage::Setup, loop_setup),
        ]
        .into_iter()
        .filter_map(|(stage, list)| Some((stage, list?)))
        .collect();
        let tasks = self.store.list_tasks(ctx.plan.id).await?;
        match ReportedBlock::interrupted(&ctx.run, &ctx.plan, &tasks) {
            Some(Interrupted::Reported(block)) => return self.finish_blocked(&ctx, &block).await,
            Some(Interrupted::Decided(reason)) => {
                self.settle(&ctx, RunStatus::Failed, None, None, &reason)
                    .await?;
                return Ok(());
            }
            None => {}
        }
        if ctx.run.attempts <= 1 {
            self.reopen_blocked(&ctx, &tasks).await?;
        }
        loop {
            if self.at_boundary(&ctx).await? {
                return Ok(());
            }
            // One read per iteration, never carried to the next: a task added mid-turn is seen.
            let next = self.store.next_task(ctx.plan.id).await?.task;
            let Some(task) = next else {
                // From here a task's review can no longer be sent. One sent just before reopened
                // its task, which is worked first.
                if self.store.begin_run_finishing(ctx.run.id).await? {
                    break;
                }
                continue;
            };
            if let Some(why) = self.disk.refusal().await {
                return Err(Stop::Fail(why));
            }
            for (stage, list) in std::mem::take(&mut setups) {
                ctx.out
                    .line(None, &format!("[loop] {}", stage.names().0))
                    .await;
                match self.run_list(&ctx, &list, stage, None, None).await? {
                    ListEnd::Passed => {}
                    ListEnd::Failed(failure) => return Err(Stop::Fail(failure)),
                    ListEnd::Cancelled => {
                        self.cancel_run(&ctx).await?;
                        return Ok(());
                    }
                }
            }
            match self.work_task(&mut ctx, &task).await? {
                TaskEnd::Completed | TaskEnd::Open => {}
                TaskEnd::ReportedBlocked(block) => {
                    self.store
                        .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
                        .await?;
                    return self.finish_blocked(&ctx, &block).await;
                }
                TaskEnd::Blocked(reason) => {
                    self.store
                        .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
                        .await?;
                    self.settle(&ctx, RunStatus::Failed, None, None, &reason)
                        .await?;
                    return Ok(());
                }
                TaskEnd::Paused(reason) => {
                    // Resumable: the plan stays `IN_PROGRESS`.
                    self.settle_run_only(&ctx, RunStatus::Failed, None, None, &reason)
                        .await?;
                    return Ok(());
                }
                TaskEnd::Cancelled => {
                    self.cancel_run(&ctx).await?;
                    return Ok(());
                }
            }
        }
        self.finish(&ctx, None).await
    }

    /// A new run of a plan offers each task an earlier run left `BLOCKED` again: it goes back to
    /// `PENDING`, so `next_task` offers it before the tasks after it, and a task blocked again
    /// stops the run there (plan 01a26736, `## Decisions`). Without this the run skipped it,
    /// worked the later tasks and could settle `COMPLETED`. A "Final validation failed" task
    /// stays: the final gate decides that one, and the agent has no turn for it.
    async fn reopen_blocked(&self, ctx: &Ctx<'_>, tasks: &[Task]) -> Result<(), Stop> {
        for task in tasks
            .iter()
            .filter(|t| t.status == WorkStatus::Blocked && t.title != FINAL_FAILED_TITLE)
        {
            self.store
                .update_task(task.id, TaskPatch::status(WorkStatus::Pending))
                .await?;
            ctx.out
                .line(
                    Some(task.id),
                    &format!(
                        "[loop] \"{}\" was blocked: offering it again",
                        task.title.trim()
                    ),
                )
                .await;
        }
        Ok(())
    }

    /// What `repository`'s `.openthrottle/browser.json` lets a run open now. A list the user has
    /// not approved, or a file that cannot be used, refuses the run; so this is never
    /// [`LoopBrowserSites::Unapproved`].
    async fn browser_sites(&self, repository: RepositoryId) -> Result<LoopBrowserSites, Stop> {
        match loop_browser_sites(&self.store, repository).await {
            Ok(LoopBrowserSites::Unapproved { sites, .. }) => Err(Stop::Fail(format!(
                "the sites in {BROWSER_CONFIG_PATH} ({}) have not been approved: review and \
                 approve them on the repository's page in the app, then start the run again",
                sites.join(", ")
            ))),
            Ok(sites) => Ok(sites),
            Err(BrowserSitesError::File(why)) => Err(Stop::Fail(why)),
            Err(BrowserSitesError::Store(err)) => Err(Stop::Store(err)),
        }
    }

    /// The lists the run uses now: the plan's own, the repository's setting and approvals, and the
    /// file as `worktree` holds it.
    async fn resolve_commands(
        store: &Store,
        repository: RepositoryId,
        plan: &RunConfig,
        worktree: &Path,
    ) -> Result<ResolvedCommands, Stop> {
        resolve_loop_commands(store, repository, plan, worktree)
            .await
            .map_err(|err| match err {
                ResolveError::File(why) => Stop::Fail(why),
                ResolveError::Store(err) => Stop::Store(err),
            })
    }

    /// The `setup` list of `worktree`'s own `.openthrottle/worktree.json`, `None` when it has
    /// none. Refused when the user has not approved exactly these commands for `repository`, or
    /// when the file cannot be read.
    async fn worktree_setup(
        &self,
        repository: RepositoryId,
        worktree: &Path,
    ) -> Result<Option<CommandList>, Stop> {
        let approved = self
            .store
            .worktree_command_approved_hash(repository, WorktreeCommandKind::WorktreeSetup)
            .await?;
        let file = custom_worktree::read_config(worktree);
        match custom_worktree::decide_list(&file, ListKind::Setup, approved.as_deref()) {
            ListDecision::Absent => Ok(None),
            ListDecision::Malformed { why } => Err(Stop::Fail(why)),
            ListDecision::Unapproved { .. } => Err(Stop::Fail(format!(
                "the setup list in {} has not been approved: review and approve it under \
                 Worktree commands in the app's settings before the next run",
                custom_worktree::CONFIG_PATH
            ))),
            ListDecision::Approved { commands, timeout } => {
                Ok(Some(CommandList { commands, timeout }))
            }
        }
    }

    /// Run the worktree's own `setup` list again once the loop's rebase moved the branch, since
    /// the files it generates may be stale on the new tree. The list is read from the rebased
    /// tree and runs only when approved as it reads there; a worktree without one is skipped.
    /// One that is not approved, cannot be read or fails is reported and the run goes on: the
    /// final gate decides. What it leaves uncommitted is stashed, as before a task, so it never
    /// reaches the squash. `task_id` tags the output.
    async fn setup_after_rebase(
        &self,
        ctx: &Ctx<'_>,
        task_id: Option<TaskId>,
    ) -> Result<AfterRebase, Stop> {
        let problem = match self.worktree_setup(ctx.repository, &ctx.ws.path).await {
            Ok(None) => return Ok(AfterRebase::GoOn),
            Ok(Some(list)) => {
                ctx.out
                    .line(task_id, "[loop] worktree setup again, after the rebase")
                    .await;
                let end = self
                    .run_list(ctx, &list, Stage::WorktreeSetup, task_id, None)
                    .await?;
                match end {
                    ListEnd::Passed => None,
                    ListEnd::Failed(failure) => Some(failure),
                    ListEnd::Cancelled => return Ok(AfterRebase::Cancelled),
                }
            }
            Err(Stop::Fail(why)) => Some(why),
            Err(stop) => return Err(stop),
        };
        if let Some(why) = problem {
            ctx.out
                .line(
                    task_id,
                    &format!(
                        "[loop] the worktree setup did not pass after the rebase; going on \
                         without it: {}",
                        reason_line(&why)
                    ),
                )
                .await;
        }
        self.park(ctx, &ctx.ws, "worktree setup leftover").await?;
        Ok(AfterRebase::GoOn)
    }

    /// The lists a run uses from its start to its end, resolved when an attempt starts. A task
    /// that edits the file never changes them: the pull request reports the edit, and it takes
    /// effect once merged and approved. The worktree's file decides when every list in it is
    /// approved. Otherwise, the file at the run's base commit decides when that one is: the
    /// worktree may already hold an earlier attempt's (or an earlier run's) edit. When neither is
    /// approved, the run is refused with the worktree's reason, so a list nobody approved never
    /// runs.
    async fn start_commands(
        &self,
        repository: RepositoryId,
        config: &RunConfig,
        ws: &Workspace,
        out: &PlanOutput,
        cancel: &CancellationToken,
    ) -> Result<ResolvedCommands, Stop> {
        let commands = Self::resolve_commands(&self.store, repository, config, &ws.path).await?;
        let Some(reason) = commands.refusal() else {
            return Ok(commands);
        };
        let Some(Ok(file)) = self.file_at(&ws.path, &ws.base_sha, cancel).await else {
            return Err(Stop::Fail(reason));
        };
        let base = match resolve_loop_file(&self.store, repository, config, file).await {
            Ok(base) if base.refusal().is_none() => base,
            Ok(_) | Err(ResolveError::File(_)) => return Err(Stop::Fail(reason)),
            Err(ResolveError::Store(err)) => return Err(Stop::Store(err)),
        };
        let at = short(&ws.base_sha);
        out.line(
            None,
            &format!(
                "[loop] this branch's {CONFIG_PATH} is not approved, so the run uses the \
                 approved one at {at}; the pull request reports the difference"
            ),
        )
        .await;
        Ok(base)
    }

    /// The loop file as `commit` holds it: `None` when git cannot read the commit, `Some(Err)`
    /// for a file that does not parse, and an empty file when it has none.
    async fn file_at(
        &self,
        worktree: &Path,
        commit: &str,
        cancel: &CancellationToken,
    ) -> Option<Result<LoopFile, String>> {
        let spec = format!("{commit}:{CONFIG_PATH}");
        let tree = self
            .git
            .output(
                worktree,
                &["cat-file", "-e", &format!("{commit}^{{tree}}")],
                cancel,
            )
            .await
            .ok()?;
        if !tree.success {
            return None;
        }
        let shown = self
            .git
            .output(worktree, &["show", &spec], cancel)
            .await
            .ok()?;
        if !shown.success {
            // The commit reads, so the file is not in it.
            return Some(Ok(LoopFile::default()));
        }
        Some(loop_config::parse(&shown.stdout))
    }

    /// What the branch changes in the loop file's lists, from the run's base to `head`. `Err`
    /// is a file that no longer parses at `head`; nothing is reported when git cannot read a
    /// side or the base's file does not parse (the pull request's diff still shows it).
    async fn changed_lists(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        head: &str,
    ) -> Result<Vec<ListChange>, String> {
        let before = self.file_at(&ws.path, &ws.base_sha, ctx.cancel).await;
        let after = self.file_at(&ws.path, head, ctx.cancel).await;
        match (before, after) {
            (Some(Ok(before)), Some(Ok(after))) => Ok(list_changes(&before, &after)),
            (Some(Ok(_)), Some(Err(why))) => Err(why),
            _ => Ok(Vec::new()),
        }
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
            self.cancel_run(ctx).await?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Settle the run `CANCELLED` after a cancel request.
    async fn cancel_run(&self, ctx: &Ctx<'_>) -> Result<(), StoreError> {
        ctx.out
            .line(None, "[loop] cancel requested; stopping")
            .await;
        self.settle(ctx, RunStatus::Cancelled, None, None, "cancelled")
            .await
    }

    /// Settle the run. A run that started a task and ends `CANCELLED` or `FAILED` with the plan
    /// still `IN_PROGRESS` puts the plan back to `PENDING` (completed tasks kept); a status the
    /// run set on purpose (`BLOCKED`, `COMPLETED`) stays. The plan goes back first: whoever waits
    /// for the run to settle then reads the plan's final status, never the one it is leaving.
    async fn settle(
        &self,
        ctx: &Ctx<'_>,
        status: RunStatus,
        head_sha: Option<&str>,
        pr: Option<(i64, Option<&str>)>,
        reason: &str,
    ) -> Result<(), StoreError> {
        if ctx.started.load(Ordering::Acquire)
            && matches!(status, RunStatus::Cancelled | RunStatus::Failed)
        {
            park_plan(&self.store, ctx.plan.id).await?;
        }
        self.settle_run_only(ctx, status, head_sha, pr, reason)
            .await
    }

    /// Save the run's gate record as it is now.
    async fn save_gate(&self, ctx: &Ctx<'_>) -> Result<(), StoreError> {
        self.store
            .set_run_gate(ctx.run.id, &ctx.gate.snapshot())
            .await
    }

    /// Record how a task's validation ended, and save the record so a later attempt keeps it.
    async fn record_task_check(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        outcome: TaskCheckOutcome,
        commands: Vec<String>,
    ) -> Result<(), StoreError> {
        ctx.gate.task(task.id, &task.title, outcome, commands);
        ctx.attempt.set_check(outcome);
        self.save_gate(ctx).await
    }

    /// [`Self::settle`] without touching the plan's status.
    async fn settle_run_only(
        &self,
        ctx: &Ctx<'_>,
        status: RunStatus,
        head_sha: Option<&str>,
        pr: Option<(i64, Option<&str>)>,
        reason: &str,
    ) -> Result<(), StoreError> {
        // The design files are for the run's agents: gone before the worktree is handed back.
        let worktree = ctx.ws.path.clone();
        let _ = tokio::task::spawn_blocking(move || clear_context_files(&worktree)).await;
        ctx.out.line(None, &ctx.timings.summary_line()).await;
        ctx.gate.set_head(head_sha);
        self.save_gate(ctx).await?;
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
        recorded: Option<&str>,
        repository: &Repository,
        branch: &str,
    ) -> Result<Vec<PathBuf>, Stop> {
        let mut found: Vec<PathBuf> = recorded.iter().map(PathBuf::from).collect();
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

    /// What `loop.start` asks before it queues a run of `plan`: the read-only part of the
    /// claim-time worktree check ([`Workspace::standing`]). `Some(message)` when the worktree
    /// the run would reuse (on `branch`, else the plan's unshipped branch, else the plan's own
    /// branch name) has uncommitted changes and its branch is off the base, which the claim would
    /// refuse with the same message. Nothing is fetched, reset, checked out or generated; the
    /// base is whatever the local refs say. A plan that would get a fresh worktree, a branch name
    /// the text generator picks, or anything the check cannot read is not refused here: the claim
    /// decides those.
    async fn worktree_refusal(
        &self,
        plan: &Plan,
        branch: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, Stop> {
        let config = RunConfig::from_plan(plan.run_config.as_ref())
            .map_err(|err| Stop::Fail(err.to_string()))?;
        let (repository, primary) = self.repository(plan).await?;
        let settings = self
            .store
            .resolve_worktree_settings(
                Some(repository.id),
                read_worktree_defaults(&primary),
                &self.config.worktree_defaults,
            )
            .await?
            .settings;
        let forge = self
            .forges
            .resolve(&repository, config.remote.as_deref())
            .await
            .map_err(|err| Stop::Fail(err.to_string()))?;
        let default_branch = forge
            .base
            .clone()
            .or_else(|| repository.default_branch.clone())
            .filter(|b| !b.trim().is_empty());
        let base = ot_git::base_ref(
            &self.git,
            &primary,
            default_branch.as_deref(),
            &forge.remote,
            false,
            cancel,
        )
        .await?;
        let mut base_sha = commit_of(&self.git, &primary, &base, cancel).await?;
        let explicit = branch.map(str::trim).filter(|b| !b.is_empty());
        let open_pr = match explicit {
            Some(_) => None,
            None => {
                self.open_pr_branch(plan, None, &forge, &primary, cancel)
                    .await?
            }
        };
        if let Some((_, sha)) = open_pr.as_ref().and_then(|o| o.base()) {
            base_sha = sha;
        }
        let unshipped = match (explicit, &open_pr) {
            (Some(_), _) | (_, Some(_)) => None,
            _ => {
                self.unshipped_branch(
                    plan,
                    None,
                    &primary,
                    &base_sha,
                    default_branch.as_deref(),
                    cancel,
                )
                .await?
            }
        };
        let pushed = match (explicit, &open_pr, &unshipped) {
            (None, None, None) => {
                self.pushed_branch_name(plan, None, &forge, &primary, cancel)
                    .await?
            }
            _ => None,
        };
        let named = explicit
            .or_else(|| open_pr.as_ref().map(|o| o.branch.as_str()))
            .or_else(|| unshipped.as_ref().map(|u| u.branch.as_str()))
            .or(pushed.as_deref());
        // A generated name is not known until the claim asks for it, and a fresh name is a fresh
        // worktree. With no text generator the claim falls back to the plan's own name, which is
        // then the branch to look at.
        if named.is_none()
            && settings.asks_for_branch_name()
            && self.config.textgen.generator().is_some()
        {
            return Ok(None);
        }
        let mut branch = branch_for(
            named,
            &plan.title,
            &plan.id.to_string(),
            &settings.branch_prefix,
        );
        if named.is_none() {
            // The name [`Self::workspace`] would take.
            branch = free_branch(&self.git, &primary, &forge.remote, &branch, cancel).await?;
        }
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
        let recorded = open_pr
            .as_ref()
            .and_then(|o| o.worktree(&primary))
            .or_else(|| unshipped.as_ref().and_then(|u| u.worktree(&primary)));
        let existing = self
            .existing_worktrees(recorded, &repository, &branch)
            .await?;
        let mut reused = None;
        for candidate in existing.iter().chain([&path]) {
            if candidate.is_dir()
                && ot_git::branch_of(&self.git, candidate, cancel)
                    .await
                    .as_deref()
                    == Some(branch.as_str())
            {
                reused = Some(candidate.clone());
                break;
            }
        }
        let Some(path) = reused else {
            return Ok(None);
        };
        let managed_ignored = worktree::managed_ignored(&self.git, &path, cancel).await?;
        let ws = Workspace {
            path,
            branch,
            base,
            base_sha,
            stacked: None,
            primary,
            default_branch,
            forge,
            managed_ignored,
        };
        Ok(match ws.standing(&self.git, cancel).await? {
            worktree::Standing::Refused(why) => Some(why),
            worktree::Standing::OnBase | worktree::Standing::Movable { .. } => None,
        })
    }

    /// The run's worktree: reused when an earlier attempt made it, else created, registered as a
    /// checkout and recorded on the run. Writes the hook settings either way.
    ///
    /// A new branch starts from `stack_on` when given (the loop queue stacking on an earlier
    /// run's branch, which is local and used as it is), else from the repository's base branch.
    ///
    /// The branch is the one the run already names (asked for, or recorded by an earlier
    /// attempt), else the one an earlier run of the plan left unshipped, which is then moved onto
    /// this run's base like any reused branch, else a new one.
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
            .resolve_worktree_settings(
                Some(repository.id),
                read_worktree_defaults(&primary),
                &self.config.worktree_defaults,
            )
            .await?
            .settings;
        let forge = self
            .forges
            .resolve(&repository, config.remote.as_deref())
            .await
            .map_err(|err| Stop::Fail(err.to_string()))?;
        let requested = stack_on.map(str::trim).filter(|b| !b.is_empty());
        let default_branch = forge
            .base
            .clone()
            .or_else(|| repository.default_branch.clone())
            .filter(|b| !b.trim().is_empty());
        let explicit_branch = run.branch.as_deref().is_some_and(|b| !b.trim().is_empty());
        // The plan's open pull request branch comes ahead of any unshipped branch; a branch the
        // run names beats both.
        let open_pr = if explicit_branch {
            None
        } else {
            self.open_pr_branch(plan, Some(run.id), &forge, &primary, cancel)
                .await?
        };
        let (base, base_sha) = match recorded_base(run) {
            // A resumed attempt: the base was fixed when the worktree was first prepared, and
            // is never looked up by name again.
            Some(recorded) => recorded,
            None => match open_pr.as_ref().and_then(|o| o.base()) {
                // The pull request's own base, kept: its commits are pushed.
                Some((base, sha)) => {
                    self.store.set_run_base(run.id, &base, &sha).await?;
                    (base, sha)
                }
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
            },
        };
        let unshipped = if explicit_branch || open_pr.is_some() {
            None
        } else {
            self.unshipped_branch(
                plan,
                Some(run.id),
                &primary,
                &base_sha,
                default_branch.as_deref(),
                cancel,
            )
            .await?
        };
        let pushed = if explicit_branch || open_pr.is_some() || unshipped.is_some() {
            None
        } else {
            self.pushed_branch_name(plan, Some(run.id), &forge, &primary, cancel)
                .await?
        };
        let continued = open_pr
            .as_ref()
            .map(|o| o.branch.clone())
            .or_else(|| unshipped.as_ref().map(|u| u.branch.clone()))
            .or(pushed);
        // Only a new name must be free: a branch the run names (asked for, or recorded by an
        // earlier attempt) and one it continues are used as they are.
        let new_name = !explicit_branch && continued.is_none();
        let mut branch = match continued {
            Some(continued) => continued,
            None => {
                let generated = self.generated_branch(run, plan, &settings).await;
                let fits = match &generated {
                    Some(name) => {
                        ot_git::branch_name_fits(&self.git, &primary, name, cancel).await?
                    }
                    None => false,
                };
                generated
                    .filter(|_| fits)
                    .unwrap_or_else(|| branch_name(run, plan, &settings.branch_prefix))
            }
        };
        if !ot_git::valid_branch(&self.git, &primary, &branch, cancel).await? {
            branch = branch_name(run, plan, &settings.branch_prefix);
        }
        if !ot_git::valid_branch(&self.git, &primary, &branch, cancel).await? {
            return Err(Stop::Fail(format!("{branch:?} is not a valid branch name")));
        }
        if new_name {
            branch = free_branch(&self.git, &primary, &forge.remote, &branch, cancel).await?;
        }
        if requested.is_some_and(|on| on == branch) {
            return Err(Stop::Fail(format!(
                "the run's branch {branch:?} cannot stack on itself"
            )));
        }
        if let Some(open) = &open_pr {
            PlanOutput::new(self.store.clone(), run.plan_id)
                .line(
                    None,
                    &format!(
                        "[loop] continuing branch {branch} of open PR #{} (at {}), from run {}",
                        open.pr_number,
                        open.head_sha.as_deref().map_or("unknown", short),
                        open.run_id
                    ),
                )
                .await;
        }
        if let Some(unshipped) = &unshipped {
            PlanOutput::new(self.store.clone(), run.plan_id)
                .line(
                    None,
                    &format!(
                        "[loop] continuing branch {branch} (at {}), which run {} left unshipped",
                        short(&unshipped.head_sha),
                        unshipped.run_id
                    ),
                )
                .await;
        }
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
        let recorded = run
            .checkout
            .as_deref()
            .or_else(|| open_pr.as_ref().and_then(|o| o.worktree(&primary)))
            .or_else(|| unshipped.as_ref().and_then(|u| u.worktree(&primary)));
        let existing = self
            .existing_worktrees(recorded, &repository, &branch)
            .await?;
        let placement = worktree::Placement {
            primary: &primary,
            path: &path,
            existing: &existing,
            branch: &branch,
            // The recorded commit, not the ref: a stacked-on branch may be gone by a retry.
            base: &base_sha,
            submodules: settings.submodules,
            sparse: match settings.sparse_patterns_path.as_str() {
                "" => ot_git::Sparse::Off,
                file => ot_git::Sparse::File(file),
            },
            fast_clone: settings.fast_clone.then_some(repository.id),
        };
        // The lock covers finding a worktree, taking or creating it and linking it to this run, so
        // two runs starting together never take the same one: the second finds the first's run
        // unsettled on it.
        let locked = ot_git::lock_repository(&primary, cancel).await?;
        if open_pr.is_some() {
            let repaired = worktree::sync_open_branch(
                &self.git,
                &placement,
                run.plan_id,
                &forge.remote,
                cancel,
            )
            .await
            .map_err(|err| Stop::Fail(err.to_string()))?;
            if let Some(repaired) = repaired {
                PlanOutput::new(self.store.clone(), run.plan_id)
                    .line(None, &format!("[loop] {repaired}"))
                    .await;
            }
        }
        let mut notices = Vec::new();
        let (path, created, taken) = match worktree::own(&self.git, &placement, cancel).await? {
            Some(own) => (own, false, None),
            None => match self
                .take_over_slot(run.plan_id, &repository, &forge.remote, placement, cancel)
                .await?
            {
                Some((taken_path, taken, moved)) => (taken_path, false, Some((taken, moved))),
                None => {
                    let made = self.create_worktree(&repository, placement, cancel).await?;
                    notices = made.notices;
                    (made.path, made.created, None)
                }
            },
        };
        let path_text = path.to_string_lossy().into_owned();
        if created || taken.is_some() || run.checkout.as_deref() != Some(path_text.as_str()) {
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
        drop(locked);
        for notice in notices {
            PlanOutput::new(self.store.clone(), run.plan_id)
                .line(None, &format!("[loop] {notice}"))
                .await;
        }
        if let Some((taken, moved)) = taken {
            let line = match moved {
                Moved::Stayed => format!(
                    "[loop] reusing worktree {path_text} (was {}, {}) for {branch}",
                    taken.was, taken.target
                ),
                Moved::From(old) => format!(
                    "[loop] reusing worktree {path_text} (was {} at {}, {}) for {branch}",
                    taken.was,
                    old.display(),
                    taken.target
                ),
                Moved::Failed(why) => format!(
                    "[loop] reusing worktree {path_text} (was {}, {}) for {branch}; it keeps \
                     its folder name: {why}",
                    taken.was, taken.target
                ),
            };
            PlanOutput::new(self.store.clone(), run.plan_id)
                .line(None, &line)
                .await;
        }
        if run.branch.as_deref().map(str::trim) != Some(branch.as_str()) {
            self.store.set_run_branch(run.id, &branch).await?;
        }
        if let Some(hooks) = &self.config.hooks
            && let Err(err) = hooks::write_settings(&path, &hooks.ot_bin, None)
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
        if open_pr.is_some() {
            // Its commits are pushed and the loop pushes without force: never rebased here.
            // `/rebase` moves it onto a newer base.
            return Ok(ws);
        }
        self.align_to_base(run, ws, cancel).await
    }

    /// The plan's open pull request branch ([`open_pull_request_branch`]), if any. A forge that
    /// cannot say fails the run, naming the pull request.
    async fn open_pr_branch(
        &self,
        plan: &Plan,
        current: Option<RunId>,
        forge: &crate::ResolvedForge,
        primary: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<OpenPullRequestBranch>, Stop> {
        open_pull_request_branch(
            &self.store,
            forge.forge.as_ref(),
            primary,
            plan.id,
            current,
            cancel,
        )
        .await
        .map_err(|err| match Stop::from(err) {
            Stop::Fail(why) => {
                Stop::Fail(format!("{why}; retry the run, or name a branch to work on"))
            }
            other => other,
        })
    }

    /// Create the run's worktree: with the repository's approved `create` command when it has
    /// one, else `git worktree add`, as a chat thread does. An unapproved command is noted in the
    /// run's output and the built-in used. The caller holds the repository's lock.
    async fn create_worktree(
        &self,
        repository: &Repository,
        placement: worktree::Placement<'_>,
        cancel: &CancellationToken,
    ) -> Result<ot_git::Prepared, GitError> {
        let config = custom_worktree::read_config(placement.primary);
        let approved = self
            .store
            .worktree_command_approved_hash(repository.id, WorktreeCommandKind::Create)
            .await
            .map_err(|err| GitError::Failed(err.to_string()))?;
        match custom_worktree::decide(
            &config,
            custom_worktree::CommandKind::Create,
            approved.as_deref(),
        ) {
            custom_worktree::Decision::Approved { command } => {
                let runner =
                    custom_worktree::CommandRunner::new(ot_agents::search_path::host_env());
                if let Some(made) =
                    worktree::create_custom(&self.git, &runner, &command, &placement, cancel)
                        .await?
                {
                    return Ok(made);
                }
            }
            custom_worktree::Decision::Unapproved { .. } => {
                tracing::warn!(
                    repository = %repository.name,
                    "the create command in .openthrottle/worktree.json is not approved; used git worktree"
                );
            }
            custom_worktree::Decision::Absent => {}
        }
        worktree::create(&self.git, placement, cancel).await
    }

    /// The branch the plan keeps once a run pushed it ([`pushed_branch`]), if any.
    async fn pushed_branch_name(
        &self,
        plan: &Plan,
        current: Option<RunId>,
        forge: &crate::ResolvedForge,
        primary: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, Stop> {
        pushed_branch(
            &self.store,
            &self.git,
            forge.forge.as_ref(),
            primary,
            &forge.remote,
            plan.id,
            current,
            cancel,
        )
        .await
        .map_err(|err| match Stop::from(err) {
            Stop::Fail(why) => {
                Stop::Fail(format!("{why}; retry the run, or name a branch to work on"))
            }
            other => other,
        })
    }

    /// The branch an earlier run of `plan` left unshipped ([`newest_unshipped`]), if any. Never
    /// the default branch: a run recorded on it left nothing a loop may take over.
    async fn unshipped_branch(
        &self,
        plan: &Plan,
        current: Option<RunId>,
        primary: &Path,
        base_sha: &str,
        default_branch: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<UnshippedBranch>, Stop> {
        let found = newest_unshipped(
            &self.store,
            &self.git,
            plan.id,
            current,
            primary,
            base_sha,
            cancel,
        )
        .await?;
        Ok(found.filter(|u| Some(u.branch.as_str()) != default_branch))
    }

    /// Look for a worktree a finished plan left, to take over for a run of `plan`, which has none
    /// (see [`worktree::take_over`]): a managed worktree of the repository that no unsettled run
    /// and no chat uses, and whose plans are all settled, most recently used first. A worktree
    /// where any other plan with a run in it is `BLOCKED`, `IN_PROGRESS`, `PENDING` or `QUEUED`
    /// is that plan's still: its next run, or a person fixing it, expects its branch there (OT
    /// plan 01a27d90). A plan that is `COMPLETED`, `CANCELED` or `SKIPPED`, or deleted, lets it
    /// go. When none is taken, each worktree left alone for a reason only it has (not one that
    /// is simply in use) is named in a `[loop]` line with why.
    ///
    /// A worktree taken over is moved to the folder a new worktree for the run's branch would
    /// get (see [`worktree::move_to`]), and its checkout row follows it, keeping its id, so the
    /// run, the store and the app all see the new path and nobody takes the folder for the plan
    /// that left it. A move that fails leaves it where it was ([`Moved::Failed`]); the run goes
    /// on there. The caller holds the repository's lock, and links the run to the worktree
    /// before releasing it.
    async fn take_over_slot(
        &self,
        plan: ot_store::domain::PlanId,
        repository: &Repository,
        remote: &str,
        placement: worktree::Placement<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<(PathBuf, worktree::TakenOver, Moved)>, Stop> {
        let cutoff = UnixMillis::now().plus_millis(-reaper::CHAT_UNDO_MILLIS);
        let mut candidates = Vec::new();
        let mut skipped = Vec::new();
        for checkout in self.store.list_checkouts(Some(repository.id)).await? {
            if checkout.kind != CheckoutKind::Worktree
                || !checkout.managed
                || checkout.branch.as_deref() == Some(placement.branch)
            {
                continue;
            }
            let usage = match self.store.checkout_usage(checkout.id, cutoff).await {
                Ok(usage) => usage,
                Err(ot_store::StoreError::NotFound(_)) => continue,
                Err(err) => return Err(err.into()),
            };
            if usage.in_use() {
                continue;
            }
            let unsettled: Vec<String> = self
                .store
                .checkout_unsettled_plans(checkout.id)
                .await?
                .into_iter()
                .filter(|(id, _)| *id != plan)
                .map(|(id, status)| format!("plan {} is {status}", &id.to_string()[..8]))
                .collect();
            if !unsettled.is_empty() {
                skipped.push(format!(
                    "{}: {}, not settled",
                    checkout.path,
                    unsettled.join(", ")
                ));
                continue;
            }
            let used = [
                usage.last_run_at.map(|at| at.0),
                usage.last_turn_at.map(|at| at.0),
                Some(checkout.created_at.0),
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(checkout.created_at.0);
            let pr_head = self
                .store
                .checkout_slot_state(checkout.id)
                .await?
                .pr_head_sha;
            candidates.push((used, checkout.id, checkout.path, pr_head));
        }
        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
        let takeover = worktree::Takeover {
            primary: placement.primary,
            remote,
            branch: placement.branch,
            base_sha: placement.base,
            submodules: placement.submodules,
        };
        let mut fetched = false;
        for (_, id, folder, pr_head) in candidates {
            let candidate = worktree::Candidate {
                path: Path::new(&folder),
                pr_head: pr_head.as_deref(),
            };
            match worktree::take_over(&self.git, candidate, takeover, &mut fetched, cancel).await? {
                Ok(taken) => {
                    let (path, moved) = self
                        .move_taken(id, Path::new(&folder), placement, cancel)
                        .await?;
                    return Ok(Some((path, taken, moved)));
                }
                Err(why) => {
                    tracing::debug!(%folder, %why, "worktree not taken over");
                    skipped.push(format!("{folder}: {why}"));
                }
            }
        }
        if !skipped.is_empty() {
            PlanOutput::new(self.store.clone(), plan)
                .line(
                    None,
                    &format!(
                        "[loop] no idle worktree to take over, so making a new one; left alone:\n{}",
                        skipped
                            .iter()
                            .map(|line| format!("- {line}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                )
                .await;
        }
        Ok(None)
    }

    /// Move the worktree taken over at `from` (checkout `id`) to the run's folder name and point
    /// its checkout row there (see [`Self::take_over_slot`]). Never fails the run over it: a
    /// failed move, or a store that would not take the new path (the folder is moved back
    /// then), leaves it at `from`.
    async fn move_taken(
        &self,
        id: CheckoutId,
        from: &Path,
        placement: worktree::Placement<'_>,
        cancel: &CancellationToken,
    ) -> Result<(PathBuf, Moved), Stop> {
        let to = match worktree::move_to(&self.git, placement.primary, from, placement.path, cancel)
            .await?
        {
            Ok(to) if to == from => return Ok((to, Moved::Stayed)),
            Ok(to) => to,
            Err(why) => {
                tracing::warn!(from = %from.display(), %why, "taken-over worktree not moved");
                return Ok((from.to_path_buf(), Moved::Failed(why)));
            }
        };
        let to_text = to.to_string_lossy().into_owned();
        match self
            .store
            .repoint_checkout(id, &to_text, Some(placement.branch.to_owned()))
            .await
        {
            Ok(_) => Ok((to, Moved::From(from.to_path_buf()))),
            Err(err) => {
                tracing::warn!(%err, to = %to_text, "could not point the checkout at the moved worktree");
                match worktree::move_to(&self.git, placement.primary, &to, from, cancel).await? {
                    Ok(back) if back == from => Ok((
                        back,
                        Moved::Failed(format!(
                            "moved it to {to_text} but the store would not take that path ({err}), so it was moved back"
                        )),
                    )),
                    // Still at the new name: the runner registers it there, and the old row's
                    // folder is gone, which the reaper handles.
                    _ => Ok((to, Moved::From(from.to_path_buf()))),
                }
            }
        }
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
        // Where earlier runs of the plan started this branch: past the merge-base when it was
        // stacked on a branch that has since been squash-merged.
        let forked_at: Vec<String> = self
            .store
            .list_runs(run.plan_id)
            .await?
            .into_iter()
            .filter(|r| r.id != run.id && r.branch.as_deref() == Some(ws.branch.as_str()))
            .filter_map(|r| r.base_sha)
            .collect();
        let (line, ws) = match ws.align(&self.git, &forked_at, cancel).await? {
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

    /// A branch name written by the text generator, as the branch naming setting asks for it (OT
    /// plans f2995bf7, 01a2bf4f). `None` when the run already has a branch (a retry keeps the one
    /// it recorded), the naming is static, or nothing usable was generated in time.
    async fn generated_branch(
        &self,
        run: &PlanRun,
        plan: &Plan,
        settings: &WorktreeSettings,
    ) -> Option<String> {
        if run.branch.as_deref().is_some_and(|b| !b.trim().is_empty()) {
            return None;
        }
        let id = plan.id.to_string();
        let id8 = id.get(..8).unwrap_or(&id);
        self.config
            .textgen
            .branch_name(plan_context(plan), settings, &settings.branch_prefix, id8)
            .await
    }

    /// The squash commit's message from the text generator, with the task commits' footers;
    /// `None` when nothing usable was generated. With a `refusal` (the message a commit-msg hook
    /// refused and what the hook printed) the generator is asked for a corrected one, and a scope
    /// it writes in the header is kept: the type is still the runner's, but a repository whose
    /// lint demands a scope would refuse a header without one.
    async fn generated_squash_message(
        &self,
        plan: &Plan,
        repository: RepositoryId,
        commits: &[worktree::Commit],
        conventions: &CommitConventions,
        refusal: Option<(&str, &str)>,
    ) -> Option<String> {
        let subjects: Vec<String> = commits.iter().map(|c| format!("- {}", c.subject)).collect();
        // The conventions go before the plan's context, which is cut short and which a generator
        // may lose from the end.
        let mut landed = format!("The commits being squashed:\n{}", subjects.join("\n"));
        if let Some(conventions) = conventions.describe() {
            landed.push_str("\n\n");
            landed.push_str(&conventions);
        }
        let mut details = finished_work(plan, landed);
        if let Some((refused, output)) = refusal {
            details.push_str(&refusal_details(refused, output));
        }
        let text = self
            .config
            .textgen
            .generate(
                TextKind::CommitMessage,
                &TextContext::new(plan.title.clone())
                    .with_details(details)
                    .with_instructions(self.project_commit_instructions(repository).await),
            )
            .await?;
        // The type is the runner's (`run_type`); only the generated subject is kept.
        let mut lines = text.trim_start().lines();
        let first = lines.next()?;
        if header_subject(first).is_empty() {
            return None;
        }
        // A generated footer would be wrong; only the commits' own are kept.
        let body: Vec<&str> = lines
            .filter(|line| !line.starts_with("Plan-Id:") && !line.starts_with("Task-Id:"))
            .collect();
        let kind = run_type(plan, commits);
        let header = restyled_header(conventions, kind, first, refusal.is_some());
        let body = body.join("\n");
        let footers = squash_footers(plan, commits);
        Some(wrap_body(&match body.trim() {
            "" => format!("{header}\n{footers}"),
            body => format!("{header}\n\n{body}\n{footers}"),
        }))
    }

    /// The commit and pull request instructions of the project the run's repository follows, as for
    /// a thread there; the text generator falls back to the global ones.
    async fn project_commit_instructions(&self, repository: RepositoryId) -> Option<String> {
        match self.store.repository_commit_instructions(repository).await {
            Ok(instructions) => instructions,
            Err(err) => {
                tracing::warn!(%err, "could not read the project's commit instructions");
                None
            }
        }
    }

    /// A corrected header for a task-level `refused` message, from the generator: `None` with no
    /// generator or nothing usable. The refused message's body and footers are kept as they are.
    async fn corrected_message(
        &self,
        repository: RepositoryId,
        conv: &CommitConventions,
        kind: &str,
        refused: &str,
        output: &str,
    ) -> Option<String> {
        let (first, rest) = refused.split_once('\n').unwrap_or((refused, ""));
        let mut details = String::new();
        if let Some(conventions) = conv.describe() {
            details.push_str(&conventions);
        }
        details.push_str(&refusal_details(refused, output));
        let text = self
            .config
            .textgen
            .generate(
                TextKind::CommitMessage,
                &TextContext::new(first.to_owned())
                    .with_details(details)
                    .with_instructions(self.project_commit_instructions(repository).await),
            )
            .await?;
        let generated = text.trim_start().lines().next()?;
        if header_subject(generated).is_empty() {
            return None;
        }
        let header = restyled_header(conv, kind, generated, true);
        Some(format!("{header}\n{rest}"))
    }

    /// Commit everything in `ws` with `message`, after the repository's commit-msg hook accepted
    /// it (plan 01a2801b, decisions 4-6). A message the hook refuses is rewritten, not the code:
    /// the generator is asked for a corrected one up to [`SQUASH_MESSAGE_RETRIES`] times, or, with
    /// none, the header is rebuilt once from the conventions; the footers stay. One that is still
    /// refused comes back as [`Committed::MessageRefused`]. With the message accepted the commit
    /// runs every hook, and a refusal then is a code problem, [`Committed::Refused`]. A git too
    /// old for `git hook run` judges a refusal by the commit's own output. Never `--no-verify`.
    async fn commit_checked(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        task_id: Option<TaskId>,
        kind: &str,
        message: String,
    ) -> Result<Committed, GitError> {
        let git = &self.git;
        let mut message = message;
        let mut retries = 0;
        let mut rebuilt = false;
        loop {
            let check = check_commit_msg(git, &ws.path, &message, ctx.cancel).await?;
            let unavailable = check == HookCheck::Unavailable;
            let output = match check {
                HookCheck::Refused(output) => output,
                HookCheck::Accepted | HookCheck::Unavailable => {
                    match ws.commit(git, &message, ctx.cancel).await? {
                        Committed::Refused(output)
                            if unavailable && worktree::commit_msg_refused(&output) =>
                        {
                            output
                        }
                        done => return Ok(done),
                    }
                }
            };
            if retries == SQUASH_MESSAGE_RETRIES {
                return Ok(Committed::MessageRefused(output));
            }
            retries += 1;
            let rules = worktree::failed_rules(&output);
            let rule = if rules.is_empty() {
                "unknown".to_owned()
            } else {
                rules.join(", ")
            };
            ctx.out
                .line(
                    task_id,
                    &format!(
                        "[loop] the commit-msg hook refused the commit message ({rule}); \
                         retry {retries} of {SQUASH_MESSAGE_RETRIES}"
                    ),
                )
                .await;
            if let Some(corrected) = self
                .corrected_message(ctx.repository, &ctx.conventions, kind, &message, &output)
                .await
            {
                message = corrected;
                continue;
            }
            // Nobody to ask: one deterministic try, the header rebuilt from the conventions.
            let (first, rest) = message.split_once('\n').unwrap_or((&message, ""));
            let subject = match ctx.conventions.style {
                CommitStyle::FreeForm => first.trim(),
                CommitStyle::Conventional => header_subject(first),
            };
            let rebuilt_message = format!(
                "{}\n{rest}",
                styled_header(&ctx.conventions, kind, subject, &[])
            );
            if rebuilt || rebuilt_message == message {
                return Ok(Committed::MessageRefused(output));
            }
            rebuilt = true;
            message = rebuilt_message;
        }
    }

    /// Squash `commits` with `first`, the run's generated (or else the plan's own) message. A
    /// message the commit-msg hook refuses goes back to the generator with the hook's output, up
    /// to [`SQUASH_MESSAGE_RETRIES`] times, never with `--no-verify`; the one that still fails
    /// comes back as `Err` with the hook's last output. A generated message refused for another
    /// reason (a pre-commit hook) falls back to `derived`, as it always did, and any other
    /// failure is the caller's to settle.
    async fn squash_with_retries(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        commits: &[worktree::Commit],
        first: Option<String>,
        derived: &str,
    ) -> Result<Result<(String, String), String>, Stop> {
        let mut generated = first.is_some();
        let mut message = first.unwrap_or_else(|| derived.to_owned());
        let mut retries = 0;
        loop {
            let check = check_commit_msg(&self.git, &ws.path, &message, ctx.cancel).await?;
            // The hook's own verdict: its refusal is the message's, and its acceptance means a
            // later refusal is another hook's. Only a git without `git hook run` has to guess.
            let output = match check {
                HookCheck::Refused(output) => output,
                known @ (HookCheck::Accepted | HookCheck::Unavailable) => {
                    match ws.squash(&self.git, &message, ctx.cancel).await {
                        Ok(head) => return Ok(Ok((message, head))),
                        Err(err) => {
                            let output = err.to_string();
                            let refused = known == HookCheck::Unavailable
                                && worktree::commit_msg_refused(&output);
                            if !refused {
                                if generated {
                                    tracing::info!(run_id = %ctx.run.id, %err, "the generated squash message was refused");
                                    generated = false;
                                    derived.clone_into(&mut message);
                                    continue;
                                }
                                return Err(err.into());
                            }
                            output
                        }
                    }
                }
            };
            let rules = worktree::failed_rules(&output);
            let rule = if rules.is_empty() {
                "unknown".to_owned()
            } else {
                rules.join(", ")
            };
            if retries == SQUASH_MESSAGE_RETRIES {
                return Ok(Err(output));
            }
            retries += 1;
            tracing::info!(
                run_id = %ctx.run.id,
                retry = retries,
                rule = %rule,
                "the commit-msg hook refused the squash message; asking for a corrected one"
            );
            ctx.out
                .line(
                    None,
                    &format!(
                        "[loop] the commit-msg hook refused the squash message ({rule}); \
                         retry {retries} of {SQUASH_MESSAGE_RETRIES}"
                    ),
                )
                .await;
            match self
                .generated_squash_message(
                    &ctx.plan,
                    ctx.repository,
                    commits,
                    &ctx.conventions,
                    Some((&message, &output)),
                )
                .await
            {
                Some(corrected) => {
                    generated = true;
                    message = corrected;
                }
                // Nobody to ask: the hook's refusal stands.
                None => return Ok(Err(output)),
            }
        }
    }

    /// The squash message was refused by the commit-msg hook after every retry: add a `BLOCKED`
    /// task with the hook's last output, block the plan and settle the run `FAILED`.
    async fn block_on_commit_message(&self, ctx: &Ctx<'_>, output: &str) -> Result<(), Stop> {
        let summary = blocked_summary(
            &format!(
                "the commit-msg hook refused the squash commit's message, even after {SQUASH_MESSAGE_RETRIES} \
                 corrected tries:\n{}",
                tail(output, 20)
            ),
            &ctx.ws.path,
            "",
        );
        let mut task = NewTask::new(ctx.plan.id, SQUASH_REFUSED_TITLE);
        task.description = Some(
            "The commit-msg hook refused the message the runner wrote for the squash commit. \
             The branch is kept as it is, with every task's commit: squash it by hand with a \
             message the hook accepts."
                .to_owned(),
        );
        let created = self
            .store
            .create_tasks(vec![TaskDraft {
                task,
                status: Some(WorkStatus::Blocked),
                summary: Some(summary.clone()),
            }])
            .await?;
        ctx.out
            .line(
                created.first().map(|task| task.id),
                &format!("[loop] {SQUASH_REFUSED_TITLE}; the plan is blocked"),
            )
            .await;
        self.store
            .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
            .await?;
        let reason = format!("{SQUASH_REFUSED_TITLE}: {}", reason_line(&summary));
        self.settle(ctx, RunStatus::Failed, None, None, &reason)
            .await?;
        Ok(())
    }

    /// The pull request's title subject and `## Summary` from the text generator; `None` when
    /// nothing usable was generated. Its input is the plan's title, the subjects of the task
    /// commits in the squash and `diff_stat`, never the plan's description: the description says
    /// what was asked for, which a summary of what landed must not repeat as done (OT plan
    /// 01a26736). The type and every factual section are the runner's.
    async fn generated_pull_request(
        &self,
        plan: &Plan,
        repository: RepositoryId,
        commits: &[worktree::Commit],
        diff_stat: &str,
    ) -> Option<(String, String)> {
        let mut details = String::from("The task commits in the squash:\n");
        for commit in commits {
            details.push_str(&format!("- {}\n", commit.subject.trim()));
        }
        if !diff_stat.trim().is_empty() {
            details.push_str(&format!(
                "\nChanged files (git diff --stat):\n{diff_stat}\n"
            ));
        }
        let text = self
            .config
            .textgen
            .generate(
                TextKind::PullRequest,
                &TextContext::new(plan.title.clone())
                    .with_details(details)
                    .with_instructions(self.project_commit_instructions(repository).await),
            )
            .await?;
        let pr = PullRequestText::split(&text);
        let subject = pr.title.split_once(": ").map(|(_, s)| s.trim())?;
        let summary = pr_body::generated_summary(&pr.body)?;
        (!subject.is_empty()).then(|| (subject.to_owned(), summary))
    }

    /// The MCP servers the run's repository gets (OT plan c95247a4): the global set, plus what
    /// the repository turns on, minus what it turns off. Each server that cannot be set up is
    /// left out with a warning in the run's output; every decision is recorded on the run.
    ///
    /// With approved `browser_sites` the browser server joins them, held to those sites. The run
    /// never waits on it: when it cannot be had, the output says why and the run goes on.
    ///
    /// The built-in `ot-mcp` serves only `toolsets` (plan 01a28f12): the core tools, plus what the
    /// plan's `run.mcpToolsets` adds. The output says which, so a run's tools can be read back.
    async fn mcp(
        &self,
        run: &PlanRun,
        plan: &Plan,
        capabilities: &DriverCapabilities,
        browser_sites: LoopBrowserSites,
        toolsets: McpToolsets,
        out: &PlanOutput,
    ) -> Result<(PreparedMcp, Option<RunBrowser>), Stop> {
        let (repository, _) = self.repository(plan).await?;
        let mut instances = self
            .store
            .resolve_effective_mcp(Some(repository.id))
            .await?;
        let mut offered = None;
        let left_out = match browser_sites {
            // `Self::browser_sites` has already refused an unapproved list.
            LoopBrowserSites::None | LoopBrowserSites::Unapproved { .. } => None,
            LoopBrowserSites::LeftOut { sites } => Some(format!(
                "the global Allowed sites list (Settings › Browser) allows none of the sites in \
                 {BROWSER_CONFIG_PATH} ({})",
                sites.join(", ")
            )),
            LoopBrowserSites::Approved { .. } if !capabilities.mcp => Some(format!(
                "{} cannot take OpenThrottle's MCP servers",
                capabilities.name
            )),
            LoopBrowserSites::Approved { sites } => {
                let granted = self
                    .browser
                    .installed()
                    .then(|| self.config.mcp.browser_instance_for(run.id, sites.clone()))
                    .flatten();
                match granted {
                    Some((instance, grant)) => {
                        // The run's own, held to its sites, never a configured server of the name.
                        instances.retain(|other| other.name.as_str() != BROWSER_MCP_NAME);
                        instances.push(instance);
                        offered = Some((sites, grant));
                        None
                    }
                    None => Some(
                        "there is no browser to offer (is a Chromium-family browser installed?)"
                            .to_owned(),
                    ),
                }
            }
        };
        if let Some(why) = left_out {
            out.line(None, &format!("[loop] browser left out: {why}"))
                .await;
        }
        let prepared = self.config.mcp.prepare_with(&instances, toolsets).await;
        for warning in prepared.warnings() {
            out.line(None, &format!("[mcp] {warning}")).await;
        }
        if instances.iter().any(|instance| instance.builtin) {
            out.line(None, &toolsets_line(toolsets)).await;
        }
        // A server `prepare` skipped has its `[mcp]` warning above.
        let included = prepared
            .resolution
            .included
            .iter()
            .any(|server| server.name.as_str() == BROWSER_MCP_NAME);
        let browser = match offered.filter(|_| included) {
            Some((sites, grant)) => {
                out.line(
                    None,
                    &format!(
                        "[loop] this run has the signed-in browser, for these sites and their \
                         subdomains: {}",
                        sites.join(", ")
                    ),
                )
                .await;
                Some(RunBrowser {
                    prompt: run_browser_system_prompt(&sites),
                    sites,
                    _grant: grant,
                })
            }
            None => None,
        };
        let repository_transports = self
            .store
            .mcp_repository_transport_names(repository.id)
            .await?;
        let browser_sites = browser
            .as_ref()
            .map(|browser| (BROWSER_MCP_NAME, browser.sites.as_slice()));
        self.store
            .record_run_mcp_servers_with_sites(
                run.id,
                &prepared.record(),
                &repository_transports,
                browser_sites,
            )
            .await?;
        Ok((prepared, browser))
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
        let gate = ctx.config.review_each_task;
        // The task's review comes first: a task at the gate, or one whose reviewer sent comments,
        // has a commit and is still not done.
        let round = self.store.open_task_review(task.id).await?;
        if round
            .as_ref()
            .is_some_and(|round| round.state == TaskReviewState::Awaiting)
        {
            self.start_plan(ctx).await?;
            return self.wait_at_gate(ctx, task).await;
        }
        if let Some(round) = &round
            && ctx.ws.has_review_commit(git, round.id, cancel).await?
        {
            ctx.out
                .line(
                    Some(task.id),
                    "[loop] the review was already answered before the run was interrupted",
                )
                .await;
            self.record_landed(ctx, &ctx.ws).await?;
            let reply = "Committed before the run was interrupted.";
            let left = self
                .store
                .answer_task_review(task.id, round.id, ctx.run.id, reply, gate)
                .await?;
            return self.after_turn(ctx, task, left).await;
        }
        if task.status == WorkStatus::InProgress {
            // Left by an interrupted attempt. Commit-then-COMPLETED means a landed commit is
            // finished work: complete it (or take it to the gate) rather than redo it.
            if round.is_none() && ctx.ws.has_task_commit(git, task.id, cancel).await? {
                ctx.out
                    .line(
                        Some(task.id),
                        "[loop] already committed before the run was interrupted; completing it",
                    )
                    .await;
                self.record_landed(ctx, &ctx.ws).await?;
                let summary = task
                    .summary
                    .clone()
                    .unwrap_or_else(|| "Committed before the run was interrupted.".to_owned());
                let summary = cut(summary.trim(), MAX_SUMMARY);
                let left = self
                    .store
                    .finish_task_turn(task.id, ctx.run.id, &summary, gate)
                    .await?;
                return self.after_turn(ctx, task, left).await;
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

        // The tree is clean here, so a file is read as the branch has it. Its text is read once
        // per attempt; the design files are written again for every task, so a design added or
        // changed between tasks is picked up.
        let fresh = self.project_context(ctx).await?;
        ctx.context = Some(match ctx.context.take() {
            None => fresh,
            Some(old) => fresh
                .into_iter()
                .map(|item| {
                    let same = |other: &&PromptContext| {
                        other.kind == item.kind && other.title == item.title && !other.files
                    };
                    match old.iter().find(same) {
                        Some(kept) if !item.files => kept.clone(),
                        _ => item,
                    }
                })
                .collect(),
        });
        ctx.timings.begin_task();
        self.store
            .update_task(task.id, TaskPatch::status(WorkStatus::InProgress))
            .await?;
        self.start_plan(ctx).await?;
        if round.is_none()
            && let Some(race) = ctx.config.race.clone()
            && race.applies_to(&task.id.to_string())
        {
            return self.race_task(ctx, task, &race).await;
        }
        let shots_folder = self.screenshot_folder(ctx, task.id).await;
        let mut shots = TaskShots::default();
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
        let (rebase_requests, mut messages): (Vec<_>, Vec<_>) = self
            .store
            .claim_messages(ctx.plan.id, Some(ctx.run.id), Some(task.id))
            .await?
            .into_iter()
            .partition(|m| is_rebase_request(&m.body));
        // A message is delivered once, and the turn that got this one may have died.
        if let Some(round) = &round
            && !messages.iter().any(|m| Some(m.id) == round.message_id)
            && let Some(id) = round.message_id
            && let Some(message) = self.store.get_message(id).await?
        {
            messages.insert(0, message);
        }
        let done: Vec<Task> = self
            .store
            .list_tasks(ctx.plan.id)
            .await?
            .into_iter()
            .filter(|t| t.status == WorkStatus::Completed)
            .collect();
        // The last task: no other task of the plan is still open after this one.
        let last_task = !self.store.list_tasks(ctx.plan.id).await?.iter().any(|t| {
            t.id != task.id
                && matches!(
                    t.status,
                    WorkStatus::Pending | WorkStatus::Queued | WorkStatus::InProgress
                )
        });
        let final_validation: &[String] = if last_task {
            &ctx.config.final_validation.commands
        } else {
            &[]
        };
        // With the skip on, the per-task list will not run on this task, so the prompt does not
        // promise it.
        let skip_expected = last_task
            && ctx.config.skip_validation_before_final
            && !ctx.config.final_validation.commands.is_empty();
        let validation: &[String] = if skip_expected {
            &[]
        } else {
            &ctx.config.validation.commands
        };
        let prompt = build_prompt(PromptInput {
            plan: &ctx.plan,
            context: ctx.context.as_deref().unwrap_or_default(),
            task,
            done: &done,
            messages: &messages,
            validation,
            final_validation,
            answers_review: round.is_some(),
            verify: RunVerify::offered(ctx.verify.as_ref()),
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
            let rebased = self.rebase_onto_base(ctx, task.id).await?;
            if rebased
                && self.setup_after_rebase(ctx, Some(task.id)).await? == AfterRebase::Cancelled
            {
                return self.cancel_task(ctx, task, session.id).await;
            }
        }

        let start = ctx.ws.head(git, cancel).await?;
        let effort = Self::effort_for(ctx, effort);
        let ask = Ask {
            model: model.as_deref(),
            effort: effort.as_deref(),
        };
        let session_for_review = round
            .as_ref()
            .and_then(|_| ctx.sessions.get(&task.id).cloned())
            .map(Session::Resume);
        let (attempt_kind, first_kind) = match round {
            Some(_) => (TaskAttemptKind::Review, TaskTurnKind::Review),
            None => (TaskAttemptKind::Task, TaskTurnKind::Task),
        };
        self.begin_attempt(
            ctx,
            task,
            session.id,
            attempt_kind,
            round.as_ref().map(|r| r.id),
            Ask {
                model: ask.model.or(recorded.as_deref()),
                ..ask
            },
        )
        .await;
        let mut turn = self
            .turn(
                ctx,
                task.id,
                first_kind,
                session_for_review.unwrap_or_else(|| Session::New(Uuid::now_v7())),
                prompt,
                ask,
            )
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
        let mut validation_skipped = false;
        let round_id = round.as_ref().map(|r| r.id);
        let mut reported: Option<TaskCaveats> = None;
        // The replies of the turns before the current one, and what the current turn is (a fix
        // turn names itself). A review answer keeps only its own reply.
        let mut earlier: Option<String> = None;
        let mut turn_label: Option<&'static str> = None;
        let (summary, agent_session, committed) = loop {
            if turn.cancelled {
                return self.cancel_task(ctx, task, session.id).await;
            }
            if let Some(reason) = turn.limit.clone() {
                return self.block(ctx, task, session.id, &reason).await;
            }
            if let Some(folder) = &shots_folder {
                self.record_screenshots(ctx, task.id, folder, &mut shots)
                    .await?;
            }
            self.uncommit(ctx, task.id, &start).await?;
            match &turn.outcome {
                Outcome::Success => {
                    // A task's own turn and its fix turns end with the caveat headings; an answer
                    // to review comments does not, and leaves what the task's turn reported.
                    if round.is_none()
                        && let Some(reply) = turn.result.as_deref()
                    {
                        let reply = summary::relativize(reply, &ctx.ws.path);
                        let latest = caveats::merged(caveats::caveats(&reply), reported.take());
                        self.store.set_task_caveats(task.id, Some(&latest)).await?;
                        reported = Some(latest);
                    }
                }
                Outcome::Error { message } | Outcome::ContextOverflow { message } => {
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
            if let Some(blocked) = turn.result.as_deref().and_then(blocked_reply) {
                ctx.out
                    .line(
                        Some(task.id),
                        &format!(
                            "[loop] the agent reported the task blocked: {}",
                            blocked.reason
                        ),
                    )
                    .await;
                self.block(ctx, task, session.id, &blocked.marked_summary())
                    .await?;
                return Ok(TaskEnd::ReportedBlocked(ReportedBlock {
                    task_id: task.id,
                    title: task.title.clone(),
                    reason: blocked.reason,
                }));
            }
            let skip = last_task && Self::skips_validation(ctx);
            let mut checked = Vec::new();
            let reason = if skip {
                if !validation_skipped {
                    validation_skipped = true;
                    ctx.out
                        .line(
                            Some(task.id),
                            "[validate] skipped: this is the plan's last task and the final gate \
                             runs next (validation.skipBeforeFinal)",
                        )
                        .await;
                }
                None
            } else {
                // The list the run started with, even when this task edited the file: the edit
                // runs only once merged and approved (see `Self::start_commands`).
                let validation = ctx.config.validation.clone();
                checked.clone_from(&validation.commands);
                match self.validate(ctx, &validation, task.id, &start).await? {
                    ListEnd::Passed => None,
                    ListEnd::Failed(reason) => Some(reason),
                    ListEnd::Cancelled => return self.cancel_task(ctx, task, session.id).await,
                }
            };
            let check = match (&reason, skip) {
                (_, true) => TurnCheck::Skipped,
                (Some(_), false) => TurnCheck::Failed,
                (None, false) => TurnCheck::Passed,
            };
            self.record_turn_check(&turn, check).await;
            if let Some(reason) = reason {
                if validation_fix_used {
                    self.record_task_check(ctx, task, TaskCheckOutcome::Failed, checked)
                        .await?;
                    return self.block(ctx, task, session.id, &reason).await;
                }
                validation_fix_used = true;
                ctx.out
                    .line(Some(task.id), "[loop] validation failed; one fix attempt")
                    .await;
                if round.is_none() {
                    earlier = add_reply(earlier, turn_label, turn.result.as_deref());
                    turn_label = Some("Fix after validation");
                }
                let session = turn
                    .session_id
                    .clone()
                    .map_or_else(|| Session::New(Uuid::now_v7()), Session::Resume);
                turn = self
                    .turn(
                        ctx,
                        task.id,
                        TaskTurnKind::ValidationFix,
                        session,
                        validation_fix_prompt(
                            &reason,
                            RunVerify::offered(ctx.verify.as_ref()),
                            task,
                        ),
                        ask,
                    )
                    .await?;
                continue;
            }
            let outcome = if skip {
                TaskCheckOutcome::Skipped
            } else if validation_fix_used {
                TaskCheckOutcome::PassedAfterFix
            } else {
                TaskCheckOutcome::Passed
            };
            self.record_task_check(ctx, task, outcome, checked).await?;
            let paths = ctx.ws.dirty_paths(git, cancel).await;
            let message = match round_id {
                Some(round) => review_message(&ctx.plan, task, round, &ctx.conventions, &paths),
                None => task_message(&ctx.plan, task, &ctx.conventions, &paths),
            };
            let kind = commit_type(match round_id {
                Some(_) => Some(task.category.as_deref().unwrap_or(&ctx.plan.category)),
                None => task.category.as_deref(),
            });
            match self
                .commit_checked(ctx, &ctx.ws, Some(task.id), kind, message)
                .await?
            {
                Committed::Sha(sha) => {
                    self.record_commit(ctx, &ctx.ws, task.id, &sha).await?;
                    ctx.out
                        .line(Some(task.id), &format!("[loop] committed {}", short(&sha)))
                        .await;
                    break (
                        final_reply(earlier, turn_label, turn.result),
                        turn.session_id,
                        true,
                    );
                }
                Committed::Nothing => {
                    ctx.out
                        .line(Some(task.id), "[loop] no changes, so no commit")
                        .await;
                    break (
                        final_reply(earlier, turn_label, turn.result),
                        turn.session_id,
                        false,
                    );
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
                    if round.is_none() {
                        earlier = add_reply(earlier, turn_label, turn.result.as_deref());
                        turn_label = Some("Fix after refused commit");
                    }
                    let session = turn
                        .session_id
                        .clone()
                        .map_or_else(|| Session::New(Uuid::now_v7()), Session::Resume);
                    turn = self
                        .turn(
                            ctx,
                            task.id,
                            TaskTurnKind::CommitFix,
                            session,
                            commit_fix_prompt(
                                &output,
                                RunVerify::offered(ctx.verify.as_ref()),
                                task,
                            ),
                            ask,
                        )
                        .await?;
                }
                Committed::Refused(output) => {
                    let reason = format!("the commit was refused twice:\n{}", tail(&output, 20));
                    return self.block(ctx, task, session.id, &reason).await;
                }
                Committed::MessageRefused(output) => {
                    let reason = commit_message_blocked(&output);
                    return self.block(ctx, task, session.id, &reason).await;
                }
            }
        };

        if shots_folder.is_some() {
            ctx.out.line(Some(task.id), &shots.summary_line()).await;
        }

        // A task whose requirements ask for a screenshot and that recorded none is listed as not
        // verified; it still completes, and the pull request says so.
        if round.is_none() && task.needs_screenshot() {
            let artifacts = self.store.list_task_artifacts(task.id).await?;
            if let Some(caveats) = caveats::screenshot_caveat(task, &artifacts, reported.as_ref()) {
                self.store.set_task_caveats(task.id, Some(&caveats)).await?;
                ctx.out
                    .line(
                        Some(task.id),
                        "[loop] the task needs a screenshot and recorded none; listed as not \
                         verified",
                    )
                    .await;
            }
        }

        let ending = if committed {
            AttemptEnding::Committed
        } else {
            AttemptEnding::NoChanges
        };
        self.end_attempt(ctx, session.id, ending).await;
        self.store.end_session(session.id).await?;
        if let Some(id) = &agent_session {
            ctx.sessions.insert(task.id, id.clone());
        }
        ctx.last_worked = Some(LastWorked {
            task: task.clone(),
            session_id: agent_session,
            model: ask.model.map(str::to_owned),
            effort: ask.effort.map(str::to_owned),
        });
        // The summary outlives the worktree, so links into it are made repo-relative.
        let summary = summary.filter(|s| !s.trim().is_empty()).map_or_else(
            || "Done.".to_owned(),
            |s| summary::relativize(&s, &ctx.ws.path),
        );
        let summary = cut(summary.trim(), MAX_SUMMARY);
        let left = match &round {
            Some(round) => {
                self.store
                    .answer_task_review(task.id, round.id, ctx.run.id, &summary, gate)
                    .await?
            }
            None => {
                self.store
                    .finish_task_turn(task.id, ctx.run.id, &summary, gate && committed)
                    .await?
            }
        };
        ctx.out
            .line(
                Some(task.id),
                &format!(
                    "[loop] task {}: {} ({})",
                    if left.is_none() {
                        "completed"
                    } else {
                        "worked"
                    },
                    task.title.trim(),
                    ctx.timings.task_summary()
                ),
            )
            .await;
        self.after_turn(ctx, task, left).await
    }

    /// The task's screenshot folder, made empty, for a run with verify commands; `None` without
    /// them, or when it cannot be made (said in the plan output; the task goes on without it).
    /// The folder is kept out of commits by the repository's `.git/info/exclude` first.
    async fn screenshot_folder(&self, ctx: &Ctx<'_>, task_id: TaskId) -> Option<PathBuf> {
        ctx.verify.as_ref()?;
        let folder = screenshots::task_folder(&ctx.ws.path, task_id);
        let made = async {
            let out = self
                .git
                .output(
                    &ctx.ws.path,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                    ctx.cancel,
                )
                .await
                .map_err(|err| err.to_string())?;
            let common = out.stdout.trim();
            if !out.success || common.is_empty() {
                return Err(format!(
                    "could not find the repository's git folder: {}",
                    out.combined.trim()
                ));
            }
            screenshots::exclude_screenshots(Path::new(common))
                .map_err(|err| format!("could not update .git/info/exclude: {err}"))?;
            screenshots::empty_folder(&folder)
                .map_err(|err| format!("could not empty {}: {err}", folder.display()))
        };
        match made.await {
            Ok(()) => Some(folder),
            Err(why) => {
                ctx.out
                    .line(
                        Some(task_id),
                        &format!("[loop] no screenshot folder for this task: {why}"),
                    )
                    .await;
                None
            }
        }
    }

    /// Record each image in the task's screenshot folder as a `screenshot` artifact, as
    /// `ledger.recordArtifact` does (the same copy and checks; the same name replaces). Anything
    /// else is skipped with a plan-output line, once per file.
    async fn record_screenshots(
        &self,
        ctx: &Ctx<'_>,
        task_id: TaskId,
        folder: &Path,
        shots: &mut TaskShots,
    ) -> Result<(), Stop> {
        let listed = folder.to_path_buf();
        let entries = tokio::task::spawn_blocking(move || screenshots::entries(&listed))
            .await
            .map_err(|err| Stop::Fail(format!("the screenshot folder was not read: {err}")))?;
        let entries = match entries {
            Ok(entries) => entries,
            Err(err) => {
                ctx.out
                    .line(
                        Some(task_id),
                        &format!(
                            "[loop] could not read the screenshot folder {}: {err}",
                            folder.display()
                        ),
                    )
                    .await;
                return Ok(());
            }
        };
        for (name, source, is_file) in entries {
            let copied = if is_file {
                let (out_folder, target) =
                    screenshots::copy_target(&self.config.runs_folder, ctx.run.id, task_id, &name);
                let copy = target.clone();
                tokio::task::spawn_blocking(move || {
                    screenshots::copy_image(&source, &out_folder, &copy)
                })
                .await
                .map_err(|err| CopyError::Failed(format!("the copy did not finish: {err}")))
                .and_then(|copied| copied)
                .map(|()| target)
            } else {
                Err(CopyError::Rejected("not a file".to_owned()))
            };
            let why = match copied {
                Ok(target) => {
                    self.store
                        .record_artifact(NewArtifact {
                            plan_id: ctx.plan.id,
                            task_id: Some(task_id),
                            run_id: Some(ctx.run.id),
                            kind: ArtifactKind::Screenshot,
                            repository_id: ctx.repository,
                            sha: None,
                            pr_number: None,
                            path: Some(target.display().to_string()),
                        })
                        .await?;
                    shots.skipped.remove(&name);
                    shots.recorded.insert(name);
                    continue;
                }
                Err(CopyError::Rejected(why) | CopyError::Failed(why)) => why,
            };
            if shots.skipped.insert(name.clone()) {
                // The reason names the file by its full path; the line names it as listed.
                let why = why.replace(&format!("{} ", folder.join(&name).display()), "");
                ctx.out
                    .line(
                        Some(task_id),
                        &format!("[loop] screenshot folder: skipped {name}: {why}"),
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// The run's first task: now the plan is in progress.
    async fn start_plan(&self, ctx: &Ctx<'_>) -> Result<(), StoreError> {
        if !ctx.started.swap(true, Ordering::AcqRel) {
            self.store
                .update_plan(ctx.plan.id, plan_status(WorkStatus::InProgress))
                .await?;
        }
        Ok(())
    }

    /// Where a task's turn leaves it: complete, at the gate (wait there), or with comments that
    /// were sent while it was being worked (the loop picks it up again).
    async fn after_turn(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        left: Option<OpenTaskReview>,
    ) -> Result<TaskEnd, Stop> {
        match left.map(|review| review.state) {
            None => Ok(TaskEnd::Completed),
            Some(TaskReviewState::Awaiting) => self.wait_at_gate(ctx, task).await,
            Some(_) => Ok(TaskEnd::Open),
        }
    }

    /// The review gate: wait, as long as it takes, until the user approves the task or sends
    /// comments on it, or ends it by hand. The run stays open and its heartbeat beats; a cancel
    /// request ends the wait, and the boundary that follows settles the run. The round is
    /// durable, so an attempt that resumes waits here again.
    async fn wait_at_gate(&self, ctx: &Ctx<'_>, task: &Task) -> Result<TaskEnd, Stop> {
        ctx.out
            .line(
                Some(task.id),
                &format!(
                    "[loop] waiting for your review of: {} (approve it, or send comments, in its \
                     Changes tab)",
                    task.title.trim()
                ),
            )
            .await;
        loop {
            let now = self.store.get_task(task.id).await?;
            let open = now.as_ref().is_some_and(|task| {
                matches!(
                    task.status,
                    WorkStatus::InProgress | WorkStatus::Pending | WorkStatus::Queued
                )
            });
            if !open || !now.as_ref().is_some_and(Task::in_review) {
                let done = now.is_some_and(|task| task.status == WorkStatus::Completed);
                let line = if done {
                    "[loop] review approved"
                } else if open {
                    "[loop] review comments sent"
                } else {
                    "[loop] the task was taken out of review"
                };
                ctx.out.line(Some(task.id), line).await;
                return Ok(if done {
                    TaskEnd::Completed
                } else {
                    TaskEnd::Open
                });
            }
            let run = self.store.heartbeat_run(ctx.run.id).await?;
            if run.status.is_settled() || run.cancel_requested_at.is_some() {
                return Ok(TaskEnd::Open);
            }
            tokio::select! {
                () = ctx.cancel.cancelled() => return Err(Stop::LeaseLost),
                () = tokio::time::sleep(self.config.cancel_poll) => {}
            }
        }
    }

    /// Whether the last task's per-task validation is skipped: the file opted in
    /// (`validation.skipBeforeFinal`, with the validation list itself from the file) and a
    /// non-empty final list will run. Both as the run started (they were approved then).
    fn skips_validation(ctx: &Ctx<'_>) -> bool {
        ctx.config.skip_validation_before_final && !ctx.config.final_validation.commands.is_empty()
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
    /// Returns whether the branch was rebased.
    async fn rebase_onto_base(&self, ctx: &mut Ctx<'_>, task_id: TaskId) -> Result<bool, Stop> {
        let git = &self.git;
        let mut rebased = false;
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
                rebased = true;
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
        Ok(rebased)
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

    /// The effort a turn asks for: the plan's pinned one, else the start's, else `routed`.
    fn effort_for(ctx: &Ctx<'_>, routed: Option<String>) -> Option<String> {
        ctx.config
            .effort
            .clone()
            .or_else(|| ctx.overrides.effort.clone())
            .or(routed)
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
        self.end_attempt(ctx, session, AttemptEnding::Cancelled)
            .await;
        self.store.end_session(session).await?;
        self.store
            .update_task(task.id, TaskPatch::status(WorkStatus::Pending))
            .await?;
        ctx.out
            .line(
                Some(task.id),
                &format!(
                    "[loop] task cancelled mid-work{}",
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
    async fn run_env(
        &self,
        ctx: &Ctx<'_>,
        task_id: Option<TaskId>,
        in_gate: bool,
    ) -> Vec<(OsString, OsString)> {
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
        env.extend(self.core_share_env(ctx, in_gate).await);
        env
    }

    /// `CARGO_BUILD_JOBS` and `NEXTEST_TEST_THREADS` while other loops are in a gate too: each
    /// loop in a validation or final command gets its share of the cores, counted now (a gate that
    /// started alone is capped once a second one runs, and gets the machine back when it ends).
    /// Loops in an agent turn are not counted, so they never cap a lone gate. Alone, each gets
    /// no variable; a value the child would get anyway stays. A change of share is said once in
    /// the plan output.
    async fn core_share_env(&self, ctx: &Ctx<'_>, in_gate: bool) -> Vec<(OsString, OsString)> {
        let running = share::competing(in_gate);
        let share = share::core_share(self.config.cores, running);
        let announced = share.unwrap_or(0);
        if ctx.announced_share.swap(announced, Ordering::Relaxed) != announced {
            let line = match share {
                Some(share) => format!(
                    "[loop] {running} gates running: build jobs and test threads limited to \
                     {share} of {} cores",
                    self.config.cores
                ),
                None => "[loop] no other gate running: build jobs and test threads are not limited"
                    .to_owned(),
            };
            ctx.out.line(None, &line).await;
        }
        let existing = child_env::current(HostEnv::NONE, &[]).vars;
        share::share_env(share, &existing)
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
        let note = if ctx.ws.stash(&self.git, &name, ctx.cancel).await? {
            format!(
                "\n\nIts uncommitted changes were not kept in the branch: they are stashed as \
                 {name:?} in {}.",
                ctx.ws.path.display()
            )
        } else {
            String::new()
        };
        let summary = blocked_summary(reason, &ctx.ws.path, &note);
        self.end_attempt(ctx, session, AttemptEnding::Blocked).await;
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
            reason_line(reason)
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
        self.end_attempt(ctx, session, AttemptEnding::Paused).await;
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
        kind: TaskTurnKind,
        session: Session,
        prompt: String,
        ask: Ask<'_>,
    ) -> Result<Turn, Stop> {
        // The run's cost ceiling (plan 01a28f12) is checked before the turn starts: a turn
        // already running is never cut by cost.
        // So is the agent being switched off since the last one.
        let refused = match Self::past_cost_ceiling(ctx) {
            Some(reason) => Some(reason),
            None => self.agent_refusal(ctx.repository, ctx.driver.id()).await?,
        };
        if let Some(reason) = refused {
            ctx.out
                .line(Some(task_id), &format!("[loop] {reason}"))
                .await;
            return Ok(Turn {
                outcome: Outcome::Error {
                    message: reason.clone(),
                },
                result: None,
                session_id: None,
                model: None,
                cancelled: false,
                timed_out: false,
                limit: Some(reason),
                cost_usd: None,
                turns: None,
                tokens: None,
                record: None,
            });
        }
        let started_at = UnixMillis::now();
        let started = Instant::now();
        let ending = Ending::new(tracing::info_span!(
            "loop_turn",
            driver = ctx.driver.id(),
            model = ask.model,
            plan_id = %ctx.plan.id,
            run_id = %ctx.run.id,
            first_event_ms = Empty,
            outcome = Empty,
            error_code = Empty,
        ));
        let turn = self
            .run_turn(ctx, task_id, session, prompt, ask)
            .instrument(ending.span().clone())
            .await;
        end_turn_span(ending, &turn);
        let took = started.elapsed();
        ctx.timings.add_agent(took);
        let mut turn = turn?;
        // A model the user added may be one the CLI refuses: the reason says where to fix it.
        if let Outcome::Error { message } = &mut turn.outcome
            && !turn.cancelled
            && !turn.timed_out
        {
            let refused = message == NO_RESULT;
            *message = self.drivers.explain_added_model(
                ctx.driver.id(),
                ask.model,
                std::mem::take(message),
                refused,
            );
        }
        ctx.timings.add_cost(turn.cost_usd);
        if turn.cost_usd.is_none()
            && !turn.cancelled
            && !turn.timed_out
            && ctx.timings.add_uncosted()
            && let Some(ceiling) = ctx.config.cost_ceiling
        {
            // Unknown is never $0: say once that the ceiling cannot hold this run.
            ctx.out
                .line(None, &ceiling.cannot_apply(ctx.driver.id()))
                .await;
        }
        turn.record = self
            .record_turn(ctx, task_id, kind, &turn, ask, started_at, took)
            .await;
        Ok(turn)
    }

    /// Why the driver named `driver` may not run in `repository` now (`agents.enabled`).
    async fn agent_refusal(
        &self,
        repository: RepositoryId,
        driver: &str,
    ) -> Result<Option<String>, StoreError> {
        let off = self.store.agent_off(driver, &[repository]).await?;
        Ok(off.map(|off| off.refusal(&self.drivers.name_of(driver))))
    }

    /// Why no further turn may start: the run's known spend has reached its cost ceiling.
    fn past_cost_ceiling(ctx: &Ctx<'_>) -> Option<String> {
        let ceiling = ctx.config.cost_ceiling?;
        let (spent, unknown) = ctx.timings.run_cost();
        ceiling
            .reached(spent)
            .then(|| ceiling.reason(spent, unknown))
    }

    /// Write a returned turn's `task_turns` row (plan 01a28f12): the driver's totals as it
    /// reported them, a value it did not report left NULL. A final-gate fix belongs to no
    /// attempt; any other turn outside an attempt is not recorded. A failed write is logged.
    #[allow(clippy::too_many_arguments)]
    async fn record_turn(
        &self,
        ctx: &Ctx<'_>,
        task_id: TaskId,
        kind: TaskTurnKind,
        turn: &Turn,
        ask: Ask<'_>,
        started_at: UnixMillis,
        took: Duration,
    ) -> Option<i64> {
        let attempt_id = match kind {
            TaskTurnKind::FinalFix => None,
            _ => Some(ctx.attempt.id()?),
        };
        ctx.attempt.note_model(turn.model.as_deref());
        let (candidate, driver) = match &ctx.candidate {
            Some((index, driver)) => (Some(*index), driver.clone()),
            None => (None, ctx.run.driver.clone()),
        };
        let new = NewTaskTurn {
            run_id: ctx.run.id,
            task_id,
            attempt_id,
            kind,
            candidate: candidate.filter(|_| kind == TaskTurnKind::RaceCandidate),
            driver,
            model: ask
                .model
                .map(str::to_owned)
                .or_else(|| turn.model.clone())
                .filter(|m| !m.trim().is_empty()),
            effort: ask.effort.map(str::to_owned),
            agent_session_id: turn.session_id.clone().filter(|id| !id.is_empty()),
            outcome: task_usage::turn_outcome(&turn.outcome, turn.cancelled, turn.timed_out),
            turns: turn.turns,
            tokens: turn.tokens,
            cost_usd: turn.cost_usd,
            started_at,
            duration_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
            check: None,
        };
        match self.store.record_task_turn(new).await {
            Ok(row) => Some(row.id),
            Err(err) => {
                tracing::warn!(run_id = %ctx.run.id, %task_id, %err, "could not record a task turn");
                None
            }
        }
    }

    /// What the validation after `turn` found, on its row. A failed write is logged.
    async fn record_turn_check(&self, turn: &Turn, check: TurnCheck) {
        let Some(id) = turn.record else { return };
        if let Err(err) = self.store.set_task_turn_check(id, check).await {
            tracing::warn!(%err, "could not record a task turn's check");
        }
    }

    /// Open the `task_attempts` row of work session `session` and make it the attempt in hand.
    /// A failed write is logged and the attempt's turns go unrecorded.
    async fn begin_attempt(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        session: SessionId,
        kind: TaskAttemptKind,
        round_id: Option<TaskReviewId>,
        ask: Ask<'_>,
    ) {
        let new = NewTaskAttempt {
            session_id: session,
            run_id: ctx.run.id,
            kind,
            round_id,
            driver: ctx.run.driver.clone(),
            model: ask.model.map(str::to_owned),
            effort: ask.effort.map(str::to_owned),
            category: task
                .category
                .clone()
                .unwrap_or_else(|| ctx.plan.category.clone()),
        };
        match self.store.begin_task_attempt(new).await {
            Ok(_) => ctx.attempt.begin(session),
            Err(err) => {
                tracing::warn!(run_id = %ctx.run.id, task_id = %task.id, %err, "could not record a task attempt");
            }
        }
    }

    /// Finish the attempt of work session `session`, if it is the one in hand, as `ending`, with
    /// the task's agent and validation time. A failed write is logged.
    async fn end_attempt(&self, ctx: &Ctx<'_>, session: SessionId, ending: AttemptEnding) {
        let Some(log) = ctx.attempt.take(session) else {
            return;
        };
        let (agent, validation) = ctx.timings.task_times();
        let finish = TaskAttemptFinish {
            ending,
            check_outcome: log.check,
            winner_candidate: log.winner,
            model: log.model,
            agent_ms: u64::try_from(agent.as_millis()).unwrap_or(u64::MAX),
            validation_ms: u64::try_from(validation.as_millis()).unwrap_or(u64::MAX),
        };
        if let Err(err) = self.store.finish_task_attempt(session, finish).await {
            tracing::warn!(run_id = %ctx.run.id, %err, "could not finish a task attempt");
        }
    }

    /// Put the guard's hook or extension form in place for a turn of `spec`: the hook file in
    /// the worktree, the driver's flags and the run's context in the agent's environment.
    /// Whether the form runs in the agent, so its refusals are read from the stream. A form that
    /// cannot be put in place says why in the plan output, and the turn goes on without it.
    async fn apply_guard(
        &self,
        ctx: &Ctx<'_>,
        task_id: TaskId,
        guard: &TurnGuard,
        spec: &mut ot_agents::CommandSpec,
    ) -> bool {
        let (Some(hooks), Some(command), Some(form), Some(context)) = (
            &self.config.hooks,
            guard.hook_command.as_deref(),
            guard.form.as_ref(),
            guard.context_env(),
        ) else {
            return false;
        };
        if let Some((file, body)) = form.mechanism.hook_file(command) {
            let why = match hooks::write_guard_file(&ctx.ws.path, &hooks.ot_bin, file, &body) {
                Ok(true) => None,
                Ok(false) => Some(format!(
                    "the worktree's {file} is the repository's own, so the guard's hook is not \
                     added to it"
                )),
                Err(err) => Some(format!("could not write {file}: {err}")),
            };
            if let Some(why) = why {
                ctx.out
                    .line(
                        Some(task_id),
                        &format!("[guard] not applied to this turn: {why}"),
                    )
                    .await;
                return false;
            }
        }
        if let Err(why) = ctx.driver.apply_guard(spec, command) {
            ctx.out
                .line(
                    Some(task_id),
                    &format!("[guard] not applied to this turn: {why}"),
                )
                .await;
            return false;
        }
        spec.env
            .push((ot_guard::CONTEXT_ENV.into(), context.into()));
        true
    }

    async fn run_turn(
        &self,
        ctx: &Ctx<'_>,
        task_id: TaskId,
        session: Session,
        prompt: String,
        ask: Ask<'_>,
    ) -> Result<Turn, Stop> {
        let began = Instant::now();
        ctx.session_folders.note(&session);
        let screenshot_folder = ctx
            .verify
            .is_some()
            .then(|| screenshots::task_folder(&ctx.ws.path, task_id))
            .filter(|folder| folder.is_dir());
        let guard = ctx.config.guard.then(|| {
            TurnGuard::new(
                ctx.driver.as_ref(),
                &ctx.ws.path,
                screenshot_folder.clone(),
                vec![ctx.ws.primary.clone()],
                self.config
                    .hooks
                    .as_ref()
                    .map(|hooks| hooks.ot_bin.as_path()),
            )
        });
        // A driver whose form asks the app runs supervised, and the runner answers it.
        let asks = guard
            .as_ref()
            .is_some_and(|guard| guard.asks(ctx.driver.as_ref()));
        let request = RunRequest {
            prompt,
            session,
            model: ask.model.map(str::to_owned),
            permission: if asks {
                PermissionMode::Default
            } else {
                ctx.config.permission
            },
            effort: ask.effort.map(str::to_owned),
            append_system_prompt: ctx.browser.as_ref().map(|browser| browser.prompt.clone()),
            cwd: Some(ctx.ws.path.clone()),
            add_dirs: Vec::new(),
            partial: true,
            permission_prompts: asks,
            // A loop's turns take no messages.
            steerable: false,
            list_commands: false,
            // Only a driver that takes MCP servers is handed them (the rest would ignore them).
            mcp: ctx
                .driver
                .capabilities()
                .mcp
                .then(|| ctx.mcp.resolution.clone()),
            // The approved verify commands (plan 01a26879), for a driver that takes allow rules;
            // they matter only to a turn that is not in bypass.
            allowed_commands: RunVerify::allowed_commands(ctx.verify.as_ref(), ctx.driver.as_ref()),
            hidden_skills: ctx.hidden_skills.clone(),
            no_tools: false,
            // A plan run's turns send no images.
            images: Vec::new(),
        };
        let command = match ctx.driver.before_run().await {
            Ok(()) => ctx.driver.command(&request),
            Err(why) => Err(why),
        };
        let mut spec = match command {
            Ok(spec) => spec,
            Err(why) => {
                return Ok(Turn {
                    outcome: Outcome::Error { message: why },
                    result: None,
                    session_id: None,
                    model: None,
                    cancelled: false,
                    timed_out: false,
                    limit: None,
                    cost_usd: None,
                    turns: None,
                    tokens: None,
                    record: None,
                });
            }
        };
        spec.env
            .extend(self.run_env(ctx, Some(task_id), false).await);
        spec.env.extend(ctx.mcp.env_extras());
        if let Some(folder) = screenshot_folder {
            spec.env
                .push((SCREENSHOT_DIR_ENV.into(), folder.into_os_string()));
        }
        let in_agent = match &guard {
            Some(guard) => self.apply_guard(ctx, task_id, guard, &mut spec).await,
            None => false,
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        // Held for the whole turn: dropping it would close an asking agent's stdin.
        let (answers, later) = mpsc::unbounded_channel();
        let input = if asks {
            let initial = ctx.driver.stdin_prelude(&request);
            (!initial.is_empty()).then_some(Input { initial, later })
        } else {
            None
        };
        let driver = Arc::clone(&ctx.driver);
        let owner = ot_agents::process::RunOwner::PlanRun(ctx.run.id.to_string());
        let process = async move {
            ot_agents::process::owned_by(
                owner,
                ot_agents::process::run_request(driver.as_ref(), &request, spec, tx, input),
            )
            .await
        };
        let consume = async {
            let mut lines = Lines::default();
            let mut finished = None;
            let mut session_id = None;
            let mut reported_model = None;
            let mut refusals = RefusalWatch::default();
            let mut first_event = true;
            while let Some(event) = rx.recv().await {
                if std::mem::take(&mut first_event) {
                    let waited = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
                    tracing::Span::current().record("first_event_ms", waited);
                }
                ctx.out.lines(Some(task_id), lines.push(&event)).await;
                if in_agent && let Some(line) = refusals.observe(&event) {
                    ctx.out.line(Some(task_id), &line).await;
                }
                match event {
                    // Only the guard is asked: no card, no person, no wait (plan 01a28f12, D4).
                    AgentEvent::PermissionRequested {
                        request_id,
                        tool,
                        input,
                        ..
                    } if asks => {
                        let decision = match &guard {
                            Some(guard) => {
                                let (decision, line) = guard.answer(&tool, &input);
                                if let Some(line) = line {
                                    ctx.out.line(Some(task_id), &line).await;
                                }
                                decision
                            }
                            None => PermissionDecision::Allow { input },
                        };
                        if let Some(reply) = ctx.driver.permission_response(&request_id, &decision)
                        {
                            let _ = answers.send(reply);
                        }
                    }
                    AgentEvent::QuestionAsked { request_id, .. } if asks => {
                        let decline = PermissionDecision::Deny {
                            message: Some(guard::NO_ONE_WATCHING.to_owned()),
                        };
                        if let Some(reply) = ctx.driver.permission_response(&request_id, &decline) {
                            let _ = answers.send(reply);
                        }
                    }
                    AgentEvent::SessionStarted {
                        session_id: id,
                        model,
                    } => {
                        // Only a link for the Skills page: never worth failing the turn.
                        if let Err(err) = self.store.record_run_agent_session(ctx.run.id, &id).await
                        {
                            tracing::warn!(run_id = %ctx.run.id, %err, "could not record the run's agent session");
                        }
                        session_id = Some(id);
                        reported_model = model;
                    }
                    // The last result wins: the CLI's cost and turn count are session totals, so
                    // an earlier one is superseded, never added.
                    AgentEvent::Finished {
                        outcome,
                        result,
                        cost_usd,
                        turns,
                        usage,
                        ..
                    } => finished = Some((outcome, result, cost_usd, turns, usage)),
                    _ => {}
                }
            }
            ctx.out.lines(Some(task_id), lines.flush()).await;
            (finished, session_id, reported_model)
        };
        // The turn's own clock (plan 01a28f12): only the agent's time counts, never a wait at
        // the review gate, which runs outside every turn.
        let limit = ctx.config.turn_limit;
        let (exit, (finished, session_id, model)) = tokio::select! {
            joined = async { tokio::join!(process, consume) } => joined,
            () = ctx.cancel.cancelled() => return Err(Stop::LeaseLost),
            () = tokio::time::sleep(limit.duration(self.config.turn_minute)) => {
                // Leaving the select drops the process future, which kills the agent, as a
                // cancel does.
                let reason = limit.reason();
                ctx.out.line(Some(task_id), &format!("[loop] {reason}")).await;
                return Ok(Turn {
                    outcome: Outcome::Error { message: reason.clone() },
                    result: None,
                    session_id: None,
                    model: None,
                    cancelled: false,
                    timed_out: true,
                    limit: Some(reason),
                    cost_usd: None,
                    turns: None,
                    tokens: None,
                    record: None,
                });
            }
            watched = self.watch_cancel(ctx) => {
                // Leaving the select drops the process future, which kills the agent.
                return if watched? {
                    Ok(Turn {
                        outcome: Outcome::Error { message: "cancelled".to_owned() },
                        result: None,
                        session_id: None,
                        model: None,
                        cancelled: true,
                        timed_out: false,
                        limit: None,
                        cost_usd: None,
                        turns: None,
                        tokens: None,
                        record: None,
                    })
                } else {
                    Err(Stop::LeaseLost)
                };
            }
        };
        let (outcome, result, cost_usd, turns, usage) = match (exit, finished) {
            (Err(err), _) => (
                Outcome::Error {
                    message: err.to_string(),
                },
                None,
                None,
                None,
                None,
            ),
            (Ok(_), Some(finished)) => finished,
            (Ok(_), None) => (
                Outcome::Error {
                    message: NO_RESULT.to_owned(),
                },
                None,
                None,
                None,
                None,
            ),
        };
        // The process has exited: this is the result the runner acts on.
        ctx.out
            .line(
                Some(task_id),
                &output::finished_line(&outcome, turns, cost_usd),
            )
            .await;
        Ok(Turn {
            outcome,
            result,
            session_id,
            model,
            cancelled: false,
            timed_out: false,
            limit: None,
            cost_usd,
            turns,
            tokens: task_usage::tokens(usage),
            record: None,
        })
    }

    /// Run the per-task validation list after a task's agent turn. `Some(reason)` when one
    /// fails. `start` is the commit the task began from, for `{taskStartSha}`.
    async fn validate(
        &self,
        ctx: &Ctx<'_>,
        list: &CommandList,
        task_id: TaskId,
        start: &str,
    ) -> Result<ListEnd, Stop> {
        self.run_list(ctx, list, Stage::Validation, Some(task_id), Some(start))
            .await
    }

    /// Run a command list in order, with the same allowlisted environment as the agent (minus its
    /// login). `Failed(reason)` when one fails. `stage` tags the output lines, names the list in
    /// the reason and says which total the time goes to. `task_id` tags the output; `None` is a
    /// run-level list (setup, the final gate). `{taskStartSha}` is replaced, shell-escaped, in the
    /// commands when `start` is given, and left alone otherwise. The worktree's own setup also
    /// gets the `OT_*` variables every command of `worktree.json` sees.
    ///
    /// While a command runs the run's heartbeat is beaten and a cancel request is watched for
    /// ([`Self::watch_cancel`], as in a turn): a cancel kills the command (`kill_on_drop`) and
    /// ends the list as `Cancelled`. Each command's result line carries its duration.
    async fn run_list(
        &self,
        ctx: &Ctx<'_>,
        list: &CommandList,
        stage: Stage,
        task_id: Option<TaskId>,
        start: Option<&str>,
    ) -> Result<ListEnd, Stop> {
        let (label, what) = stage.names();
        // Counted as a running gate for the core split while a validation or final list runs.
        let in_gate = matches!(stage, Stage::Validation | Stage::Final);
        let _gate = in_gate.then(share::GateGuard::enter);
        if stage == Stage::Final {
            ctx.gate.final_begin(&list.commands);
        }
        for (index, command) in list.commands.iter().enumerate() {
            let command = substitute(command, start);
            ctx.out.line(task_id, &format!("[{label}] {command}")).await;
            let mut extra = self.run_env(ctx, task_id, in_gate).await;
            if stage == Stage::WorktreeSetup {
                extra.extend([
                    ("OT_REPO_PATH".into(), ctx.ws.primary.clone().into()),
                    ("OT_WORKTREE_PATH".into(), ctx.ws.path.clone().into()),
                    ("OT_BRANCH".into(), ctx.ws.branch.clone().into()),
                    ("OT_BASE_REF".into(), OsString::new()),
                ]);
            }
            let env = child_env::current(HostEnv::NONE, &extra).vars;
            let started = Instant::now();
            let failure = tokio::select! {
                failure = run_command(&command, list.timeout, &ctx.ws.path, env) => failure,
                () = ctx.cancel.cancelled() => return Err(Stop::LeaseLost),
                watched = self.watch_cancel(ctx) => {
                    // Leaving the select drops the command's future, which kills it.
                    let took = started.elapsed();
                    ctx.timings.add_stage(stage, took);
                    return if watched? {
                        ctx.out
                            .line(
                                task_id,
                                &format!(
                                    "[{label}] {command}: cancelled after {}",
                                    timing::format(took)
                                ),
                            )
                            .await;
                        Ok(ListEnd::Cancelled)
                    } else {
                        Err(Stop::LeaseLost)
                    };
                }
            };
            let took = started.elapsed();
            ctx.timings.add_stage(stage, took);
            let took = timing::format(took);
            if stage == Stage::Final {
                let (passed, printed) = match &failure {
                    Ok(printed) => (true, printed),
                    Err((_, printed)) => (false, printed),
                };
                ctx.gate.final_command(index, passed, printed);
            }
            let Err((code, text)) = failure else {
                ctx.out
                    .line(task_id, &format!("[{label}] {command}: passed in {took}"))
                    .await;
                continue;
            };
            let code = code.map_or_else(|| "on a signal".to_owned(), |c| c.to_string());
            ctx.out
                .line(
                    task_id,
                    &format!("[{label}] {command}: failed (exit {code}) in {took}"),
                )
                .await;
            let tail = tail(&text, VALIDATION_TAIL);
            ctx.out.line(task_id, &tail).await;
            return Ok(ListEnd::Failed(format!(
                "{what} failed: `{command}` exited {code}\n{tail}"
            )));
        }
        Ok(ListEnd::Passed)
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

    /// Settle a run whose branch has no commits: `COMPLETED`, along with its plan, unless a task
    /// of the plan is `BLOCKED` (then the run is `FAILED` and the plan `BLOCKED`, so a chain does
    /// not read it as done), or an earlier run of the plan left commits that never shipped, or
    /// that cannot be checked (then the run is `FAILED` and the plan stays open).
    async fn finish_empty(&self, ctx: &Ctx<'_>, ws: &Workspace) -> Result<(), Stop> {
        // `next_task` never returns a `BLOCKED` task, so a plan whose only open tasks are blocked
        // reaches here as if it were done.
        let tasks = self.store.list_tasks(ctx.plan.id).await?;
        if let Some(block) = ReportedBlock::first(&tasks) {
            self.store
                .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
                .await?;
            let reason = block.run_reason(None);
            self.settle(ctx, RunStatus::Failed, None, None, &reason)
                .await?;
            return Ok(());
        }
        let found = self
            .unshipped_branch(
                &ctx.plan,
                Some(ctx.run.id),
                &ws.primary,
                &ws.base_sha,
                ws.default_branch.as_deref(),
                ctx.cancel,
            )
            .await;
        let unchecked = |why: String| {
            format!(
                "no changes to ship, but could not check the plan's earlier runs for unshipped \
                 work: {why}"
            )
        };
        let reason = match found {
            Ok(None) => {
                // Tasks the run checked can report caveats even when nothing changed.
                let tasks = self.body_tasks(ctx, &[]).await?;
                self.write_caveats(ctx, &tasks).await;
                self.note_unshipped(ctx.plan.id, None).await?;
                self.complete_plan(ctx).await?;
                self.settle(ctx, RunStatus::Completed, None, None, "no changes to ship")
                    .await?;
                self.flag_trust(ctx, &tasks).await;
                return Ok(());
            }
            Ok(Some(unshipped)) => unshipped_reason(&unshipped),
            Err(Stop::LeaseLost) => return Err(Stop::LeaseLost),
            Err(Stop::Store(err)) => unchecked(err.to_string()),
            Err(Stop::Fail(why)) => unchecked(why),
        };
        self.settle(ctx, RunStatus::Failed, None, None, &reason)
            .await?;
        Ok(())
    }

    /// The pull request's title and body (OT plan 01a26736). The title's type is the landed
    /// squash commit's; the text generator writes only its subject and the `## Summary`, and
    /// with it off or its text refused, the title is the squash commit's header and the Summary
    /// is the plan's summary then its task titles. Testing, Not verified and Decided without you
    /// are written from the gate record and the tasks' caveats either way.
    async fn pull_request_text(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        commits: &[worktree::Commit],
        tasks: &[BodyTask],
        message: &str,
        head: &str,
    ) -> Result<(String, String), StoreError> {
        let diff_stat = match ws.diff_stat(&self.git, ctx.cancel).await {
            Ok(stat) => stat,
            Err(err) => {
                tracing::info!(run_id = %ctx.run.id, %err, "could not read the branch's diff stat");
                String::new()
            }
        };
        // The title's type is the runner's, the same as the squash commit's (OT plan 01a26736).
        let kind = run_type(&ctx.plan, commits);
        let (title, summary) = match self
            .generated_pull_request(&ctx.plan, ctx.repository, commits, &diff_stat)
            .await
        {
            Some((subject, summary)) => (
                styled_header(&ctx.conventions, kind, &subject, &[]),
                summary,
            ),
            None => (
                styled_header(&ctx.conventions, kind, header_subject(message), &[]),
                pr_body::fallback_summary(&ctx.plan, tasks),
            ),
        };
        let body = pr_body::body(&summary, &ctx.gate.snapshot(), head, tasks);
        Ok((title, body))
    }

    /// Write the plan-output block listing what `tasks` did not verify and decided without the
    /// user (OT plan 01a26736). It never changes how the run settles: a plan with unverified
    /// items still completes, and the draft pull request is where they are reviewed.
    async fn write_caveats(&self, ctx: &Ctx<'_>, tasks: &[BodyTask]) {
        if let Some(block) = caveat_report::block(tasks) {
            ctx.out.line(None, &block).await;
        }
    }

    /// After the run settled: when `tasks` made trust calls (decisions marked `[trust]`), tag the
    /// plan `needs-review` and record the `needsReview` feed event that notifies, naming the plan
    /// and each item. A failure is logged; the run is already settled.
    async fn flag_trust(&self, ctx: &Ctx<'_>, tasks: &[BodyTask]) {
        let items = caveat_report::trust_items(tasks);
        if items.is_empty() {
            return;
        }
        match self
            .store
            .flag_needs_review(ctx.plan.id, ctx.run.id, &items)
            .await
        {
            Ok(()) => {
                ctx.out
                    .line(
                        None,
                        &format!(
                            "[loop] {} trust decision(s) to review: the plan is tagged {NEEDS_REVIEW_TAG}",
                            items.len()
                        ),
                    )
                    .await;
            }
            Err(err) => {
                tracing::warn!(run_id = %ctx.run.id, %err, "could not flag the plan's trust decisions");
            }
        }
    }

    /// The tasks the pull request ships, in the plan's order: those whose commits are in the
    /// squash, and those the run checked (a task can be checked without changing anything).
    async fn body_tasks(
        &self,
        ctx: &Ctx<'_>,
        commits: &[worktree::Commit],
    ) -> Result<Vec<BodyTask>, StoreError> {
        let mut shipped: Vec<TaskId> = commits
            .iter()
            .flat_map(|commit| parse_commit_footers(&commit.message).task_ids)
            .collect();
        shipped.extend(ctx.gate.snapshot().tasks.iter().map(|check| check.task_id));
        let artifacts = self.store.list_artifacts(ctx.plan.id).await?;
        let tasks = self.store.list_tasks(ctx.plan.id).await?;
        Ok(tasks
            .into_iter()
            .filter(|task| shipped.contains(&task.id))
            .map(|task| {
                let screenshots = artifacts
                    .iter()
                    .filter(|a| a.kind == ArtifactKind::Screenshot && a.task_id == Some(task.id))
                    .filter_map(|a| a.path.as_deref())
                    .filter_map(|path| Path::new(path).file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .collect();
                BodyTask {
                    id: task.id,
                    title: task.title,
                    caveats: task.caveats,
                    screenshots,
                }
            })
            .collect())
    }

    /// [`Self::finish`] a run whose agent reported `block`; the plan is already `BLOCKED`.
    async fn finish_blocked(&self, ctx: &Ctx<'_>, block: &ReportedBlock) -> Result<(), Stop> {
        self.finish(ctx, Some(block))
            .await
            .map_err(|stop| match stop {
                Stop::Fail(why) => Stop::Fail(block.run_reason(Some(&why))),
                other => other,
            })
    }

    /// After the last task: squash the branch, open its pull request and settle the run. With a
    /// `reported` block, what is committed goes out as a draft, the run settles `FAILED` (a chain
    /// must not build on partial work) and the plan stays `BLOCKED`.
    async fn finish(&self, ctx: &Ctx<'_>, reported: Option<&ReportedBlock>) -> Result<(), Stop> {
        let failed = |why: String| match reported {
            Some(block) => block.run_reason(Some(&why)),
            None => why,
        };
        if self.at_boundary(ctx).await? {
            return Ok(());
        }
        let retargeted = match self.retarget(ctx).await? {
            Retarget::Kept => None,
            Retarget::Moved(ws) => Some(*ws),
            Retarget::Refused(reason) => {
                self.settle(ctx, RunStatus::Failed, None, None, &failed(reason))
                    .await?;
                return Ok(());
            }
        };
        let retarget_rebased = retargeted.is_some();
        let mut owned = retargeted.unwrap_or_else(|| ctx.ws.clone());
        // Before the fetch-and-rebase: the rebase rewrites the commits that held the loop's
        // earlier pushed squash, so a later capture would lose it.
        let own_history = owned.head(&self.git, ctx.cancel).await?;
        let (fetch_note, rebased) = match self.refresh_for_finish(ctx, &mut owned).await? {
            FinishRefresh::Went { note, rebased } => (note, rebased || retarget_rebased),
            FinishRefresh::Conflicted { base, output } => {
                self.block_on_rebase(ctx, &base, &output).await?;
                return Ok(());
            }
        };
        // Before anything is pushed. A run with nothing to ship keeps its branch as it is.
        if !owned.commits(&self.git, ctx.cancel).await?.is_empty() {
            if rebased && self.setup_after_rebase(ctx, None).await? == AfterRebase::Cancelled {
                self.cancel_run(ctx).await?;
                return Ok(());
            }
            self.leave_spent_branch(ctx, &mut owned).await?;
        }
        let ws = &owned;
        let git = &self.git;
        let commits = ws.commits(git, ctx.cancel).await?;
        if commits.is_empty() {
            // Never `finish_empty`, which completes a run with nothing unshipped.
            if let Some(block) = reported {
                let reason = block.run_reason(None);
                self.settle(ctx, RunStatus::Failed, None, None, &reason)
                    .await?;
                return Ok(());
            }
            return self.finish_empty(ctx, ws).await;
        }
        // The squash leaves the tasks' commits behind: record any a crash kept from its row.
        self.record_landed(ctx, ws).await?;
        let derived = squash_message(&ctx.plan, &commits, &ctx.conventions);
        let already = matches!(commits.as_slice(), [only] if only.message.trim() == derived.trim())
            && ws.is_one_commit(git, ctx.cancel).await?;
        let before = ws.head(git, ctx.cancel).await?;
        let mut message = derived.clone();
        // A re-run that did no new work: the remote has this very head, one commit or several.
        let pushed = ws.already_pushed(git, ctx.cancel).await?;
        let mut head = if pushed {
            if let [only] = commits.as_slice() {
                message.clone_from(&only.message);
            }
            ctx.out
                .line(
                    None,
                    &format!(
                        "[loop] {} is already pushed to {}/{}; keeping it as it is",
                        short(&before),
                        ws.forge.remote,
                        ws.branch
                    ),
                )
                .await;
            before.clone()
        } else if already {
            before.clone()
        } else {
            let generated = self
                .generated_squash_message(
                    &ctx.plan,
                    ctx.repository,
                    &commits,
                    &ctx.conventions,
                    None,
                )
                .await;
            let squashing = Instant::now();
            let head = match self
                .squash_with_retries(ctx, ws, &commits, generated, &derived)
                .await?
            {
                Ok((used, head)) => {
                    message = used;
                    head
                }
                Err(output) => {
                    self.block_on_commit_message(ctx, &output).await?;
                    return Ok(());
                }
            };
            let took = squashing.elapsed();
            ctx.timings.add_squash(took);
            ctx.out
                .line(
                    None,
                    &format!(
                        "[loop] squashed {} commits into {} in {}",
                        commits.len(),
                        short(&head),
                        timing::format(took)
                    ),
                )
                .await;
            head
        };
        // A red final check does not undo the squash: the work is on the branch, a BLOCKED task
        // says what failed, and the pull request opens as a draft for a person to look at.
        let mut final_failure = None;
        // The list the run started with: a task's edit to it is reported below, never run here.
        let list = ctx.config.final_validation.clone();
        if !list.commands.is_empty() {
            ctx.out
                .line(None, "[loop] final gate: validating the squashed head")
                .await;
            match self.run_list(ctx, &list, Stage::Final, None, None).await? {
                ListEnd::Passed => {}
                ListEnd::Failed(failure) => {
                    // On a kept pushed head the fix is a commit of its own, not the squash again.
                    let squash = (!pushed).then_some(message.as_str());
                    let (end, fixed_head) = self
                        .fix_after_final(ctx, ws, &list, failure, squash)
                        .await?;
                    if let Some(fixed_head) = fixed_head {
                        head = fixed_head;
                    }
                    match end {
                        ListEnd::Passed => {}
                        ListEnd::Failed(failure) => final_failure = Some(failure),
                        ListEnd::Cancelled => {
                            self.cancel_run(ctx).await?;
                            return Ok(());
                        }
                    }
                }
                ListEnd::Cancelled => {
                    self.cancel_run(ctx).await?;
                    return Ok(());
                }
            }
            ctx.gate.final_end(final_failure.is_none());
            if final_failure.is_none() {
                // The pass is keyed to the head's tree: a restack that keeps the tree keeps
                // the pass. Not being able to read the tree only means no pass is carried.
                match tree_of(&self.git, &ws.path, &head, ctx.cancel).await {
                    Ok(tree) => {
                        self.store.set_run_validated_tree(ctx.run.id, &tree).await?;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not read the validated head's tree");
                    }
                }
            }
        }
        let red_gate = match &final_failure {
            Some(failure) => Some(self.block_on_final(ctx, failure).await?),
            None => None,
        };
        // A branch that changes the loop's own lists says so in its pull request. A changed final
        // list (or a file that no longer parses) also holds the plan: the gate that passed this
        // branch is the old one.
        let changed = self.changed_lists(ctx, ws, &head).await;
        let holds = changed
            .as_ref()
            .map_or(true, |changes| changes.iter().any(ListChange::is_final));
        let red_gate = if holds {
            let held = self.block_on_final_change(ctx).await?;
            Some(red_gate.map_or_else(|| held.clone(), |red| format!("{red}; {held}")))
        } else {
            red_gate
        };
        let tasks = self.body_tasks(ctx, &commits).await?;
        self.write_caveats(ctx, &tasks).await;
        let (title, body) = self
            .pull_request_text(ctx, ws, &commits, &tasks, &message, &head)
            .await?;
        let body = match list_change_notice(&changed, holds) {
            Some(notice) => format!("{notice}\n\n{body}"),
            None => body,
        };
        let body = match reported {
            Some(block) => format!("{}\n\n{body}", block.notice(&ws.path)),
            None => body,
        };
        let body = match &fetch_note {
            Some(note) => format!("{body}\n\n{note}"),
            None => body,
        };
        let body = format!(
            "{body}\n\nOpened by [OpenThrottle](https://openthrottle.ai) - OT Loop (run {}).",
            ctx.run.id
        );
        let resolved = &ws.forge;
        let request = PullRequestRequest {
            kind: resolved.kind,
            worktree: ws.path.clone(),
            remote: resolved.remote.clone(),
            branch: ws.branch.clone(),
            base: branch_name_of(&ws.base, &resolved.remote).to_owned(),
            // Every loop pull request is a draft, whatever `sourceControl.draft` says: that
            // setting is for pull requests a person opens from the app (OT plan 01a26736).
            draft: true,
            head_sha: head.clone(),
            own_history,
            recorded_heads: self
                .store
                .list_runs(ctx.run.plan_id)
                .await?
                .into_iter()
                .filter_map(|run| Some((run.head_sha?, run.pr_number)))
                .collect(),
            title,
            body,
        };
        if request.branch == request.base {
            // Never push the base branch itself.
            let reason = format!(
                "the run's branch {:?} is its pull request's base",
                request.branch
            );
            self.settle(ctx, RunStatus::Failed, Some(&head), None, &failed(reason))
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
                self.note_unshipped(ctx.plan.id, None).await?;
                if red_gate.is_none() && reported.is_none() {
                    self.complete_plan(ctx).await?;
                }
                let (status, reason) = match reported {
                    Some(block) => (RunStatus::Failed, block.run_reason(red_gate.as_deref())),
                    None => (RunStatus::Completed, red_gate.unwrap_or_default()),
                };
                self.settle(
                    ctx,
                    status,
                    Some(&head),
                    Some((number, url.as_deref())),
                    &reason,
                )
                .await?;
                self.flag_trust(ctx, &tasks).await;
                Ok(())
            }
            Err(ForgeError::Cancelled) => Err(Stop::LeaseLost),
            Err(ForgeError::Failed(why)) => {
                let reason = format!("could not open the pull request: {why}");
                // The tasks stay as they are: their work is committed, only not shipped.
                let note = summary::unshipped_note(&ws.branch, &head, &ws.path, &reason);
                self.note_unshipped(ctx.plan.id, Some(&note)).await?;
                self.settle(ctx, RunStatus::Failed, Some(&head), None, &failed(reason))
                    .await?;
                self.flag_trust(ctx, &tasks).await;
                Ok(())
            }
        }
    }

    /// Before the push: when the remote's branch of this name is the head of one of the plan's
    /// merged or closed pull requests ([`spent_pull_request`]), move the run's commits to a free
    /// name and ship from there. The remote branch is left as it is. This also unsticks a plan
    /// whose earlier run committed on such a name and was refused the push.
    async fn leave_spent_branch(&self, ctx: &Ctx<'_>, ws: &mut Workspace) -> Result<(), Stop> {
        let git = &self.git;
        let spent = spent_pull_request(
            &self.store,
            git,
            ws.forge.forge.as_ref(),
            &ws.primary,
            &ws.forge.remote,
            ctx.run.plan_id,
            &ws.branch,
            ctx.cancel,
        )
        .await?;
        let Some(number) = spent else {
            return Ok(());
        };
        let old = ws.branch.clone();
        let locked = ot_git::lock_repository(&ws.primary, ctx.cancel).await?;
        let new = free_branch(git, &ws.primary, &ws.forge.remote, &old, ctx.cancel).await?;
        // The new name first, and recorded before the old one goes: stopped anywhere in
        // between, the commits are still under a name a run row has.
        git.run(&ws.path, &["branch", &new, &old], ctx.cancel)
            .await?;
        self.store.set_run_branch(ctx.run.id, &new).await?;
        // Renames the old branch onto its copy, taking the worktree's HEAD with it.
        git.run(&ws.path, &["branch", "-M", &old, &new], ctx.cancel)
            .await?;
        let (repository, _) = self.repository(&ctx.plan).await?;
        self.store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Worktree,
                path: ws.path.to_string_lossy().into_owned(),
                branch: Some(new.clone()),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: true,
            })
            .await?;
        drop(locked);
        ctx.out
            .line(
                None,
                &format!(
                    "[loop] {}/{old} belongs to pull request #{number}, which is no longer open: \
                     moved the branch's commits to {new}",
                    ws.forge.remote
                ),
            )
            .await;
        ws.branch = new;
        Ok(())
    }

    /// At finish, before the squash: fetch the base branch and rebase the branch onto its tip
    /// (see [`Workspace::refresh`]), and make that tip the run's base on the row and in `ws`, so
    /// the squash, the final gate and the pull request work from it. A failed fetch (offline)
    /// carries on from the run's base and returns a note for the pull request body. A conflict
    /// was aborted by `refresh`; the caller blocks the plan.
    async fn refresh_for_finish(
        &self,
        ctx: &Ctx<'_>,
        ws: &mut Workspace,
    ) -> Result<FinishRefresh, Stop> {
        let git = &self.git;
        // A branch with an open pull request has pushed commits, and the loop pushes without
        // force: it keeps the base it has. `/rebase` moves it. A merged or closed one holds
        // nothing.
        let runs = self.store.list_runs(ctx.run.plan_id).await?;
        let mut asked = Vec::new();
        for run in &runs {
            let Some(number) = run.pr_number else {
                continue;
            };
            if run.id == ctx.run.id
                || run.branch.as_deref() != Some(ws.branch.as_str())
                || asked.contains(&number)
            {
                continue;
            }
            asked.push(number);
            let pull = ws
                .forge
                .forge
                .pull_request(&ws.primary, number, ctx.cancel)
                .await
                .map_err(|source| Stop::from(UnshippedError::Forge { number, source }))?;
            if pull.state != PullRequestState::Open {
                continue;
            }
            ctx.out
                .line(
                    None,
                    &format!(
                        "[loop] kept the base {} ({}): run {} already pushed this branch to PR \
                         #{number}, which is open, and a rebase would need a force push",
                        ws.base,
                        short(&ws.base_sha),
                        run.id
                    ),
                )
                .await;
            // Merged into the branch since (by hand, or with the forge's update button), the base's
            // newer commits must not pass for the branch's own.
            match ws.fetch_base(git, ctx.cancel).await {
                Err(GitError::Cancelled) => return Err(Stop::LeaseLost),
                other => other?,
            }
            return Ok(FinishRefresh::Went {
                note: None,
                rebased: false,
            });
        }
        let (refreshed, fetch_failure) = match ws.refresh_noting(git, true, ctx.cancel).await {
            Err(GitError::Cancelled) => return Err(Stop::LeaseLost),
            Err(err) => {
                let note = format!(
                    "Could not fetch the base branch `{}` when this pull request was made, so it \
                     is built on `{}`, the base the run had; it may be behind the base branch.",
                    ws.base,
                    short(&ws.base_sha)
                );
                ctx.out
                    .line(
                        None,
                        &format!(
                            "[loop] could not fetch the base branch {}, so the squash and the \
                             pull request are on the run's base {}: {err}",
                            ws.base,
                            short(&ws.base_sha)
                        ),
                    )
                    .await;
                return Ok(FinishRefresh::Went {
                    note: Some(note),
                    rebased: false,
                });
            }
            Ok(done) => done,
        };
        // A conflict that was not resolved returns below.
        let rebased = !matches!(refreshed, worktree::Refreshed::UpToDate { .. });
        let line = match refreshed {
            worktree::Refreshed::UpToDate { base, base_sha } => {
                let newer = base_sha != ws.base_sha
                    && ot_git::is_ancestor(git, &ws.path, &ws.base_sha, &base_sha, ctx.cancel)
                        .await?;
                if newer {
                    self.store
                        .set_run_base(ctx.run.id, &base, &base_sha)
                        .await?;
                    ws.base = base;
                    ws.base_sha = base_sha;
                }
                format!(
                    "[loop] the branch is already on {} ({})",
                    ws.base,
                    short(&ws.base_sha)
                )
            }
            worktree::Refreshed::Rebased {
                base,
                base_sha,
                from,
                head,
            } => {
                self.store
                    .set_run_base(ctx.run.id, &base, &base_sha)
                    .await?;
                ws.base = base;
                ws.base_sha = base_sha;
                format!(
                    "[loop] rebased the branch's commits from {} onto {} ({}), now the run's \
                     base; the branch is at {}",
                    short(&from),
                    ws.base,
                    short(&ws.base_sha),
                    short(&head)
                )
            }
            worktree::Refreshed::Conflict {
                base,
                base_sha,
                output,
            } => {
                ctx.out
                    .line(
                        None,
                        &format!(
                            "[loop] rebasing onto {base} ({}) conflicted; an agent turn resolves it",
                            short(&base_sha)
                        ),
                    )
                    .await;
                let resolved = self
                    .resolve_rebase_conflict(ctx, ws, &base, &base_sha, &output)
                    .await?;
                match resolved {
                    Ok(head) => {
                        self.store
                            .set_run_base(ctx.run.id, &base, &base_sha)
                            .await?;
                        ws.base = base;
                        ws.base_sha = base_sha;
                        format!(
                            "[loop] the agent resolved the rebase onto {} ({}); the branch is at {}",
                            ws.base,
                            short(&ws.base_sha),
                            short(&head)
                        )
                    }
                    Err(output) => {
                        ctx.out
                            .line(
                                None,
                                &format!(
                                    "[loop] the rebase onto {base} ({}) was not resolved and was \
                                     aborted",
                                    short(&base_sha)
                                ),
                            )
                            .await;
                        return Ok(FinishRefresh::Conflicted { base, output });
                    }
                }
            }
        };
        let mut note = None;
        let mut line = line;
        if let Some(why) = fetch_failure {
            line = format!(
                "{line}\n[loop] could not fetch the base branch, so that is the latest this \
                 machine had: {}",
                reason_line(&why)
            );
            note = Some(format!(
                "Could not fetch the base branch `{}` when this pull request was made, so it is \
                 built on `{}`, the latest this machine had; it may be behind the base branch.",
                ws.base,
                short(&ws.base_sha)
            ));
        }
        ctx.out.line(None, &line).await;
        Ok(FinishRefresh::Went { note, rebased })
    }

    /// The finish's rebase conflicted: add a `BLOCKED` task holding the conflict output, block
    /// the plan and settle the run `FAILED`. Nothing is pushed.
    /// A stopped finish rebase onto `base` (at `base_sha`): one turn in the last worked task's
    /// session resolves it. `Ok(head)` when no rebase is in progress and the branch has the base
    /// tip. Otherwise (the turn failed, hit a usage limit, replied `BLOCKED:` or left the rebase
    /// unfinished) the rebase is aborted and the conflict output, with the conflicted files, comes
    /// back as `Err`.
    async fn resolve_rebase_conflict(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        base: &str,
        base_sha: &str,
        output: &str,
    ) -> Result<Result<String, String>, Stop> {
        let git = &self.git;
        let files = ws.conflicted_files(git, ctx.cancel).await?;
        let listed = if files.is_empty() {
            output.to_owned()
        } else {
            format!("conflicted files: {}\n{output}", files.join(", "))
        };
        let tasks = self.store.list_tasks(ctx.plan.id).await?;
        let done: Vec<Task> = tasks
            .into_iter()
            .filter(|t| t.status == WorkStatus::Completed)
            .collect();
        let Some(fixer) = Self::gate_fixer(ctx, &done) else {
            ws.abort_rebase(git, ctx.cancel).await?;
            return Ok(Err(listed));
        };
        let task_id = fixer.task.id;
        let session = fixer
            .session_id
            .clone()
            .map_or_else(|| Session::New(Uuid::now_v7()), Session::Resume);
        let ask = Ask {
            model: fixer.model.as_deref(),
            effort: fixer.effort.as_deref(),
        };
        let prompt = rebase_conflict_prompt(&ctx.plan.title, base, base_sha, &files, output);
        // A finish-stage fix by the gate's fixer, after every attempt ended: recorded as the
        // final gate's fix turns are, so its cost is not lost.
        let turn = self
            .turn(ctx, task_id, TaskTurnKind::FinalFix, session, prompt, ask)
            .await?;
        let failure = if turn.cancelled {
            ws.abort_rebase(git, ctx.cancel).await?;
            return Err(Stop::Fail("cancelled".to_owned()));
        } else if turn.timed_out {
            Some("the agent's turn hit its time limit")
        } else if let Some(reason) = turn.limit.as_deref() {
            Some(reason)
        } else if !matches!(turn.outcome, Outcome::Success) {
            Some("the agent's turn did not finish")
        } else if turn.result.as_deref().and_then(blocked_reply).is_some() {
            Some("the agent replied BLOCKED")
        } else if ws.rebase_in_progress(git, ctx.cancel).await? {
            Some("the rebase is still in progress")
        } else if !ot_git::is_ancestor(git, &ws.path, base_sha, "HEAD", ctx.cancel).await? {
            Some("the branch does not contain the base tip")
        } else {
            None
        };
        if let Some(why) = failure {
            ctx.out.line(Some(task_id), &format!("[loop] {why}")).await;
            if ws.rebase_in_progress(git, ctx.cancel).await? {
                ws.abort_rebase(git, ctx.cancel).await?;
            }
            self.park(ctx, ws, "rebase conflict").await?;
            return Ok(Err(listed));
        }
        Ok(Ok(ws.head(git, ctx.cancel).await?))
    }

    async fn block_on_rebase(&self, ctx: &Ctx<'_>, base: &str, output: &str) -> Result<(), Stop> {
        let title = format!("Rebase onto {base} conflicted");
        let summary = blocked_summary(
            &format!(
                "rebasing the branch onto the latest {base} conflicted, and the rebase was \
                 aborted:\n{}",
                tail(output, VALIDATION_TAIL)
            ),
            &ctx.ws.path,
            "",
        );
        let mut task = NewTask::new(ctx.plan.id, &title);
        task.description = Some(
            "The branch could not be rebased onto the latest base branch before the pull \
             request. Nothing was pushed: rebase by hand and resolve the conflicts."
                .to_owned(),
        );
        let created = self
            .store
            .create_tasks(vec![TaskDraft {
                task,
                status: Some(WorkStatus::Blocked),
                summary: Some(summary.clone()),
            }])
            .await?;
        ctx.out
            .line(
                created.first().map(|task| task.id),
                &format!("[loop] {title}; the plan is blocked"),
            )
            .await;
        self.store
            .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
            .await?;
        let reason = format!("{title}: {}", reason_line(&summary));
        self.settle(ctx, RunStatus::Failed, None, None, &reason)
            .await?;
        Ok(())
    }

    /// A red final gate: an agent gets up to [`FINAL_FIX_ATTEMPTS`] fix turns, all in one session
    /// (the last worked task's, see [`Self::gate_fixer`]), each with the gate's latest output.
    /// After a turn the fix is committed like that task's work (same `Plan-Id`/`Task-Id`
    /// footers), the branch is squashed again into `message`, and the gate runs again. With no
    /// `message` the head was already pushed: the fixes become one commit on top of it, under the
    /// latest fix's own message. A turn that leaves nothing to commit may still have fixed the
    /// gate through ignored files (generated ones, say), so the gate runs again on the head as it
    /// is; the turn uses up its attempt like any other. Returns how the gate ended and the new
    /// head, `None` when no fix was committed: the caller's head stands, even on a pass. When the
    /// gate stays red, or a turn cannot fix it (it failed, hit a usage limit, rebased, or the
    /// commit was refused), the latest failure comes back and the caller blocks the plan.
    async fn fix_after_final(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        list: &CommandList,
        mut failure: String,
        message: Option<&str>,
    ) -> Result<(ListEnd, Option<String>), Stop> {
        let tasks = self.store.list_tasks(ctx.plan.id).await?;
        let done: Vec<Task> = tasks
            .into_iter()
            .filter(|t| t.status == WorkStatus::Completed)
            .collect();
        let Some(mut fixer) = Self::gate_fixer(ctx, &done) else {
            return Ok((ListEnd::Failed(failure), None));
        };
        let task_id = fixer.task.id;
        let mut head = None;
        for attempt in 1..=FINAL_FIX_ATTEMPTS {
            ctx.out
                .line(
                    Some(task_id),
                    &format!(
                        "[loop] the final gate failed; fix attempt {attempt} of {FINAL_FIX_ATTEMPTS}"
                    ),
                )
                .await;
            ctx.gate.final_fix_turn();
            let start = ws.head(&self.git, ctx.cancel).await?;
            let session = fixer
                .session_id
                .clone()
                .map_or_else(|| Session::New(Uuid::now_v7()), Session::Resume);
            let ask = Ask {
                model: fixer.model.as_deref(),
                effort: fixer.effort.as_deref(),
            };
            let prompt = final_fix_prompt(&ctx.plan.title, &done, &failure);
            let turn = self
                .turn(ctx, task_id, TaskTurnKind::FinalFix, session, prompt, ask)
                .await?;
            if turn.cancelled {
                return Ok((ListEnd::Cancelled, head));
            }
            if let Some(reason) = turn.limit.clone() {
                // The blocked task's summary leads with the limit, then the gate's output.
                self.park(ctx, ws, "fix attempt").await?;
                let blocked = format!("{reason}; the final gate is still red:\n{failure}");
                return Ok((ListEnd::Failed(blocked), head));
            }
            if !matches!(turn.outcome, Outcome::Success) {
                ctx.out
                    .line(
                        Some(task_id),
                        "[loop] the fix attempt did not finish; the plan is blocked",
                    )
                    .await;
                self.park(ctx, ws, "fix attempt").await?;
                return Ok((ListEnd::Failed(failure), head));
            }
            match self.commit_fix(ctx, ws, &fixer.task, &start).await? {
                FixCommit::Committed => {
                    let squashing = Instant::now();
                    let message = match message {
                        Some(message) => message.to_owned(),
                        None => ws.head_message(&self.git, ctx.cancel).await?,
                    };
                    head = Some(ws.squash(&self.git, &message, ctx.cancel).await?);
                    ctx.timings.add_squash(squashing.elapsed());
                    ctx.out
                        .line(None, "[loop] final gate: validating the fixed head")
                        .await;
                }
                FixCommit::NothingToCommit => {
                    ctx.out
                        .line(
                            Some(task_id),
                            &format!(
                                "[loop] the fix attempt changed no tracked file; running the \
                                 final gate again on {}",
                                short(&start)
                            ),
                        )
                        .await;
                }
                FixCommit::Unusable => return Ok((ListEnd::Failed(failure), head)),
            }
            fixer.session_id = turn.session_id.clone().or(fixer.session_id);
            match self.run_list(ctx, list, Stage::Final, None, None).await? {
                ListEnd::Failed(next) => {
                    self.record_turn_check(&turn, TurnCheck::Failed).await;
                    failure = next;
                }
                ListEnd::Passed => {
                    self.record_turn_check(&turn, TurnCheck::Passed).await;
                    return Ok((ListEnd::Passed, head));
                }
                end => return Ok((end, head)),
            }
        }
        Ok((ListEnd::Failed(failure), head))
    }

    /// Who fixes a red final gate: the last task this attempt worked, with its agent session. An
    /// attempt that worked none (every task was already `COMPLETED`) takes the plan's last
    /// completed task of `done` and starts a new session on the model that task runs on. `None`
    /// for a plan with no completed task.
    fn gate_fixer(ctx: &Ctx<'_>, done: &[Task]) -> Option<LastWorked> {
        if let Some(last) = &ctx.last_worked {
            return Some(last.clone());
        }
        // An earlier run's "Final validation failed" task, since marked done, was never worked.
        let task = done
            .iter()
            .rev()
            .find(|t| t.title != FINAL_FAILED_TITLE)
            .or_else(|| done.last())?;
        let choice = Self::model_for(ctx, task);
        Some(LastWorked {
            task: task.clone(),
            session_id: None,
            model: choice.model,
            effort: Self::effort_for(ctx, choice.effort),
        })
    }

    /// Commit what a final gate's fix turn left in the tree, as `task`'s work; `start` is the head
    /// the turn began from, and HEAD is still there on [`FixCommit::NothingToCommit`]. That case
    /// is decided before the commit-msg hook sees a message, so a hook cannot refuse a commit
    /// nobody makes. [`FixCommit::Unusable`] comes with its reason in the plan output.
    async fn commit_fix(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        task: &Task,
        start: &str,
    ) -> Result<FixCommit, Stop> {
        let git = &self.git;
        let task_id = Some(task.id);
        match ws.uncommit_since(git, start, ctx.cancel).await? {
            worktree::Uncommitted::Nothing => {}
            worktree::Uncommitted::Undone => {
                ctx.out
                    .line(
                        task_id,
                        "[loop] the agent committed on its own; its commits were undone (changes kept)",
                    )
                    .await;
            }
            worktree::Uncommitted::Rebased { .. } => {
                ctx.out
                    .line(
                        task_id,
                        "[loop] the agent rebased the branch during the fix attempt; the plan is blocked",
                    )
                    .await;
                return Ok(FixCommit::Unusable);
            }
        }
        if !ws.dirty(git, ctx.cancel).await? {
            return Ok(FixCommit::NothingToCommit);
        }
        let paths = ws.dirty_paths(git, ctx.cancel).await;
        let message = task_message(&ctx.plan, task, &ctx.conventions, &paths);
        match self
            .commit_checked(
                ctx,
                ws,
                task_id,
                commit_type(task.category.as_deref()),
                message,
            )
            .await?
        {
            Committed::Sha(sha) => {
                self.record_commit(ctx, ws, task.id, &sha).await?;
                ctx.out
                    .line(
                        task_id,
                        &format!("[loop] committed the fix {}", short(&sha)),
                    )
                    .await;
                Ok(FixCommit::Committed)
            }
            Committed::Nothing => Ok(FixCommit::NothingToCommit),
            Committed::Refused(output) => {
                ctx.out
                    .line(
                        task_id,
                        &format!(
                            "[loop] the fix's commit was refused; the plan is blocked:\n{}",
                            tail(&output, 20)
                        ),
                    )
                    .await;
                self.park(ctx, ws, "refused fix").await?;
                Ok(FixCommit::Unusable)
            }
            Committed::MessageRefused(output) => {
                ctx.out
                    .line(
                        task_id,
                        &format!(
                            "[loop] {}; the plan is blocked",
                            commit_message_blocked(&output)
                        ),
                    )
                    .await;
                self.park(ctx, ws, "refused fix message").await?;
                Ok(FixCommit::Unusable)
            }
        }
    }

    /// Record `sha` as the task's work, so its diff can be shown after the squash. The commit has
    /// landed either way: a ref git will not write is only logged.
    async fn record_commit(
        &self,
        ctx: &Ctx<'_>,
        ws: &Workspace,
        task_id: TaskId,
        sha: &str,
    ) -> Result<(), Stop> {
        match ws
            .keep_task_commit(&self.git, task_id, sha, ctx.cancel)
            .await
        {
            Ok(()) => {}
            Err(GitError::Cancelled) => return Err(GitError::Cancelled.into()),
            Err(err) => {
                tracing::warn!(task = %task_id, %sha, %err, "could not keep the task's commit");
            }
        }
        self.store
            .record_task_commit(ctx.plan.id, task_id, Some(ctx.run.id), ctx.repository, sha)
            .await?;
        Ok(())
    }

    /// Record the branch's task commits that have no row: otd can die between a commit and its
    /// row. A commit naming several tasks (a squash) is no one task's, and a task with a row for
    /// every commit it has here is left alone, since a rebase gives its commits new names.
    async fn record_landed(&self, ctx: &Ctx<'_>, ws: &Workspace) -> Result<(), Stop> {
        let mut landed: Vec<(TaskId, String)> = Vec::new();
        for commit in ws.commits(&self.git, ctx.cancel).await? {
            if let [task_id] = parse_commit_footers(&commit.message).task_ids[..] {
                landed.push((task_id, commit.sha));
            }
        }
        for task in self.store.list_tasks(ctx.plan.id).await? {
            let here: Vec<&str> = landed
                .iter()
                .filter(|(id, _)| *id == task.id)
                .map(|(_, sha)| sha.as_str())
                .collect();
            if here.is_empty() {
                continue;
            }
            let recorded = self.store.task_commits(task.id).await?;
            if recorded.len() >= here.len() {
                continue;
            }
            for sha in here {
                if !recorded.iter().any(|known| known.sha == sha) {
                    self.record_commit(ctx, ws, task.id, sha).await?;
                }
            }
        }
        Ok(())
    }

    /// The plan's effective project context as its prompts carry it, its repository files read
    /// from the run's worktree. Empty for a plan with no project.
    async fn project_context(&self, ctx: &Ctx<'_>) -> Result<Vec<PromptContext>, Stop> {
        let items = self.store.effective_context(ctx.plan.id).await?;
        let mut media = HashMap::new();
        for item in &items {
            match &item.source {
                ContextSource::Visual { visual_id } => {
                    let id = visual_id.strip_prefix("ot-visual:").unwrap_or(visual_id);
                    let html = self.store.get_visual(id).await?;
                    media.insert(item.id, ContextMedia::Html(html));
                }
                ContextSource::Authored {
                    has_image: true, ..
                } => {
                    if let Some(image) = self.store.get_context_image(item.id).await? {
                        media.insert(item.id, ContextMedia::Image(image));
                    }
                }
                _ => {}
            }
        }
        let (repository, worktree) = (ctx.repository, ctx.ws.path.clone());
        let renderer = self.visual_renderer.clone();
        tokio::task::spawn_blocking(move || {
            resolve_context(items, repository, &worktree, &media, renderer.as_deref())
        })
        .await
        .map_err(|err| Stop::Fail(format!("could not read the project context: {err}")))
    }

    /// Put an uncommitted leftover of a failed fix attempt aside, so the branch is clean.
    async fn park(&self, ctx: &Ctx<'_>, ws: &Workspace, what: &str) -> Result<(), Stop> {
        let name = format!("ot-loop run {} {what}", ctx.run.id);
        if ws.stash(&self.git, &name, ctx.cancel).await? {
            ctx.out
                .line(None, &format!("[loop] stashed the leftovers as {name:?}"))
                .await;
        }
        Ok(())
    }

    /// A red final check: add a `BLOCKED` task "Final validation failed" at the end of the plan
    /// with the output tail, and end the plan `BLOCKED`. Returns the reason the run settles
    /// with. The task is created here, in the run, so it exists whether or not the pull request
    /// then opens.
    async fn block_on_final(&self, ctx: &Ctx<'_>, failure: &str) -> Result<String, Stop> {
        let summary = blocked_summary(failure, &ctx.ws.path, "");
        let mut task = NewTask::new(ctx.plan.id, FINAL_FAILED_TITLE);
        task.description = Some(
            "The final validation commands failed on the squashed head. The branch is kept as \
             it is and its pull request is a draft: fix what the output reports."
                .to_owned(),
        );
        let created = self
            .store
            .create_tasks(vec![TaskDraft {
                task,
                status: Some(WorkStatus::Blocked),
                summary: Some(summary),
            }])
            .await?;
        let id = created.first().map(|task| task.id);
        ctx.out
            .line(
                id,
                &format!("[loop] {FINAL_FAILED_TITLE}; the plan is blocked"),
            )
            .await;
        self.store
            .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
            .await?;
        Ok(format!("final validation failed: {}", reason_line(failure)))
    }

    /// Hold the plan for a person to review a branch's new final validation commands: a
    /// `BLOCKED` task says so and the plan goes `BLOCKED`, so its pull request stays a draft
    /// until the task is closed. Returns the run's reason.
    async fn block_on_final_change(&self, ctx: &Ctx<'_>) -> Result<String, Stop> {
        let mut task = NewTask::new(ctx.plan.id, FINAL_CHANGED_TITLE);
        task.description = Some(format!(
            "This run's branch changes `finalValidation` in {CONFIG_PATH}, but the final gate that \
             passed it ran the commands approved when the run started. Read the new commands in \
             the pull request body and keep the pull request a draft until you are happy with \
             them. After it merges, approve them on {FILE_APPROVAL_PLACE}, then complete this \
             task."
        ));
        let created = self
            .store
            .create_tasks(vec![TaskDraft {
                task,
                status: Some(WorkStatus::Blocked),
                summary: Some(
                    "BLOCKED: waiting for a person to review the new final validation commands."
                        .to_owned(),
                ),
            }])
            .await?;
        let id = created.first().map(|task| task.id);
        ctx.out
            .line(
                id,
                &format!("[loop] {FINAL_CHANGED_TITLE}; the plan is blocked"),
            )
            .await;
        self.store
            .update_plan(ctx.plan.id, plan_status(WorkStatus::Blocked))
            .await?;
        Ok(
            "the final validation commands changed: review them before the pull request is \
            marked ready"
                .to_owned(),
        )
    }

    /// Set the plan's note of unshipped work, or with `None` take it off. The note sits below
    /// whatever else the summary says, which is kept.
    async fn note_unshipped(
        &self,
        plan_id: ot_store::domain::PlanId,
        note: Option<&str>,
    ) -> Result<(), StoreError> {
        let Some(plan) = self.store.get_plan(plan_id).await? else {
            return Ok(());
        };
        let current = plan.summary.unwrap_or_default();
        let kept = summary::without_unshipped_note(&current);
        let next = match note {
            Some(note) if kept.is_empty() => note.to_owned(),
            Some(note) => format!("{kept}\n\n{note}"),
            // No note to take off: leave the summary exactly as written.
            None if kept == current.trim() => return Ok(()),
            None => kept,
        };
        let patch = PlanPatch {
            summary: if next.is_empty() {
                Patch::Clear
            } else {
                Patch::Set(next)
            },
            ..PlanPatch::default()
        };
        self.store.update_plan(plan_id, patch).await?;
        Ok(())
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

/// Race-and-judge (OT plan 01a24a2c): one task on several drivers, the best result continues the
/// plan. See [`crate::race`] for the scoring.
impl Inner {
    /// Work `task` as a race: every candidate gets its own worktree and branch from the task's
    /// start, one agent turn and the repository's validation; the winner's commit is
    /// fast-forwarded onto the run's branch and the scores go to the plan output.
    async fn race_task(
        &self,
        ctx: &mut Ctx<'_>,
        task: &Task,
        race: &RaceConfig,
    ) -> Result<TaskEnd, Stop> {
        let git = &self.git;
        let cancel = ctx.cancel;
        let session = self
            .store
            .begin_task_session(ctx.plan.id, task.id, None)
            .await?;
        self.begin_attempt(
            ctx,
            task,
            session.id,
            TaskAttemptKind::Race,
            None,
            Ask {
                model: None,
                effort: ctx.config.effort.as_deref(),
            },
        )
        .await;
        let done: Vec<Task> = self
            .store
            .list_tasks(ctx.plan.id)
            .await?
            .into_iter()
            .filter(|t| t.status == WorkStatus::Completed)
            .collect();
        let prompt = build_prompt(PromptInput {
            plan: &ctx.plan,
            context: ctx.context.as_deref().unwrap_or_default(),
            task,
            done: &done,
            messages: &[],
            validation: &ctx.config.validation.commands,
            final_validation: &[],
            answers_review: false,
            // A race candidate gets no screenshot folder, so it is not offered the commands.
            verify: None,
        });
        let start = ctx.ws.head(git, cancel).await?;
        ctx.out
            .line(
                Some(task.id),
                &format!(
                    "[race] racing {} candidates on: {} (race cap ${:.2})",
                    race.candidates.len(),
                    task.title.trim(),
                    race.max_cost_micros as f64 / 1_000_000.0
                ),
            )
            .await;
        let report = {
            let shared: &Ctx<'_> = ctx;
            run_race(race, |index, candidate, budget| {
                let (prompt, start, budget) = (&prompt, &start, budget);
                async move {
                    self.race_candidate(
                        shared, task, race, index, candidate, &budget, prompt, start,
                    )
                    .await
                }
            })
            .await
        };
        if cancel.is_cancelled() {
            return Err(Stop::LeaseLost);
        }
        ctx.timings.add_cost(Some(report.spent_usd));
        ctx.out.lines(Some(task.id), report.lines()).await;
        if race.tiebreak == Tiebreak::Grader && race::tied_on_size(&report.results) {
            ctx.out
                .line(
                    Some(task.id),
                    "[race] the grader tiebreak is not calibrated (kappa 0.25 against 0.6); the \
                     cheapest candidate won the tie",
                )
                .await;
        }
        let Verdict::Winner(winner) = &report.verdict else {
            let Verdict::Blocked(why) = &report.verdict else {
                unreachable!("a verdict is a winner or blocked");
            };
            let reason = format!("race: {why}\n{}", report.lines().join("\n"));
            return self.block(ctx, task, session.id, &reason).await;
        };
        let won = &report.results[*winner];
        if let Ok(index) = u32::try_from(*winner) {
            ctx.attempt.set_winner(index);
        }
        ctx.attempt.note_model(won.candidate.model.as_deref());
        match won.validation {
            Validation::Passed => ctx.attempt.set_check(TaskCheckOutcome::Passed),
            Validation::Failed(_) => ctx.attempt.set_check(TaskCheckOutcome::Failed),
            Validation::NoCommands | Validation::NotRun => {}
        }
        let sha = won.sha.clone().unwrap_or_default();
        git.run(&ctx.ws.path, &["merge", "--ff-only", &sha], cancel)
            .await?;
        self.record_commit(ctx, &ctx.ws, task.id, &sha).await?;
        ctx.out
            .line(Some(task.id), &format!("[loop] committed {}", short(&sha)))
            .await;
        for (index, result) in report.results.iter().enumerate() {
            self.race_cleanup(ctx, task, race, index, result, index == *winner)
                .await;
        }
        self.end_attempt(ctx, session.id, AttemptEnding::Committed)
            .await;
        self.store.end_session(session.id).await?;
        ctx.last_worked = Some(LastWorked {
            task: task.clone(),
            session_id: None,
            model: won.candidate.model.clone(),
            effort: ctx.config.effort.clone(),
        });
        let summary = cut(
            &format!(
                "Raced {} candidates; {} won.\n{}",
                report.results.len(),
                won.candidate.label(),
                report.lines().join("\n")
            ),
            MAX_SUMMARY,
        );
        let left = self
            .store
            .finish_task_turn(task.id, ctx.run.id, &summary, ctx.config.review_each_task)
            .await?;
        ctx.out
            .line(
                Some(task.id),
                &format!(
                    "[loop] task {}: {} ({})",
                    if left.is_none() {
                        "completed"
                    } else {
                        "worked"
                    },
                    task.title.trim(),
                    ctx.timings.task_summary()
                ),
            )
            .await;
        self.after_turn(ctx, task, left).await
    }

    /// One candidate: its worktree, setup, turn, validation and commit. Never fails the race: what
    /// went wrong is the candidate's [`Finish`].
    #[allow(clippy::too_many_arguments)]
    async fn race_candidate(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        race: &RaceConfig,
        index: usize,
        candidate: RaceCandidate,
        budget: &race::Budget,
        prompt: &str,
        start: &str,
    ) -> CandidateResult {
        let began = Instant::now();
        let mut result = CandidateResult::skipped(candidate.clone());
        let work = self.race_work(
            ctx,
            task,
            index,
            &candidate,
            budget,
            prompt,
            start,
            &mut result,
        );
        let ended = match race.timeout {
            Some(limit) => tokio::time::timeout(limit, work).await.ok(),
            None => Some(work.await),
        };
        match ended {
            Some(Ok(())) => {}
            Some(Err(why)) => result.finish = Finish::Failed(why),
            None => result.finish = Finish::TimedOut,
        }
        result.elapsed = began.elapsed();
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn race_work(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        index: usize,
        candidate: &RaceCandidate,
        budget: &race::Budget,
        prompt: &str,
        start: &str,
        result: &mut CandidateResult,
    ) -> Result<(), String> {
        let git = &self.git;
        let cancel = ctx.cancel;
        let stop = |err: Stop| match err {
            Stop::LeaseLost => "the run's lease was lost".to_owned(),
            Stop::Store(err) => err.to_string(),
            Stop::Fail(why) => why,
        };
        let driver = self
            .drivers
            .get(&candidate.driver)
            .ok_or_else(|| format!("no driver named {}", candidate.driver))?;
        // A sibling of the run's worktree, on its own branch from the task's start.
        let branch = format!("{}-race-{}", ctx.ws.branch, index + 1);
        let mut path = ctx.ws.path.clone().into_os_string();
        path.push(format!("-race-{}", index + 1));
        let path = PathBuf::from(path);
        {
            let _locked = ot_git::lock_repository(&ctx.ws.primary, cancel)
                .await
                .map_err(|err| err.to_string())?;
            // Before it gets a worktree: the others still race. After the lock, which is then the
            // first wait, so candidates start in their listed order.
            if let Some(why) = self
                .agent_refusal(ctx.repository, &candidate.driver)
                .await
                .map_err(|err| err.to_string())?
            {
                return Err(why);
            }
            git.run(&ctx.ws.primary, &["worktree", "prune"], cancel)
                .await
                .map_err(|err| err.to_string())?;
            // It holds the files the run's own worktree does.
            let patterns = ot_git::sparse_patterns(git, &ctx.ws.path, cancel)
                .await
                .map_err(|err| err.to_string())?;
            let new = ot_git::NewWorktree {
                primary: &ctx.ws.primary,
                path: &path,
                branch: &branch,
                base: start,
                sparse: patterns
                    .as_deref()
                    .map_or(ot_git::Sparse::Off, ot_git::Sparse::Patterns),
                fast_clone: self
                    .store
                    // Only the fast clone, which the project file never gives.
                    .resolve_worktree_settings(
                        Some(ctx.repository),
                        ot_store::domain::ProjectWorktreeDefaults::default(),
                        &self.config.worktree_defaults,
                    )
                    .await
                    .map_err(|err| err.to_string())?
                    .settings
                    .fast_clone
                    .then_some(ctx.repository),
            };
            ot_git::add_worktree(git, new, cancel)
                .await
                .map_err(|err| err.to_string())?;
        }
        result.branch = Some(branch.clone());
        let managed_ignored = worktree::managed_ignored(git, &path, cancel)
            .await
            .map_err(|err| err.to_string())?;
        let ws = Workspace {
            path,
            branch,
            managed_ignored,
            ..ctx.ws.clone()
        };
        let mut config = ctx.config.clone();
        config.race = None;
        config.model = candidate.model.clone();
        // No MCP servers, browser or hidden skills: a candidate is the driver on the bare task.
        let cctx = Ctx {
            run: ctx.run.clone(),
            plan: ctx.plan.clone(),
            config,
            repository: ctx.repository,
            driver: Arc::clone(&driver),
            ws,
            out: PlanOutput::new(self.store.clone(), ctx.plan.id),
            cancel,
            started: ctx.started,
            mcp: PreparedMcp::default(),
            browser: None,
            hidden_skills: Vec::new(),
            context: ctx.context.clone(),
            overrides: ctx.overrides.clone(),
            timings: Timings::for_candidate(&ctx.timings),
            last_worked: None,
            sessions: HashMap::new(),
            session_folders: SessionFolders::new(driver),
            announced_share: AtomicUsize::new(0),
            gate: GateLog::new(None),
            // A race candidate gets no screenshot folder: only the winner's work lands.
            verify: None,
            conventions: Arc::clone(&ctx.conventions),
            attempt: AttemptSlot::of(ctx.attempt.id()),
            candidate: Some((
                u32::try_from(index).unwrap_or(u32::MAX),
                candidate.driver.clone(),
            )),
        };
        if let Some(hooks) = &self.config.hooks
            && let Err(err) = hooks::write_settings(&cctx.ws.path, &hooks.ot_bin, None)
        {
            tracing::warn!(%err, "could not register the agent hooks in a race worktree");
        }
        let label = candidate.label();
        // The worktree's own setup, then the loop's, as the run's worktree had.
        let worktree_setup = self
            .worktree_setup(ctx.repository, &cctx.ws.path)
            .await
            .map_err(stop)?;
        for (stage, list) in [
            (Stage::WorktreeSetup, worktree_setup),
            (Stage::Setup, Some(cctx.config.setup.clone())),
        ] {
            let Some(list) = list.filter(|list| !list.commands.is_empty()) else {
                continue;
            };
            if let ListEnd::Failed(why) = self
                .run_list(&cctx, &list, stage, Some(task.id), None)
                .await
                .map_err(stop)?
            {
                return Err(format!("setup failed: {why}"));
            }
        }
        cctx.out
            .line(
                Some(task.id),
                &format!("[race] {label} started in {}", cctx.ws.path.display()),
            )
            .await;
        let ask = Ask {
            model: candidate.model.as_deref(),
            effort: cctx.config.effort.as_deref(),
        };
        let turn = self
            .turn(
                &cctx,
                task.id,
                TaskTurnKind::RaceCandidate,
                Session::New(Uuid::now_v7()),
                prompt.to_owned(),
                ask,
            )
            .await
            .map_err(stop)?;
        result.cost_usd = turn.cost_usd;
        match &turn.outcome {
            Outcome::Success => {}
            Outcome::Error { message } | Outcome::ContextOverflow { message } => {
                return Err(format!("the agent failed: {}", message.trim()));
            }
            Outcome::UsageLimited(_) => return Err("usage limit reached".to_owned()),
        }
        if let Some(blocked) = turn.result.as_deref().and_then(blocked_reply) {
            return Err(format!(
                "the agent reported the task blocked: {}",
                blocked.reason
            ));
        }
        // The cap is checked when a turn reports its cost: a turn cannot be stopped mid-way.
        if turn
            .cost_usd
            .is_some_and(|cost| budget.over_candidate_cap(cost))
        {
            result.finish = Finish::OverBudget;
            return Ok(());
        }
        // Validate before committing: a validation command may format in place, and what it
        // changes must land in the candidate's commit. A failed candidate still commits below, so
        // its diff survives under its race ref.
        // The list the run started with, as for a plain task.
        let list = cctx.config.validation.clone();
        result.validation = match list {
            list if list.commands.is_empty() => Validation::NoCommands,
            list => match self
                .validate(&cctx, &list, task.id, start)
                .await
                .map_err(stop)?
            {
                ListEnd::Passed => Validation::Passed,
                ListEnd::Failed(reason) => Validation::Failed(reason),
                ListEnd::Cancelled => Validation::Failed("cancelled".to_owned()),
            },
        };
        match result.validation {
            Validation::Passed => self.record_turn_check(&turn, TurnCheck::Passed).await,
            Validation::Failed(_) => self.record_turn_check(&turn, TurnCheck::Failed).await,
            Validation::NoCommands | Validation::NotRun => {}
        }
        let paths = cctx.ws.dirty_paths(git, cancel).await;
        let message = task_message(&ctx.plan, task, &ctx.conventions, &paths);
        match self
            .commit_checked(
                ctx,
                &cctx.ws,
                Some(task.id),
                commit_type(task.category.as_deref()),
                message,
            )
            .await
            .map_err(|e| e.to_string())?
        {
            Committed::Sha(sha) => {
                result.sha = Some(sha);
                result.finish = Finish::Committed;
            }
            Committed::Nothing => {
                result.finish = Finish::NoCommit;
                return Ok(());
            }
            Committed::Refused(output) => {
                return Err(format!("the commit was refused:\n{}", tail(&output, 20)));
            }
            Committed::MessageRefused(output) => return Err(commit_message_blocked(&output)),
        }
        let numstat = git
            .run(&cctx.ws.path, &["diff", "--numstat", start, "HEAD"], cancel)
            .await
            .map_err(|err| err.to_string())?;
        result.diff = DiffSize::from_numstat(&numstat);
        Ok(())
    }

    /// Keep a candidate's commit under `refs/openthrottle/race/<task>/<n>` (so its diff survives)
    /// and remove its worktree and branch, unless the race is `keepLosers`. Best effort.
    async fn race_cleanup(
        &self,
        ctx: &Ctx<'_>,
        task: &Task,
        race: &RaceConfig,
        index: usize,
        result: &race::CandidateResult,
        winner: bool,
    ) {
        let (Some(branch), Some(sha)) = (&result.branch, &result.sha) else {
            return;
        };
        let git = &self.git;
        let cancel = ctx.cancel;
        let primary = &ctx.ws.primary;
        if !winner {
            let name = format!("refs/openthrottle/race/{}/{}", task.id, index + 1);
            match git.run(primary, &["update-ref", &name, sha], cancel).await {
                Ok(_) => {
                    ctx.out
                        .line(
                            Some(task.id),
                            &format!("[race] {} kept as {name}", result.candidate.label()),
                        )
                        .await;
                }
                Err(err) => tracing::warn!(%err, "could not keep a race candidate's commit"),
            }
            if race.keep_losers {
                return;
            }
        }
        let mut path = ctx.ws.path.clone().into_os_string();
        path.push(format!("-race-{}", index + 1));
        let path = PathBuf::from(path);
        if let Err(err) =
            ot_git::remove_worktree(git, primary, &path.to_string_lossy(), true, cancel).await
        {
            tracing::warn!(%err, "could not remove a race worktree");
            return;
        }
        if let Err(err) = ot_git::delete_branch(git, primary, branch, true, cancel).await {
            tracing::warn!(%err, "could not delete a race branch");
        }
    }
}

/// Why a run with nothing to ship failed over `unshipped`, and the ways out.
fn unshipped_reason(unshipped: &UnshippedBranch) -> String {
    let UnshippedBranch {
        branch,
        head_sha,
        run_id,
        run_status,
        ..
    } = unshipped;
    // `settle_plan_run` only recovers a `FAILED` run.
    let ways_out = if *run_status == RunStatus::Failed {
        format!(
            "rerun the plan on that branch; or, if it was shipped by hand, record its pull \
             request with settle_plan_run on run {run_id}, or delete the branch"
        )
    } else {
        "rerun the plan on that branch, or delete the branch".to_owned()
    };
    format!(
        "no changes to ship, but run {run_id} left unshipped commits on branch {branch} (at {}): \
         {ways_out}",
        short(head_sha)
    )
}

/// `command` with `{taskStartSha}` replaced by `start`, shell-escaped; unchanged without one.
fn substitute(command: &str, start: Option<&str>) -> String {
    match start {
        Some(sha) => command.replace(TASK_START_SHA, &shell_quote(sha)),
        None => command.to_owned(),
    }
}

/// Run one command through `sh -c` in `dir` with exactly `env`. What it printed when it exits
/// zero; otherwise its exit code (`None` on a signal or a spawn failure, 124 on a timeout) and
/// the text to show.
pub(crate) async fn run_command(
    command: &str,
    timeout: Duration,
    dir: &Path,
    env: Vec<(OsString, OsString)>,
) -> Result<String, (Option<i32>, String)> {
    let mut child = Command::new("/bin/sh");
    child
        .env_clear()
        .envs(env)
        .arg("-c")
        .arg(command)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = async {
        let child = child.spawn()?;
        if let Some(pid) = child.id() {
            ot_agents::priority::yield_to_daemon(pid, false);
        }
        child.wait_with_output().await
    };
    match tokio::time::timeout(timeout, output).await {
        Err(_) => Err((Some(TIMEOUT_EXIT), format!("timed out after {timeout:?}"))),
        Ok(Err(err)) => Err((None, format!("could not run it: {err}"))),
        Ok(Ok(output)) => {
            let printed = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            if output.status.success() {
                Ok(printed)
            } else {
                Err((output.status.code(), printed))
            }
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
        let started = AtomicBool::new(false);
        let (reason, retryable) = match inner
            .execute(
                payload.plan_id,
                payload.run_id,
                payload.overrides,
                &cancel,
                &started,
            )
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
            // No further attempt will settle the run, so do it here, after the plan goes back
            // (see `PlanRunner::settle`).
            if started.load(Ordering::Acquire)
                && let Err(err) = park_plan(&inner.store, payload.plan_id).await
            {
                tracing::error!(plan_id = %payload.plan_id, %err, "could not put the plan back to pending");
            }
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

/// Say on a turn's span how it ended. A user's Stop is cancelled, never an error.
fn end_turn_span(ending: Ending, turn: &Result<Turn, Stop>) {
    match turn {
        Ok(turn) if turn.cancelled => ending.cancelled(),
        Ok(turn) if turn.timed_out => ending.error("timed_out"),
        Ok(turn) if turn.limit.is_some() => ending.error("run_limit"),
        Ok(turn) => match turn.outcome {
            Outcome::Success => ending.ok(),
            Outcome::Error { .. } => ending.error("failed"),
            Outcome::UsageLimited(_) => ending.error("usage_limit"),
            Outcome::ContextOverflow { .. } => ending.error("context_overflow"),
        },
        Err(Stop::LeaseLost) => ending.error("interrupted"),
        Err(Stop::Store(_)) => ending.error("store"),
        Err(Stop::Fail(_)) => ending.error("failed"),
    }
}

/// What became of a taken-over worktree's folder (see `Inner::move_taken`).
enum Moved {
    /// It already had the run's folder name.
    Stayed,
    /// It was moved from this folder.
    From(PathBuf),
    /// It stayed where it was, for this reason.
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    // A gate's shell, like an agent, yields to the daemon (`ot_agents::priority`).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_gate_command_runs_nicer_than_its_runner() -> anyhow::Result<()> {
        // Waits, so the priority is set before it looks. Relative to ours: this may run in a gate.
        let report = "sleep 1; ps -o nice= -p $$; cat /proc/self/oom_score_adj 2>/dev/null || true";
        let ours = std::process::Command::new("/bin/sh")
            .args(["-c", report])
            .output()?;
        let ours: Vec<i32> = String::from_utf8(ours.stdout)?
            .lines()
            .map(|line| line.trim().parse())
            .collect::<Result<_, _>>()?;
        let env = std::env::vars_os().collect();
        let printed = run_command(report, Duration::from_secs(30), Path::new("/"), env)
            .await
            .map_err(|(_, text)| anyhow::anyhow!(text))?;
        let theirs: Vec<i32> = printed
            .lines()
            .map(|line| line.trim().parse())
            .collect::<Result<_, _>>()?;
        assert!(!ours.is_empty(), "ps printed no niceness");
        assert_eq!(
            theirs.first(),
            ours.first().map(|n| (n + 5).min(19)).as_ref()
        );
        assert_eq!(theirs.get(1), ours.get(1).map(|&n| n.max(500)).as_ref());
        Ok(())
    }

    #[test]
    fn a_header_scope_is_read_back() {
        assert_eq!(
            header_scope("docs(native-apps): add x"),
            Some("native-apps")
        );
        assert_eq!(header_scope("feat(loop)!: add x"), Some("loop"));
        assert_eq!(header_scope("docs: add x"), None);
        assert_eq!(header_scope("docs(): add x"), None);
        assert_eq!(header_scope("add x (later): y"), None);
    }

    /// nextest output as validation recorded it: `passed` PASS lines, then `failure`, then the
    /// run's summary, cut to the tail the runner keeps and headed as `validate` heads it.
    fn recorded_failure(passed: usize, failure: &str, summary: &str) -> String {
        let mut output = String::from("    Starting 4363 tests across 212 binaries\n");
        for n in 0..passed {
            output.push_str(&format!(
                "        PASS [   0.011s] ({n:>4}/4363) ot::bin/ot triage::tests::\
                 a_long_descriptive_test_name_that_fills_the_line_{n}\n"
            ));
        }
        output.push_str(failure);
        output.push_str("────────────\n");
        output.push_str(summary);
        format!(
            "validation failed: `cargo xtask validate-task --base abc123` exited 100\n{}",
            tail(&output, VALIDATION_TAIL)
        )
    }

    #[test]
    fn a_blocked_summary_quotes_the_failing_test_not_the_passing_ones() {
        let timeout = recorded_failure(
            60,
            "     TIMEOUT [ 300.003s] ( 113/4363) ot-terminal::terminal \
             an_interactive_shell_echoes_input_resizes_and_exits_cleanly\n\
             ──── STDERR:             ot-terminal::terminal an_interactive_shell_echoes_input\n\
             thread 'an_interactive_shell_echoes_input_resizes_and_exits_cleanly' panicked at \
             crates/terminal/tests/terminal.rs:48:9:\n\
             never saw \"33 101\" in: 24 80\n",
            "     Summary [ 312.410s] 4363 tests run: 4362 passed, 1 timed out, 9 skipped\n\
             \x20    TIMEOUT [ 300.003s] ( 113/4363) ot-terminal::terminal \
             an_interactive_shell_echoes_input_resizes_and_exits_cleanly\n\
             error: test run failed\n",
        );
        let fail = recorded_failure(
            60,
            "        FAIL [   0.412s] ( 114/4363) ot::bin/ot loop_cmd::a_wait_exits_by_how_the_run_settles\n\
             ──── STDERR:             ot::bin/ot loop_cmd::a_wait_exits_by_how_the_run_settles\n\
             Error: no loop\n",
            "     Summary [  98.120s] 4363 tests run: 4362 passed, 1 failed, 9 skipped\n\
             \x20       FAIL [   0.412s] ( 114/4363) ot::bin/ot \
             loop_cmd::a_wait_exits_by_how_the_run_settles\n\
             error: test run failed\n",
        );
        let root = Path::new("/w");
        for (reason, test, cause) in [
            (
                &timeout,
                "an_interactive_shell_echoes_input_resizes_and_exits_cleanly",
                "panicked at crates/terminal/tests/terminal.rs:48:9",
            ),
            (
                &fail,
                "loop_cmd::a_wait_exits_by_how_the_run_settles",
                "Error: no loop",
            ),
        ] {
            assert!(
                cut(reason, MAX_SUMMARY).contains("PASS ["),
                "the old first-chars cut would have quoted the passing lines"
            );
            let note = "\n\nIts uncommitted changes were not kept in the branch.";
            let summary = blocked_summary(reason, root, note);
            assert!(summary.chars().count() <= MAX_SUMMARY, "{summary}");
            assert!(
                summary.starts_with("validation failed: `cargo xtask"),
                "{summary}"
            );
            assert!(summary.ends_with(note), "{summary}");
            assert!(!summary.contains("PASS ["), "{summary}");
            assert!(summary.contains(test), "{summary}");
            assert!(summary.contains(cause), "{summary}");
            assert!(summary.contains("Summary ["), "{summary}");
            let line = reason_line(reason);
            assert!(
                line.contains(test),
                "the run's reason names the test: {line}"
            );
        }
    }

    #[test]
    fn a_long_failure_without_nextest_keeps_its_first_line_and_its_end() {
        let mut reason = String::from("validation failed: `make check` exited 2\n");
        for n in 0..500 {
            reason.push_str(&format!("compiling unit {n}\n"));
        }
        reason.push_str("error: the build broke here\n");
        let summary = blocked_summary(&reason, Path::new("/w"), "");
        assert!(summary.chars().count() <= MAX_SUMMARY);
        assert!(summary.starts_with("validation failed: `make check` exited 2\n…\n"));
        assert!(
            summary.ends_with("error: the build broke here"),
            "{summary}"
        );
        assert!(summary.contains("compiling unit 499"));
        assert!(!summary.contains("compiling unit 0\n"));
        assert_eq!(
            reason_line(&reason),
            "validation failed: `make check` exited 2"
        );
        assert_eq!(
            blocked_summary("short reason", Path::new("/w"), ""),
            "short reason"
        );
    }

    #[test]
    fn the_task_start_sha_is_substituted_shell_escaped_in_per_task_commands_only() {
        assert_eq!(
            substitute(
                "git diff {taskStartSha}..HEAD {taskStartSha}",
                Some("abc123")
            ),
            "git diff 'abc123'..HEAD 'abc123'"
        );
        assert_eq!(
            substitute("echo {taskStartSha}", Some("a'; rm -rf x; '")),
            r"echo 'a'\''; rm -rf x; '\'''"
        );
        assert_eq!(
            substitute("echo {taskStartSha}", None),
            "echo {taskStartSha}",
            "setup and final commands keep it as written"
        );
    }

    #[tokio::test]
    async fn a_command_that_outlives_its_timeout_fails_with_exit_124() {
        let dir = std::env::temp_dir();
        let slow = run_command("sleep 5", Duration::from_millis(100), &dir, Vec::new()).await;
        assert_eq!(slow.map_err(|(code, _)| code), Err(Some(124)));
        let red = run_command(
            "echo out; exit 3",
            Duration::from_secs(30),
            &dir,
            Vec::new(),
        )
        .await;
        assert_eq!(red, Err((Some(3), "out\n".to_owned())));
        assert_eq!(
            run_command("echo green", Duration::from_secs(30), &dir, Vec::new()).await,
            Ok("green\n".to_owned())
        );
    }

    #[test]
    fn only_a_bare_rebase_message_asks_the_runner_to_rebase() {
        assert!(is_rebase_request("/rebase"));
        assert!(is_rebase_request("  /REBASE\n"));
        assert!(!is_rebase_request("please /rebase onto main"));
        assert!(!is_rebase_request("rebase"));
    }

    fn squash_plan() -> Plan {
        Plan {
            id: ot_store::domain::PlanId::new_v7(),
            title: "Make the gate's timing-sensitive tests pass under load".to_owned(),
            description: None,
            status: ot_store::domain::WorkStatus::InProgress,
            author: "a".to_owned(),
            category: "c".to_owned(),
            summary: None,
            created_at: ot_store::domain::UnixMillis(0),
            updated_at: ot_store::domain::UnixMillis(0),
            completed_at: None,
            assignee: None,
            run_config: None,
            job_run_hooks: None,
            repository_id: None,
            project_id: None,
        }
    }

    fn plain() -> CommitConventions {
        CommitConventions::detect(false, None, &[])
    }

    fn free_form() -> CommitConventions {
        let subjects: Vec<String> = ["Add login page", "Fix crash on start", "Add search"]
            .map(str::to_owned)
            .to_vec();
        let conv = CommitConventions::detect(false, None, &subjects);
        assert_eq!(conv.style, CommitStyle::FreeForm);
        conv
    }

    fn sample_task(plan: &Plan) -> Task {
        Task {
            id: ot_store::domain::TaskId::new_v7(),
            plan_id: plan.id,
            title: "Add the export button.".to_owned(),
            description: None,
            category: Some("feature".to_owned()),
            status: ot_store::domain::WorkStatus::InProgress,
            summary: None,
            sort_order: 0,
            created_at: ot_store::domain::UnixMillis(0),
            updated_at: ot_store::domain::UnixMillis(0),
            completed_at: None,
            assignee: None,
            requirements: Vec::new(),
            wave: None,
            parent_task_id: None,
            skill_slug: None,
            review: None,
            caveats: None,
        }
    }

    #[test]
    fn conventional_with_no_rules_is_byte_identical() {
        let plan = squash_plan();
        let task = sample_task(&plan);
        assert_eq!(
            task_message(&plan, &task, &plain(), &["a/b.rs".to_owned()]),
            format!(
                "{}\n\nPlan-Id: {}\nTask-Id: {}\n",
                header("feat", &task.title),
                plan.id,
                task.id
            )
        );
        assert_eq!(
            task_message(&plan, &task, &plain(), &[]).lines().next(),
            Some("feat: add the export button")
        );
    }

    #[test]
    fn free_form_messages_have_no_type_and_keep_the_footers() {
        let plan = squash_plan();
        let task = sample_task(&plan);
        let conv = free_form();
        let message = task_message(&plan, &task, &conv, &[]);
        assert_eq!(
            message,
            format!(
                "Add the export button\n\nPlan-Id: {}\nTask-Id: {}\n",
                plan.id, task.id
            )
        );
        let round = TaskReviewId::new_v7();
        let review = review_message(&plan, &task, round, &conv, &[]);
        assert!(review.starts_with("Address review of Add the export button\n"));
        assert!(review.contains(&format!("Review-Id: {round}\n")));
        let commits = [commit("Add the export button")];
        let squash = squash_message(&plan, &commits, &conv);
        assert!(squash.starts_with("Make the gate's timing-sensitive tests pass under load\n"));
        assert!(!squash.lines().next().unwrap_or_default().contains(':'));
        assert_eq!(
            styled_header(&conv, "feat", "make a thing.", &[]),
            "Make a thing"
        );
    }

    #[test]
    fn a_required_scope_is_added_and_the_subject_is_cut_not_the_scope() {
        let rules = ot_git::commit_conventions::LintRules {
            scope_enum: vec!["web".to_owned(), "api".to_owned()],
            header_max_length: Some(30),
            ..Default::default()
        };
        let conv = CommitConventions::detect(true, Some(rules), &[]);
        let line = styled_header(
            &conv,
            "feat",
            "Add a very long subject that cannot fit",
            &["api/x.rs".to_owned()],
        );
        assert!(line.starts_with("feat(api): add a very"), "{line}");
        assert!(line.chars().count() <= 30, "{line}");
    }

    #[test]
    fn a_review_fix_commit_takes_its_type_from_the_category() {
        let mut plan = squash_plan();
        plan.category = "documentation".to_owned();
        let mut task = Task {
            id: ot_store::domain::TaskId::new_v7(),
            plan_id: plan.id,
            title: "Describe the review gate".to_owned(),
            description: None,
            category: None,
            status: ot_store::domain::WorkStatus::InProgress,
            summary: None,
            sort_order: 0,
            created_at: ot_store::domain::UnixMillis(0),
            updated_at: ot_store::domain::UnixMillis(0),
            completed_at: None,
            assignee: None,
            requirements: Vec::new(),
            wave: None,
            parent_task_id: None,
            skill_slug: None,
            review: None,
            caveats: None,
        };
        let round = TaskReviewId::new_v7();
        let subject = |plan: &Plan, task: &Task| {
            review_message(plan, task, round, &plain(), &[])
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(
            subject(&plan, &task),
            "docs: address review of Describe the review gate",
            "a task with no category takes the plan's"
        );
        task.category = Some("refactor".to_owned());
        assert_eq!(
            subject(&plan, &task),
            "refactor: address review of Describe the review gate",
            "a task's own category wins, as in its first commit"
        );
        plan.category = "c".to_owned();
        task.category = None;
        assert!(subject(&plan, &task).starts_with("chore: "));
        let first = worktree::Commit {
            sha: String::new(),
            subject: task_message(&plan, &task, &plain(), &[])
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned(),
            message: task_message(&plan, &task, &plain(), &[]),
        };
        let fix = worktree::Commit {
            sha: String::new(),
            subject: subject(&plan, &task),
            message: review_message(&plan, &task, round, &plain(), &[]),
        };
        assert_eq!(
            squash_message(&plan, std::slice::from_ref(&first), &plain())
                .lines()
                .next(),
            squash_message(&plan, &[first, fix], &plain())
                .lines()
                .next(),
            "a review does not change the squash's type"
        );
    }

    #[test]
    fn a_squash_of_long_task_subjects_fits_the_commit_lint() {
        let plan = squash_plan();
        let (one, two) = (
            ot_store::domain::TaskId::new_v7(),
            ot_store::domain::TaskId::new_v7(),
        );
        let subject = header(
            "fix",
            "A blocked task's summary and the run's reason quote the failing test, not the first \
             lines of passing output",
        );
        assert_eq!(
            subject.chars().count(),
            MAX_HEADER,
            "a subject at the limit"
        );
        let commits = vec![
            worktree::Commit {
                sha: String::new(),
                subject: subject.clone(),
                message: format!("{subject}\n\nPlan-Id: {}\nTask-Id: {one}\n", plan.id),
            },
            worktree::Commit {
                sha: String::new(),
                subject: "feat: a short one".to_owned(),
                message: format!(
                    "feat: a short one\n\nPlan-Id: {}\nTask-Id: {two}\n",
                    plan.id
                ),
            },
        ];
        let message = squash_message(&plan, &commits, &plain());
        for line in message.lines() {
            assert!(line.chars().count() <= MAX_HEADER, "too long: {line:?}");
        }
        let lines: Vec<&str> = message.lines().collect();
        assert_eq!(
            lines.first().copied(),
            Some("feat: make the gate's timing-sensitive tests pass under load")
        );
        assert!(
            lines
                .get(2)
                .is_some_and(|line| line.starts_with("- fix: a blocked task's"))
        );
        assert!(
            lines
                .get(3)
                .is_some_and(|line| line.starts_with("  ") && !line.starts_with("   ")),
            "the bullet's rest is indented under its text: {message}"
        );
        assert_eq!(lines.get(4).copied(), Some("- feat: a short one"));
        assert!(message.ends_with(&format!(
            "Plan-Id: {}\nTask-Id: {one}\nTask-Id: {two}\n",
            plan.id
        )));
        let words = |text: &str| {
            text.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            words(&lines[2..4].join(" ")),
            words(&format!("- {subject}")),
            "no word is lost or changed"
        );
    }

    #[test]
    fn wrapping_leaves_the_header_urls_and_short_lines_alone() {
        let header_line = "x".repeat(120);
        let url = format!("See https://example.com/{}", "a".repeat(120));
        let message = format!("{header_line}\n\nshort\n{url}\n");
        assert_eq!(wrap_body(&message), message);
        let prose = format!("{} {}", "word ".repeat(30).trim_end(), "end");
        let wrapped = wrap_body(&format!("feat: x\n\n{prose}\n"));
        assert!(
            wrapped
                .lines()
                .all(|line| line.chars().count() <= MAX_HEADER)
        );
        assert!(
            wrapped.lines().skip(2).all(|line| !line.starts_with(' ')),
            "prose is not indented: {wrapped}"
        );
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

    fn commit(subject: &str) -> worktree::Commit {
        worktree::Commit {
            sha: String::new(),
            subject: subject.to_owned(),
            message: format!("{subject}\n"),
        }
    }

    /// The run's type is the plan's category when it maps to one, else the task commits' roll-up
    /// (OT plan 01a26736: PR 188 was titled `chore:` for a feature).
    #[test]
    fn the_run_type_is_the_plan_category_then_the_commits_roll_up() {
        let mut plan = squash_plan();
        let chores = [commit("chore: one"), commit("chore(app): two")];
        plan.category = "Feature".to_owned();
        assert_eq!(run_type(&plan, &chores), "feat");
        assert!(squash_message(&plan, &chores, &plain()).starts_with("feat: make the gate's"));
        plan.category = "bug".to_owned();
        assert_eq!(run_type(&plan, &chores), "fix");

        plan.category = "c".to_owned();
        assert_eq!(run_type(&plan, &chores), "chore");
        let mixed = [commit("docs: a"), commit("fix: b"), commit("feat(x)!: c")];
        assert_eq!(run_type(&plan, &mixed), "feat");
        assert_eq!(run_type(&plan, &mixed[..2]), "fix");
        assert_eq!(
            run_type(&plan, &[commit("docs: a"), commit("test: b")]),
            "docs"
        );
        assert_eq!(run_type(&plan, &[commit("no type here")]), "chore");
        assert_eq!(run_type(&plan, &[]), "chore");
    }

    #[test]
    fn a_header_subject_drops_any_type_and_scope() {
        assert_eq!(header_subject("chore(app)!: route it\n\nbody"), "route it");
        assert_eq!(header_subject("feat: x"), "x");
        assert_eq!(header_subject("Route every request"), "Route every request");
        assert_eq!(header_subject("Note the time: noon"), "Note the time: noon");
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
}
