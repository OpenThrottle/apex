//! The live run screen: one run of a plan, its tasks, its status, and its output as it streams.
//!
//! The daemon has no output subscription yet, so the screen polls `output.list` with an integer
//! cursor while the run is open: each [`Effect::PollOutput`] is a timer plus one read, and the
//! model asks for the next one until the run has settled and its output is drained. Task statuses
//! come from the app's single status-event stream.

use std::collections::VecDeque;
use std::time::Duration;

use ot_client::domain::{
    AgentAccountRecord, OutputChunk, PlanId, PlanRun, RunId, RunMcpServer, RunStatus, TaskId,
    WorkStatus,
};
use serde::{Deserialize, Serialize};

use crate::app::Intent;
use crate::client::{ClientFailure, OUTPUT_PAGE};
use crate::common::{Clock, OFFLINE_REASON, Tone, progress, run_label, task_label};
use crate::effect::Effect;
use crate::plan_layout::{progress_label, resume_position};
use crate::plan_rail::{RailTask, rail_of};
use crate::race_view::RacesView;
use crate::rail::RailView;
use crate::route_toolbar::{RouteToolbarView, ToolbarActionView};
use crate::run_layout::{self, FactView};
use crate::run_output::{self, BlockTask, OutputBlockView, OutputLine};
use crate::toasts::{RetryTarget, Toast};

/// How many output lines the view carries. Older lines are counted, not kept: the view is copied to
/// the UI every frame, so it must stay small however long the run.
pub const LOG_WINDOW: usize = 500;

/// How many output lines the screen keeps in memory.
const LOG_KEEP: usize = 5_000;

/// How often the open run's output is polled.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// A task as loaded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSnapshot {
    pub id: TaskId,
    pub title: String,
    pub status: WorkStatus,
    /// Its work waits for the reviewer.
    #[serde(default)]
    pub in_review: bool,
    /// The wave the task runs in, for the rail's groups.
    #[serde(default)]
    pub wave: Option<i64>,
    /// The task's place in the plan's run order.
    #[serde(default)]
    pub sort_order: i64,
}

/// What the offline cache keeps of a run screen: enough to show it, and the output cursor to
/// continue from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSnapshot {
    pub plan_id: PlanId,
    pub title: String,
    pub tasks: Vec<TaskSnapshot>,
    pub run: Option<PlanRun>,
    /// The newest [`LOG_WINDOW`] lines (a cache from before output was grouped by task has none).
    #[serde(default)]
    pub lines: Vec<OutputLine>,
    pub log_dropped: u64,
    pub cursor: Option<i64>,
}

/// What can happen to the run screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Refresh,
    Loaded {
        plan_id: PlanId,
        plan_title: String,
        tasks: Vec<TaskSnapshot>,
        /// The plan's runs, newest first; the screen picks one.
        runs: Vec<PlanRun>,
    },
    LoadFailed {
        plan_id: PlanId,
        failure: ClientFailure,
    },
    TaskStatusChanged {
        plan_id: PlanId,
        task_id: TaskId,
        status: WorkStatus,
    },
    /// One poll answered: new output, and the run as it is now.
    OutputPolled {
        generation: u64,
        run_id: RunId,
        chunks: Vec<OutputChunk>,
        run: Option<PlanRun>,
    },
    PollFailed {
        generation: u64,
        run_id: RunId,
        failure: ClientFailure,
    },
    /// `run.mcpServers` answered, read beside a poll: empty until the run has recorded them.
    McpServersLoaded {
        run_id: RunId,
        servers: Vec<RunMcpServer>,
    },
    /// The user asked to run the plan.
    StartTapped,
    RunStarted {
        run: PlanRun,
    },
    StartFailed {
        failure: ClientFailure,
    },
    /// The user asked to stop the run.
    CancelTapped,
    CancelRequested {
        run: PlanRun,
    },
    CancelFailed {
        failure: ClientFailure,
    },
    /// The user asked to close out a run left open: show the confirmation.
    CloseOutTapped,
    /// A status was picked in the confirmation: settle the run as it.
    CloseOutChosen(RunStatus),
    /// The confirmation was dismissed.
    CloseOutDismissed,
    /// `run.settle` answered with the settled run.
    ClosedOut {
        run: PlanRun,
    },
    CloseOutFailed {
        failure: ClientFailure,
    },
    /// The user asked to mark a failed run recovered by hand: show the dialog.
    RecoverTapped,
    /// The dialog's pull request number field changed.
    RecoverDraftChanged(String),
    /// Mark recovered was pressed in the dialog.
    RecoverConfirmed,
    /// The dialog was dismissed.
    RecoverDismissed,
    /// `run.settle` answered: the run as it now is, and whether the call changed it.
    Recovered {
        run: PlanRun,
        changed: bool,
    },
    RecoverFailed {
        failure: ClientFailure,
    },
    /// A row of the task rail was picked: show that task's output only.
    TaskSelected(TaskId),
    /// The All tasks / selected task switch.
    ScopeSet {
        task_only: bool,
    },
    /// The find box's text.
    FindChanged(String),
    /// Follow was switched, or the user scrolled up and it turned itself off.
    FollowSet(bool),
    /// The narrow window's rail sheet opened or closed.
    RailOpenSet(bool),
}

/// The confirmation before a run left open is closed out: the status to settle it as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseOutView {
    pub heading: String,
    pub message: String,
    /// Completed, Cancelled and Failed, each settling the run as that status.
    pub choices: Vec<ToolbarActionView>,
    pub cancel_label: String,
    /// The settle is in flight: the choices are disabled.
    pub closing: bool,
}

/// The dialog that marks a failed run recovered by hand: the pull request its work shipped as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoverView {
    pub heading: String,
    pub message: String,
    /// The field's label.
    pub label: String,
    pub placeholder: String,
    /// The field's text as typed.
    pub draft: String,
    /// Said under the field when the text typed is not a pull request number.
    pub error: Option<String>,
    pub confirm_label: String,
    pub can_confirm: bool,
    /// Why Mark recovered is disabled; set whenever `can_confirm` is false.
    pub confirm_disabled_reason: Option<String>,
    pub cancel_label: String,
    /// The settle is in flight: the field and the buttons are disabled.
    pub recovering: bool,
}

/// One task row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskRowView {
    pub id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
}

/// The whole run screen, ready to draw. A UI renders this and nothing else.
#[derive(Clone, Debug, PartialEq)]
pub struct RunView {
    pub plan_id: String,
    /// The run shown; none while the plan has never run.
    pub run_id: Option<String>,
    pub title: String,
    /// e.g. "3 of 7 tasks done".
    pub subtitle: String,
    /// 0.0 to 1.0.
    pub progress: f32,
    /// "Queued", "Running", "Cancelling…", "Completed", "Failed", "Cancelled", "Lost contact"
    /// or "No run yet".
    pub run_status_label: String,
    pub run_tone: Tone,
    /// e.g. "claude · opus · ot/spikes".
    pub run_detail: Option<String>,
    /// What the run is billed to, ready to draw (`Claude Max: you@org`, `Codex (ChatGPT Plus):
    /// you@org`, `API key`); `None` until a task session has started, and when the agent's login
    /// could not be told.
    pub billed_account: Option<String>,
    /// The run has not settled: output is still being polled.
    pub is_running: bool,
    pub tasks: Vec<TaskRowView>,
    /// The facts behind the toolbar's status button: progress, agent and model, branch, pull
    /// request, heartbeat and browser.
    pub facts: Vec<FactView>,
    /// The shared task rail, the scoped task selected.
    pub rail: RailView,
    /// The narrow window's rail sheet is open.
    pub rail_open: bool,
    /// The switch is on one task rather than All tasks.
    pub task_only: bool,
    /// The switch's second button: "Task 3 only", or "Selected task" before one is picked.
    pub task_scope_label: String,
    /// A task has been picked, so the second button can be pressed.
    pub can_scope_task: bool,
    /// The find box's text.
    pub find: String,
    /// How many lines contain it (all of them when it is empty).
    pub find_matches: u64,
    pub follow: bool,
    /// The output grouped by task: a block for the run's own lines, then one per task in plan
    /// order (or the one task selected).
    pub blocks: Vec<OutputBlockView>,
    /// The races the output holds, and the drivers' totals over them; empty when the plan has not
    /// raced.
    pub races: RacesView,
    /// Said in place of the blocks when there is nothing to draw: no output yet, or no match.
    pub output_message: Option<String>,
    /// The newest [`LOG_WINDOW`] shown lines as plain text, oldest first.
    pub log_lines: Vec<String>,
    /// How many lines came before the ones shown.
    pub log_hidden: u64,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub can_start: bool,
    /// Why starting is disabled; set whenever `can_start` is false.
    pub start_disabled_reason: Option<String>,
    pub can_cancel: bool,
    /// Why cancelling is disabled; set whenever `can_cancel` is false.
    pub cancel_disabled_reason: Option<String>,
    /// The close-out confirmation, while it is open.
    pub close_out: Option<CloseOutView>,
    /// The Mark recovered dialog, while it is open.
    pub recover: Option<RecoverView>,
    /// The daemon is reachable.
    pub is_live: bool,
    /// From the offline cache, or the daemon is unreachable.
    pub stale: bool,
    pub loading: bool,
    /// The run's agent's browser tabs, docked on the page (plan 01a27bad); the app fills it in.
    /// Send `Intent::AgentTabs` with the `Run` slot.
    pub agent_tabs: crate::agent_preview::AgentTabsView,
}

#[derive(Debug)]
pub struct RunScreen {
    plan_id: PlanId,
    requested_run: Option<RunId>,
    title: String,
    tasks: Vec<TaskSnapshot>,
    run: Option<PlanRun>,
    /// The MCP servers that run recorded, once they have been read.
    mcp_servers: Option<(RunId, Vec<RunMcpServer>)>,
    log: VecDeque<OutputLine>,
    log_dropped: u64,
    cursor: Option<i64>,
    /// The task last picked in the rail.
    scope_task: Option<TaskId>,
    /// The switch is on that task rather than All tasks.
    task_only: bool,
    find: String,
    follow: bool,
    rail_open: bool,
    clock: Clock,
    loaded: bool,
    loading: bool,
    from_cache: bool,
    starting: bool,
    cancelling: bool,
    /// The close-out confirmation is open.
    confirming_close_out: bool,
    /// A close-out settle is in flight.
    closing_out: bool,
    /// The Mark recovered dialog is open.
    confirming_recover: bool,
    /// The pull request number typed in it.
    recover_draft: String,
    /// A Mark recovered settle is in flight.
    recovering: bool,
    polling: bool,
    generation: u64,
    online: bool,
    error: Option<String>,
    poll_interval: Duration,
}

impl RunScreen {
    /// A screen for `plan_id`: one `run_id`, or by default the active run, else the newest.
    #[must_use]
    pub fn new(plan_id: PlanId, run_id: Option<RunId>, poll_interval: Duration) -> Self {
        Self {
            plan_id,
            requested_run: run_id,
            title: String::new(),
            tasks: Vec::new(),
            run: None,
            mcp_servers: None,
            log: VecDeque::new(),
            log_dropped: 0,
            cursor: None,
            scope_task: None,
            task_only: false,
            find: String::new(),
            follow: true,
            rail_open: false,
            clock: Clock::system(),
            loaded: false,
            loading: false,
            from_cache: false,
            starting: false,
            cancelling: false,
            confirming_close_out: false,
            closing_out: false,
            confirming_recover: false,
            recover_draft: String::new(),
            recovering: false,
            polling: false,
            generation: 0,
            online: false,
            error: None,
            poll_interval,
        }
    }

    /// Where "now" comes from, for the heartbeat's age.
    pub fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    /// Whether `id` is one of the plan's tasks, as loaded.
    pub(crate) fn has_task(&self, id: TaskId) -> bool {
        self.tasks.iter().any(|task| task.id == id)
    }

    #[must_use]
    pub const fn plan_id(&self) -> PlanId {
        self.plan_id
    }

    #[must_use]
    pub const fn requested_run(&self) -> Option<RunId> {
        self.requested_run
    }

    #[must_use]
    pub fn title(&self) -> &str {
        if self.title.is_empty() {
            "Run"
        } else {
            &self.title
        }
    }

    pub(crate) fn restore(&mut self, snapshot: RunSnapshot) {
        self.title = snapshot.title;
        self.tasks = snapshot.tasks;
        self.run = snapshot.run;
        self.log = snapshot.lines.into();
        self.log_dropped = snapshot.log_dropped;
        // Lines the cache did not keep are read again.
        self.cursor = if self.log.is_empty() {
            None
        } else {
            snapshot.cursor
        };
        self.from_cache = true;
    }

    pub(crate) fn snapshot(&self) -> Option<RunSnapshot> {
        (!self.title.is_empty()).then(|| RunSnapshot {
            plan_id: self.plan_id,
            title: self.title.clone(),
            tasks: self.tasks.clone(),
            run: self.run.clone(),
            lines: self
                .log
                .iter()
                .skip(self.log.len().saturating_sub(LOG_WINDOW))
                .cloned()
                .collect(),
            log_dropped: self.log_dropped + self.log.len().saturating_sub(LOG_WINDOW) as u64,
            cursor: self.cursor,
        })
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            // In-flight work is lost with the connection; the reload on reconnect restarts it.
            self.loading = false;
            self.starting = false;
            self.cancelling = false;
            self.closing_out = false;
            self.recovering = false;
            self.polling = false;
        }
    }

    /// Whether this screen's own poll chain is running for `run_id`; the watch leaves such a run
    /// alone, since the chain's answers already reach it.
    pub(crate) fn is_polling(&self, run_id: RunId) -> bool {
        self.polling && self.run.as_ref().is_some_and(|r| r.id == run_id)
    }

    fn is_open(&self) -> bool {
        self.run.as_ref().is_some_and(|r| !r.status.is_settled())
    }

    fn all_resolved(&self) -> bool {
        !self.tasks.is_empty() && self.tasks.iter().all(|t| t.status.is_resolved())
    }

    fn pick(&self, runs: &[PlanRun]) -> Option<PlanRun> {
        self.requested_run
            .and_then(|id| runs.iter().find(|r| r.id == id))
            .or_else(|| runs.iter().find(|r| !r.status.is_settled()))
            .or_else(|| runs.first())
            .cloned()
    }

    /// Begin a poll chain for the current run, now.
    fn start_polling(&mut self) -> Vec<Effect> {
        let Some(run_id) = self.run.as_ref().map(|r| r.id) else {
            return Vec::new();
        };
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.polling = true;
        vec![self.poll(run_id, Duration::ZERO)]
    }

    fn poll(&self, run_id: RunId, delay: Duration) -> Effect {
        Effect::PollOutput {
            plan_id: self.plan_id,
            run_id,
            after: self.cursor,
            delay,
            generation: self.generation,
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        let plan_id = self.plan_id;
        match event {
            Event::Refresh => {
                if self.online {
                    self.loading = true;
                    vec![Effect::LoadRun { plan_id }]
                } else {
                    Vec::new()
                }
            }
            Event::Loaded {
                plan_id: id,
                plan_title,
                tasks,
                runs,
            } if id == plan_id => {
                self.title = plan_title;
                self.tasks = tasks;
                self.run = self.pick(&runs);
                self.loaded = true;
                self.loading = false;
                self.from_cache = false;
                self.error = None;
                let mut effects = self.start_polling();
                effects.push(Effect::Persist);
                effects
            }
            Event::LoadFailed {
                plan_id: id,
                failure,
            } if id == plan_id => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::TaskStatusChanged {
                plan_id: id,
                task_id,
                status,
            } if id == plan_id => {
                // The task's block header shows the new status; no line is written for it.
                if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    task.status = status;
                }
                Vec::new()
            }
            Event::OutputPolled {
                generation,
                run_id,
                chunks,
                run,
            } => {
                if generation != self.generation || self.run.as_ref().map(|r| r.id) != Some(run_id)
                {
                    return Vec::new();
                }
                self.error = None;
                let full = chunks.len() as i64 >= OUTPUT_PAGE;
                let got = !chunks.is_empty();
                for chunk in chunks {
                    if self.cursor.is_some_and(|c| chunk.id <= c) {
                        continue;
                    }
                    self.cursor = Some(chunk.id);
                    for line in chunk.content.lines() {
                        self.push_log(OutputLine {
                            task: chunk.task_id,
                            text: line.to_owned(),
                        });
                    }
                }
                let mut effects = Vec::new();
                if let Some(run) = run {
                    let was_open = self.is_open();
                    self.run = Some(run);
                    if was_open && !self.is_open() {
                        // The plan's own status changed with the run: refresh the list.
                        self.cancelling = false;
                        effects.push(Effect::ReloadPlans);
                    }
                }
                if full || (got && !self.is_open()) {
                    effects.push(self.poll(run_id, Duration::ZERO));
                } else if self.is_open() {
                    effects.push(self.poll(run_id, self.poll_interval));
                } else {
                    self.polling = false;
                }
                effects.push(Effect::Persist);
                effects
            }
            Event::PollFailed {
                generation,
                failure,
                ..
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                match failure.display() {
                    // Offline: the reload on reconnect restarts the poll chain.
                    None => self.polling = false,
                    Some(message) => {
                        self.error = Some(message);
                        if let Some(run_id) = self.run.as_ref().map(|r| r.id) {
                            return vec![self.poll(run_id, self.poll_interval * 4)];
                        }
                    }
                }
                Vec::new()
            }
            Event::McpServersLoaded { run_id, servers } => {
                if self.run.as_ref().map(|r| r.id) == Some(run_id) {
                    self.mcp_servers = Some((run_id, servers));
                }
                Vec::new()
            }
            Event::StartTapped => {
                if self.start_block().is_some() {
                    return Vec::new();
                }
                self.starting = true;
                vec![Effect::StartRun { plan_id }]
            }
            Event::RunStarted { run } if run.plan_id == plan_id => {
                self.starting = false;
                self.requested_run = Some(run.id);
                self.run = Some(run);
                self.start_polling()
            }
            Event::StartFailed { failure } => {
                self.starting = false;
                Toast::action_failed_retry(
                    "Could not start the run",
                    &failure,
                    Intent::StartRun,
                    RetryTarget::Run(plan_id),
                )
            }
            Event::CancelTapped => {
                if self.cancel_block().is_some() {
                    return Vec::new();
                }
                let Some(run_id) = self.run.as_ref().map(|r| r.id) else {
                    return Vec::new();
                };
                self.cancelling = true;
                vec![Effect::CancelRun { plan_id, run_id }]
            }
            Event::CancelRequested { run } => {
                if self.run.as_ref().map(|r| r.id) == Some(run.id) {
                    self.cancelling = false;
                    self.run = Some(run);
                }
                Vec::new()
            }
            Event::CancelFailed { failure } => {
                self.cancelling = false;
                Toast::action_failed_retry(
                    "Could not cancel the run",
                    &failure,
                    Intent::CancelRun,
                    RetryTarget::Run(plan_id),
                )
            }
            Event::CloseOutTapped => {
                if self.close_out_block().is_none() {
                    self.confirming_close_out = true;
                }
                Vec::new()
            }
            Event::CloseOutDismissed => {
                if !self.closing_out {
                    self.confirming_close_out = false;
                }
                Vec::new()
            }
            Event::CloseOutChosen(status) => {
                let Some(run_id) = self.run.as_ref().map(|r| r.id) else {
                    return Vec::new();
                };
                let chosen = matches!(
                    status,
                    RunStatus::Completed | RunStatus::Cancelled | RunStatus::Failed
                );
                if !self.confirming_close_out || !chosen || self.close_out_block().is_some() {
                    return Vec::new();
                }
                self.closing_out = true;
                vec![Effect::CloseOutRun { run_id, status }]
            }
            Event::ClosedOut { run } => {
                if self.run.as_ref().map(|r| r.id) != Some(run.id) {
                    return Vec::new();
                }
                self.closing_out = false;
                self.confirming_close_out = false;
                self.cancelling = false;
                self.run = Some(run);
                // The run's tasks and the plan's own status changed with it.
                self.loading = true;
                vec![
                    Effect::LoadRun { plan_id },
                    Effect::ReloadPlans,
                    Effect::Persist,
                ]
            }
            Event::CloseOutFailed { failure } => {
                self.closing_out = false;
                Toast::action_failed_retry(
                    "Could not close out the run",
                    &failure,
                    Intent::CloseOutRun,
                    RetryTarget::Run(plan_id),
                )
            }
            Event::RecoverTapped => {
                if self.recover_block().is_none() {
                    self.confirming_recover = true;
                    self.recover_draft.clear();
                }
                Vec::new()
            }
            Event::RecoverDraftChanged(text) => {
                if self.confirming_recover && !self.recovering {
                    self.recover_draft = text;
                }
                Vec::new()
            }
            Event::RecoverDismissed => {
                if !self.recovering {
                    self.confirming_recover = false;
                }
                Vec::new()
            }
            Event::RecoverConfirmed => {
                let Some(run_id) = self.run.as_ref().map(|r| r.id) else {
                    return Vec::new();
                };
                let Ok(pr_number) = parse_pr_number(&self.recover_draft) else {
                    return Vec::new();
                };
                if !self.confirming_recover || self.recover_block().is_some() {
                    return Vec::new();
                }
                self.recovering = true;
                vec![Effect::MarkRunRecovered { run_id, pr_number }]
            }
            Event::Recovered { run, changed } => {
                if self.run.as_ref().map(|r| r.id) != Some(run.id) {
                    return Vec::new();
                }
                self.recovering = false;
                self.confirming_recover = false;
                self.recover_draft.clear();
                self.run = Some(run);
                // The run's tasks and the plan's own status changed with it.
                self.loading = true;
                let mut effects = vec![
                    Effect::LoadRun { plan_id },
                    Effect::ReloadPlans,
                    Effect::Persist,
                ];
                if !changed {
                    effects
                        .push(Effect::Toast(Toast::info("Nothing changed").with_body(
                            "The run was no longer failed, so nothing was recorded.",
                        )));
                }
                effects
            }
            Event::RecoverFailed { failure } => {
                self.recovering = false;
                Toast::action_failed_retry(
                    "Could not mark the run recovered",
                    &failure,
                    Intent::ConfirmMarkRunRecovered,
                    RetryTarget::Run(plan_id),
                )
            }
            Event::TaskSelected(task_id) => {
                if self.tasks.iter().any(|t| t.id == task_id) {
                    self.scope_task = Some(task_id);
                    self.task_only = true;
                    self.rail_open = false;
                }
                Vec::new()
            }
            Event::ScopeSet { task_only } => {
                self.task_only = task_only && self.scope_task.is_some();
                Vec::new()
            }
            Event::FindChanged(text) => {
                self.find = text;
                Vec::new()
            }
            Event::FollowSet(follow) => {
                self.follow = follow;
                Vec::new()
            }
            Event::RailOpenSet(open) => {
                self.rail_open = open;
                Vec::new()
            }
            Event::Loaded { .. }
            | Event::LoadFailed { .. }
            | Event::TaskStatusChanged { .. }
            | Event::RunStarted { .. } => Vec::new(),
        }
    }

    fn push_log(&mut self, line: OutputLine) {
        self.log.push_back(line);
        if self.log.len() > LOG_KEEP {
            self.log.pop_front();
            self.log_dropped += 1;
        }
    }

    fn start_block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if !self.loaded {
            Some("The plan has not loaded".to_owned())
        } else if self.starting {
            Some("Starting the run…".to_owned())
        } else if self.is_open() {
            Some("A run is already in progress".to_owned())
        } else if self.tasks.is_empty() {
            Some("Add tasks to this plan before running it".to_owned())
        } else if self.all_resolved() {
            Some("Every task is already done".to_owned())
        } else {
            None
        }
    }

    fn cancel_block(&self) -> Option<String> {
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        match &self.run {
            Some(run) if !run.status.is_settled() => (run.cancel_requested_at.is_some()
                || self.cancelling)
                .then(|| "Cancel already requested".to_owned()),
            _ => Some("No run is active".to_owned()),
        }
    }

    /// Whether Close out run is offered: the run has not settled and is not live in otd's own
    /// executor. A run the executor owns has a job (`job_id`) and settles itself, or goes `STALE`
    /// when its heartbeat stops; only an interactive run, one an agent registered and settles
    /// itself, can be left open for good by an agent that died. (`STALE` is already settled, so
    /// there is nothing to close out.)
    fn close_out_offered(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| !r.status.is_settled() && r.job_id.is_none())
    }

    /// Why Close out run cannot be used now; only asked of a run that offers it.
    fn close_out_block(&self) -> Option<String> {
        if !self.close_out_offered() {
            Some("Only an open run that no executor owns can be closed out".to_owned())
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.closing_out {
            Some("Closing out the run…".to_owned())
        } else {
            None
        }
    }

    /// The close-out confirmation, while it is open.
    fn close_out_view(&self) -> Option<CloseOutView> {
        if !self.confirming_close_out || !self.close_out_offered() {
            return None;
        }
        let block = self.close_out_block();
        let choice = |label: &str, status: RunStatus| {
            let mut action = ToolbarActionView::new(
                label,
                Intent::CloseOutRunAs {
                    status: status.as_str().to_owned(),
                },
            );
            if let Some(reason) = &block {
                action = action.disabled(reason.clone());
            }
            action
        };
        Some(CloseOutView {
            heading: "Close out this run?".to_owned(),
            message: "No agent is working on it any more. Pick the status to record: it ends \
                      the run now, with no commit or pull request, and cannot be reopened."
                .to_owned(),
            choices: vec![
                choice("Completed", RunStatus::Completed),
                choice("Cancelled", RunStatus::Cancelled),
                choice("Failed", RunStatus::Failed),
            ],
            cancel_label: "Cancel".to_owned(),
            closing: self.closing_out,
        })
    }

    /// Whether Mark recovered is offered: the run failed, so its work may have been finished by
    /// hand and shipped.
    fn recover_offered(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.status == RunStatus::Failed)
    }

    /// Why Mark recovered cannot be used now; only asked of a run that offers it.
    fn recover_block(&self) -> Option<String> {
        if !self.recover_offered() {
            Some("Only a failed run can be marked recovered".to_owned())
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.recovering {
            Some("Marking the run recovered…".to_owned())
        } else {
            None
        }
    }

    /// The Mark recovered dialog, while it is open.
    fn recover_view(&self) -> Option<RecoverView> {
        if !self.confirming_recover || !self.recover_offered() {
            return None;
        }
        let parsed = parse_pr_number(&self.recover_draft);
        let error = match &parsed {
            Err(reason) if !self.recover_draft.trim().is_empty() => Some(reason.clone()),
            _ => None,
        };
        let confirm_disabled_reason = self.recover_block().or_else(|| parsed.err());
        Some(RecoverView {
            heading: "Mark recovered".to_owned(),
            message: "The work of this failed run was finished by hand. Record the pull request \
                      it shipped as: the run becomes Completed, its loop and chain entry Done, \
                      and its failure reason is kept."
                .to_owned(),
            label: "Pull request number".to_owned(),
            placeholder: "123".to_owned(),
            draft: self.recover_draft.clone(),
            error,
            confirm_label: "Mark recovered".to_owned(),
            can_confirm: confirm_disabled_reason.is_none(),
            confirm_disabled_reason,
            cancel_label: "Cancel".to_owned(),
            recovering: self.recovering,
        })
    }

    /// The tasks in the plan's run order.
    fn ordered_tasks(&self) -> Vec<&TaskSnapshot> {
        let mut ordered: Vec<&TaskSnapshot> = self.tasks.iter().collect();
        ordered.sort_by_key(|t| t.sort_order);
        ordered
    }

    /// The task a stale run lost contact during: the one in progress, else the first unfinished.
    fn stalled_task(&self) -> Option<TaskId> {
        if self.run.as_ref().map(|r| r.status) != Some(RunStatus::Stale) {
            return None;
        }
        let ordered = self.ordered_tasks();
        ordered
            .iter()
            .find(|t| t.status == WorkStatus::InProgress)
            .or_else(|| ordered.iter().find(|t| !t.status.is_resolved()))
            .map(|t| t.id)
    }

    /// The tasks as output blocks need them, in plan order.
    fn block_tasks(&self) -> Vec<BlockTask> {
        let stalled = self.stalled_task();
        self.ordered_tasks()
            .into_iter()
            .enumerate()
            .map(|(at, task)| {
                let is_stalled = stalled == Some(task.id) && !task.in_review;
                let (label, tone) = task_label(task.status, task.in_review);
                BlockTask {
                    id: task.id,
                    number: at + 1,
                    title: task.title.clone(),
                    status: task.status,
                    status_label: if is_stalled {
                        "Stalled".to_owned()
                    } else {
                        label.to_owned()
                    },
                    tone: if is_stalled { Tone::Warning } else { tone },
                    is_active: !is_stalled
                        && !task.in_review
                        && task.status == WorkStatus::InProgress,
                    stalled: is_stalled,
                }
            })
            .collect()
    }

    /// The task the switch is on, when it is on one.
    fn scope(&self) -> Option<TaskId> {
        self.scope_task.filter(|_| self.task_only)
    }

    /// Where Run plan resumes (1-based) after a run that stopped short.
    fn resume_from(&self) -> Option<usize> {
        let statuses: Vec<WorkStatus> = self.ordered_tasks().iter().map(|t| t.status).collect();
        resume_position(&statuses, self.run.as_ref().map(|r| r.status))
    }

    /// What Copy output copies: the output as the switch and find text show it (every retained
    /// line of it, not only the newest window).
    #[must_use]
    pub fn output_text(&self) -> String {
        run_output::copy_text(&self.log, &self.block_tasks(), self.scope(), &self.find)
    }

    /// The registered checkout the run works in, which Open worktree opens a terminal in.
    #[must_use]
    pub fn checkout_id(&self) -> Option<ot_client::domain::CheckoutId> {
        self.run.as_ref().and_then(|r| r.checkout_id)
    }

    fn worktree_block(&self) -> Option<String> {
        match &self.run {
            None => Some("No run yet".to_owned()),
            Some(run) if run.checkout_id.is_none() => Some(if run.checkout.is_some() {
                "The run's folder is not a registered checkout".to_owned()
            } else {
                "This run has no worktree recorded".to_owned()
            }),
            Some(_) if !self.online => Some(OFFLINE_REASON.to_owned()),
            Some(_) => None,
        }
    }

    /// The run's status in words, and its tone.
    fn status(&self) -> (String, Tone) {
        let cancelling = self.is_open()
            && (self.cancelling
                || self
                    .run
                    .as_ref()
                    .is_some_and(|r| r.cancel_requested_at.is_some()));
        match &self.run {
            None => ("No run yet".to_owned(), Tone::Neutral),
            Some(_) if cancelling => ("Cancelling…".to_owned(), Tone::Warning),
            Some(run) if run.recovered_at.is_some() => (
                format!("{} · recovered by hand", run_label(run.status)),
                Tone::of_run(run.status),
            ),
            Some(run) => (run_label(run.status).to_owned(), Tone::of_run(run.status)),
        }
    }

    /// The run's facts: progress, agent, branch, pull request, heartbeat and browser.
    fn facts(&self) -> Vec<FactView> {
        let done = self.tasks.iter().filter(|t| t.status.is_resolved()).count();
        let progress = progress_label(done, self.tasks.len(), None);
        let mut facts = run_layout::facts(
            if progress.is_empty() {
                "No tasks"
            } else {
                &progress
            },
            self.run.as_ref(),
            self.clock.now_ms(),
        );
        if let Some(run) = &self.run
            && let Some((id, servers)) = &self.mcp_servers
            && *id == run.id
        {
            facts.push(run_layout::browser_fact(run, servers));
        }
        facts
    }

    /// The title-bar toolbar: breadcrumb, the status button, Copy output, Open worktree, and Cancel run
    /// while the run is live, else Run plan or Resume from task N.
    #[must_use]
    pub fn toolbar(&self) -> RouteToolbarView {
        let plan_id = self.plan_id.to_string();
        let (start, cancel, worktree) = (
            self.start_block(),
            self.cancel_block(),
            self.worktree_block(),
        );
        let copy = self.output_text().is_empty().then_some("No output to copy");
        let close_out = self.close_out_block();
        let recover = self.recover_block();
        let (label, tone) = if self.run.is_none() && self.loading {
            ("Loading…".to_owned(), Tone::Neutral)
        } else {
            self.status()
        };
        run_layout::run_toolbar(&run_layout::ToolbarInput {
            status: run_layout::status_button(run_layout::StatusInput {
                label: &label,
                tone,
                run: self.run.as_ref(),
                online: self.online,
                facts: self.facts(),
                now: self.clock.now_ms(),
            }),
            plan_title: self.title(),
            live_run: self.is_open(),
            resume_from: self.resume_from(),
            start_block: start.as_deref(),
            cancel_block: cancel.as_deref(),
            copy_block: copy,
            worktree_block: worktree.as_deref(),
            close_out_offered: self.close_out_offered(),
            close_out_block: close_out.as_deref(),
            recover_offered: self.recover_offered(),
            recover_block: recover.as_deref(),
            plan_id: &plan_id,
        })
    }

    /// The screen as a UI should draw it.
    #[must_use]
    pub fn view(&self) -> RunView {
        let done = self.tasks.iter().filter(|t| t.status.is_resolved()).count();
        let (subtitle, progress) = progress(done, self.tasks.len());
        let (run_status_label, run_tone) = self.status();
        let (banner, banner_tone) = match (&self.error, &self.run) {
            (Some(error), _) => (Some(error.clone()), Tone::Danger),
            (None, Some(run)) => match run.status {
                RunStatus::Completed if run.recovered_at.is_some() => (
                    Some(run.settled_reason.as_ref().map_or_else(
                        || "Recovered by hand after it failed".to_owned(),
                        |r| format!("Recovered by hand after it failed: {r}"),
                    )),
                    Tone::Success,
                ),
                RunStatus::Completed => (Some("Run complete".to_owned()), Tone::Success),
                RunStatus::Failed => {
                    (
                        Some(run.settled_reason.as_ref().map_or_else(
                            || "Run failed".to_owned(),
                            |r| format!("Run failed: {r}"),
                        )),
                        Tone::Danger,
                    )
                }
                RunStatus::Cancelled => (Some("Run cancelled".to_owned()), Tone::Warning),
                RunStatus::Stale => (Some("Lost contact with the run".to_owned()), Tone::Warning),
                RunStatus::Queued | RunStatus::InProgress => (None, Tone::Neutral),
            },
            (None, None) if self.all_resolved() => {
                (Some("Every task is done".to_owned()), Tone::Success)
            }
            (None, None) => (None, Tone::Neutral),
        };
        let (start_disabled_reason, cancel_disabled_reason) =
            (self.start_block(), self.cancel_block());

        let block_tasks = self.block_tasks();
        let selection = run_output::select(
            &self.log,
            &block_tasks,
            self.scope(),
            &self.find,
            LOG_WINDOW,
        );
        let resume_from = self.resume_from();
        let notice = || {
            run_layout::stalled_notice(
                self.run.as_ref().and_then(|r| r.settled_reason.as_deref()),
                resume_from,
                start_disabled_reason.as_deref(),
            )
        };
        let blocks: Vec<OutputBlockView> = selection
            .blocks
            .iter()
            .map(|(who, texts)| {
                let task = who.and_then(|i| block_tasks.get(i));
                OutputBlockView {
                    task_id: task.map(|t| t.id.to_string()),
                    heading: run_output::heading(*who, &block_tasks),
                    status_label: task.map(|t| t.status_label.clone()),
                    tone: task.map_or(Tone::Neutral, |t| t.tone),
                    is_active: task.is_some_and(|t| t.is_active),
                    lines: run_output::line_views(texts, &self.find),
                    empty_label: (task.is_some() && texts.is_empty())
                        .then(|| "No output recorded".to_owned()),
                    notice: task.filter(|t| t.stalled).map(|_| notice()),
                }
            })
            .collect();
        let output_message = blocks.is_empty().then(|| {
            if self.find.is_empty() {
                "No output yet".to_owned()
            } else {
                format!("No lines match \"{}\"", self.find)
            }
        });
        let log_lines: Vec<String> = selection
            .blocks
            .iter()
            .flat_map(|(_, texts)| texts.iter().cloned())
            .collect();
        let find_matches = selection.matching as u64;
        let hidden_before = selection.hidden as u64
            + if self.scope().is_none() && self.find.is_empty() {
                self.log_dropped
            } else {
                0
            };
        let ids: Vec<String> = self.tasks.iter().map(|t| t.id.to_string()).collect();
        let rail_items: Vec<RailTask<'_>> = self
            .tasks
            .iter()
            .zip(&ids)
            .map(|(t, id)| RailTask {
                id,
                title: &t.title,
                status: t.status,
                in_review: t.in_review,
                wave: t.wave,
                sort_order: t.sort_order,
            })
            .collect();
        let current = self.scope().map(|id| id.to_string());
        let rail = rail_of(
            &rail_items,
            current.as_deref(),
            self.run.as_ref().map(|r| r.status),
        );
        let billed_account = self
            .run
            .as_ref()
            .and_then(|r| r.agent_account.as_ref())
            .map(AgentAccountRecord::label);
        let task_scope_label = self
            .scope_task
            .and_then(|id| self.ordered_tasks().iter().position(|t| t.id == id))
            .map_or_else(
                || "Selected task".to_owned(),
                |at| format!("Task {} only", at + 1),
            );
        RunView {
            plan_id: self.plan_id.to_string(),
            run_id: self.run.as_ref().map(|r| r.id.to_string()),
            title: if self.title.is_empty() && self.loading {
                "Loading…".to_owned()
            } else {
                self.title().to_owned()
            },
            subtitle,
            progress,
            run_status_label,
            run_tone,
            run_detail: self.run.as_ref().map(|r| {
                let mut parts = vec![r.driver.clone()];
                parts.extend(r.model_label());
                parts.extend(r.branch.clone());
                parts.join(" · ")
            }),
            billed_account,
            is_running: self.is_open(),
            tasks: self
                .tasks
                .iter()
                .map(|task| TaskRowView {
                    id: task.id.to_string(),
                    title: task.title.clone(),
                    status_label: task_label(task.status, task.in_review).0.to_owned(),
                    tone: task_label(task.status, task.in_review).1,
                    is_active: task.status == WorkStatus::InProgress && !task.in_review,
                })
                .collect(),
            facts: self.facts(),
            rail,
            rail_open: self.rail_open,
            task_only: self.scope().is_some(),
            task_scope_label,
            can_scope_task: self.scope_task.is_some(),
            find: self.find.clone(),
            find_matches,
            follow: self.follow,
            blocks,
            races: crate::race_view::races(&self.log, &block_tasks),
            output_message,
            log_lines,
            log_hidden: hidden_before,
            banner,
            banner_tone,
            can_start: start_disabled_reason.is_none(),
            start_disabled_reason,
            can_cancel: cancel_disabled_reason.is_none(),
            cancel_disabled_reason,
            close_out: self.close_out_view(),
            recover: self.recover_view(),
            is_live: self.online,
            stale: !self.online,
            loading: self.loading,
            agent_tabs: crate::agent_preview::AgentTabsView::default(),
        }
    }
}

/// The pull request number typed in the Mark recovered dialog: digits only, at least 1. The
/// error says why the text is not one.
fn parse_pr_number(text: &str) -> Result<i64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter the pull request number".to_owned());
    }
    if !text.chars().all(|c| c.is_ascii_digit()) {
        return Err("Use digits only".to_owned());
    }
    match text.parse::<i64>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err("Enter a pull request number of 1 or more".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{JobId, UnixMillis};

    use super::*;
    use crate::testing::run;

    fn snap(n: u8, status: WorkStatus) -> TaskSnapshot {
        TaskSnapshot {
            id: TaskId::new_v7(),
            title: format!("task {n}"),
            status,
            in_review: false,
            wave: None,
            sort_order: i64::from(n) * 1000,
        }
    }

    fn chunk_of(plan_id: PlanId, id: i64, task: Option<TaskId>, content: &str) -> OutputChunk {
        OutputChunk {
            task_id: task,
            ..chunk(plan_id, id, content)
        }
    }

    /// An open run of two tasks (task 1 running, task 2 pending) with `chunks` polled in.
    fn polled(chunks: Vec<OutputChunk>, tasks: &[TaskSnapshot]) -> RunScreen {
        let (mut screen, effects) = loaded(
            tasks.to_vec(),
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        let (_, _, generation) = poll_of(&effects).expect("poll");
        let run_id = screen.run.as_ref().map(|r| r.id).expect("run");
        screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks,
            run: screen.run.clone(),
        });
        screen
    }

    fn chunk(plan_id: PlanId, id: i64, content: &str) -> OutputChunk {
        OutputChunk {
            id,
            plan_id,
            task_id: None,
            iteration: None,
            content: content.to_owned(),
            created_at: UnixMillis(id),
        }
    }

    fn loaded(tasks: Vec<TaskSnapshot>, runs: Vec<PlanRun>) -> (RunScreen, Vec<Effect>) {
        let plan_id = PlanId::new_v7();
        let mut screen = RunScreen::new(plan_id, None, POLL_INTERVAL);
        screen.set_online(true);
        screen.update(Event::Refresh);
        let runs = runs
            .into_iter()
            .map(|mut r| {
                r.plan_id = plan_id;
                r
            })
            .collect();
        let effects = screen.update(Event::Loaded {
            plan_id,
            plan_title: "Spike".to_owned(),
            tasks,
            runs,
        });
        (screen, effects)
    }

    fn poll_of(effects: &[Effect]) -> Option<(Option<i64>, Duration, u64)> {
        effects.iter().find_map(|e| match e {
            Effect::PollOutput {
                after,
                delay,
                generation,
                ..
            } => Some((*after, *delay, *generation)),
            _ => None,
        })
    }

    #[test]
    fn the_run_shows_what_it_is_billed_to_once_a_session_resolved_it() {
        use crate::testing::account;
        use ot_client::domain::CredentialKind::{ApiKey, Subscription};

        let unbilled = run(PlanId::new_v7(), RunStatus::InProgress);
        let (screen, _) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![unbilled.clone()],
        );
        assert_eq!(screen.view().billed_account, None);

        for (billed, label) in [
            (
                account("claude", Subscription, Some("you@org.com"), Some("max")),
                "Claude Max: you@org.com",
            ),
            (
                account("codex", Subscription, Some("you@org.com"), Some("plus")),
                "Codex (ChatGPT Plus): you@org.com",
            ),
            (account("claude", ApiKey, None, None), "API key"),
        ] {
            let mut run = unbilled.clone();
            run.agent_account = Some(billed);
            let (screen, _) = loaded(vec![snap(1, WorkStatus::InProgress)], vec![run]);
            assert_eq!(screen.view().billed_account.as_deref(), Some(label));
        }
    }

    #[test]
    fn a_run_that_pins_no_model_shows_the_models_its_sessions_ran() {
        let mut routed = run(PlanId::new_v7(), RunStatus::InProgress);
        routed.driver = "codex".to_owned();
        routed.model = None;
        let detail = |run: &PlanRun| {
            let (screen, _) = loaded(vec![snap(1, WorkStatus::InProgress)], vec![run.clone()]);
            screen.view().run_detail
        };
        assert_eq!(
            detail(&routed).as_deref(),
            Some("codex · ot/spikes"),
            "no session has recorded a model yet"
        );
        routed.session_models = vec!["gpt-6-luna".to_owned()];
        assert_eq!(
            detail(&routed).as_deref(),
            Some("codex · gpt-6-luna · ot/spikes")
        );
        routed.session_models.push("gpt-6-sol".to_owned());
        assert_eq!(
            detail(&routed).as_deref(),
            Some("codex · gpt-6-luna, gpt-6-sol · ot/spikes")
        );
        routed.model = Some("gpt-6-luna".to_owned());
        assert_eq!(
            detail(&routed).as_deref(),
            Some("codex · gpt-6-luna · ot/spikes"),
            "a pinned model is what the run shows"
        );
    }

    #[test]
    fn opening_loads_and_a_loaded_open_run_starts_polling_at_once() {
        let plan_id = PlanId::new_v7();
        let mut screen = RunScreen::new(plan_id, None, POLL_INTERVAL);
        screen.set_online(true);
        assert_eq!(screen.update(Event::Refresh), [Effect::LoadRun { plan_id }]);
        assert_eq!(screen.view().title, "Loading…");

        let (screen, effects) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(plan_id, RunStatus::InProgress)],
        );
        assert_eq!(poll_of(&effects), Some((None, Duration::ZERO, 1)));
        let view = screen.view();
        assert_eq!(view.run_status_label, "Running");
        assert!(view.is_running);
        assert_eq!(
            view.run_detail.as_deref(),
            Some("claude · opus · ot/spikes")
        );
    }

    #[test]
    fn polling_continues_every_interval_while_open_and_advances_the_cursor() {
        let (mut screen, effects) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        let (_, _, generation) = poll_of(&effects).expect("poll");
        let plan_id = screen.plan_id();
        let run_id = screen.run.as_ref().map(|r| r.id).expect("run");
        let effects = screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks: vec![chunk(plan_id, 5, "one\ntwo"), chunk(plan_id, 6, "three")],
            run: screen.run.clone(),
        });
        assert_eq!(
            poll_of(&effects),
            Some((Some(6), POLL_INTERVAL, generation))
        );
        assert_eq!(screen.view().log_lines, ["one", "two", "three"]);

        // The same chunk again (a replayed page) adds nothing.
        screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks: vec![chunk(plan_id, 6, "three")],
            run: screen.run.clone(),
        });
        assert_eq!(screen.view().log_lines.len(), 3);
    }

    #[test]
    fn a_full_page_is_followed_by_another_at_once() {
        let (mut screen, effects) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        let (_, _, generation) = poll_of(&effects).expect("poll");
        let plan_id = screen.plan_id();
        let run_id = screen.run.as_ref().map(|r| r.id).expect("run");
        let chunks = (1..=OUTPUT_PAGE).map(|n| chunk(plan_id, n, "x")).collect();
        let effects = screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks,
            run: screen.run.clone(),
        });
        assert_eq!(
            poll_of(&effects),
            Some((Some(OUTPUT_PAGE), Duration::ZERO, generation))
        );
    }

    #[test]
    fn polling_stops_once_the_run_is_settled_and_drained() {
        let (mut screen, effects) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        let (_, _, generation) = poll_of(&effects).expect("poll");
        let plan_id = screen.plan_id();
        let run_id = screen.run.as_ref().map(|r| r.id).expect("run");
        let settled = run(plan_id, RunStatus::Completed);
        let settled = PlanRun {
            id: run_id,
            ..settled
        };
        // Settled with a last line: drain once more.
        let effects = screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks: vec![chunk(plan_id, 1, "bye")],
            run: Some(settled.clone()),
        });
        assert!(
            effects.contains(&Effect::ReloadPlans),
            "the plan's status may have changed"
        );
        assert_eq!(
            poll_of(&effects),
            Some((Some(1), Duration::ZERO, generation))
        );
        // Drained: no more polls.
        let effects = screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks: Vec::new(),
            run: Some(settled),
        });
        assert_eq!(poll_of(&effects), None);
        let view = screen.view();
        assert!(!view.is_running);
        assert_eq!(
            (view.banner.as_deref(), view.banner_tone),
            (Some("Run complete"), Tone::Success)
        );
    }

    #[test]
    fn a_stale_poll_chain_is_ignored() {
        let (mut screen, effects) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        let (_, _, first) = poll_of(&effects).expect("poll");
        let (plan_id, run_id) = (
            screen.plan_id(),
            screen.run.as_ref().map(|r| r.id).expect("run"),
        );
        // Going offline and back starts a new chain with a new generation.
        screen.set_online(false);
        screen.set_online(true);
        let reload = screen.update(Event::Loaded {
            plan_id,
            plan_title: "Spike".to_owned(),
            tasks: vec![snap(1, WorkStatus::InProgress)],
            runs: vec![PlanRun {
                id: run_id,
                ..run(plan_id, RunStatus::InProgress)
            }],
        });
        let (_, _, second) = poll_of(&reload).expect("poll");
        assert_ne!(first, second);
        let effects = screen.update(Event::OutputPolled {
            generation: first,
            run_id,
            chunks: vec![chunk(plan_id, 1, "late")],
            run: None,
        });
        assert_eq!(effects, []);
        assert!(screen.view().log_lines.is_empty());
    }

    #[test]
    fn status_events_drive_progress_rows_and_the_log_once() {
        let (a, b) = (snap(1, WorkStatus::Pending), snap(2, WorkStatus::Pending));
        let (mut screen, _) = loaded(vec![a.clone(), b.clone()], Vec::new());
        let plan_id = screen.plan_id();
        let moved = |task_id, status| Event::TaskStatusChanged {
            plan_id,
            task_id,
            status,
        };
        screen.update(moved(a.id, WorkStatus::InProgress));
        screen.update(moved(a.id, WorkStatus::InProgress));
        let view = screen.view();
        assert_eq!(
            (view.tasks[0].tone, view.tasks[0].is_active),
            (Tone::Active, true)
        );
        assert!(view.log_lines.is_empty(), "a status writes no output line");
        assert_eq!(view.blocks[0].status_label.as_deref(), Some("Running"));
        screen.update(moved(a.id, WorkStatus::Completed));
        assert_eq!(screen.view().subtitle, "1 of 2 tasks done");
        assert!((screen.view().progress - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn the_view_carries_a_bounded_log_window() {
        let (mut screen, effects) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        let (_, _, generation) = poll_of(&effects).expect("poll");
        let (plan_id, run_id) = (
            screen.plan_id(),
            screen.run.as_ref().map(|r| r.id).expect("run"),
        );
        let chunks = (1..=10_000)
            .map(|n| chunk(plan_id, n, &format!("line {n}")))
            .collect();
        screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks,
            run: None,
        });
        let view = screen.view();
        assert_eq!(view.log_lines.len(), LOG_WINDOW);
        assert_eq!(
            view.log_lines.last().map(String::as_str),
            Some("line 10000")
        );
        assert_eq!(view.log_hidden, 10_000 - LOG_WINDOW as u64);
    }

    #[test]
    fn start_and_cancel_follow_the_run() {
        let (mut screen, _) = loaded(vec![snap(1, WorkStatus::Pending)], Vec::new());
        let plan_id = screen.plan_id();
        assert!(screen.view().can_start);
        assert_eq!(screen.view().run_status_label, "No run yet");
        assert_eq!(
            screen.view().cancel_disabled_reason.as_deref(),
            Some("No run is active")
        );
        assert_eq!(
            screen.update(Event::StartTapped),
            [Effect::StartRun { plan_id }]
        );
        assert_eq!(
            screen.update(Event::StartTapped),
            [],
            "a second tap does nothing"
        );

        let started = run(plan_id, RunStatus::Queued);
        let effects = screen.update(Event::RunStarted {
            run: started.clone(),
        });
        assert!(
            poll_of(&effects).is_some(),
            "a started run is polled at once"
        );
        let view = screen.view();
        assert!(view.can_cancel && !view.can_start);
        assert_eq!(view.run_status_label, "Queued");

        assert_eq!(
            screen.update(Event::CancelTapped),
            [Effect::CancelRun {
                plan_id,
                run_id: started.id
            }]
        );
        assert_eq!(screen.update(Event::CancelTapped), []);
        screen.update(Event::CancelRequested {
            run: PlanRun {
                cancel_requested_at: Some(UnixMillis(5)),
                ..started
            },
        });
        assert_eq!(screen.view().run_status_label, "Cancelling…");
        assert!(!screen.view().can_cancel);
    }

    #[test]
    fn a_failed_start_reports_and_allows_a_retry() {
        let (mut screen, _) = loaded(vec![snap(1, WorkStatus::Pending)], Vec::new());
        let plan_id = screen.plan_id();
        screen.update(Event::StartTapped);
        let effects = screen.update(Event::StartFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "daemon refused"),
        });
        assert_eq!(screen.view().banner, None);
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not start the run", "daemon refused").with_retry(
                    "Retry",
                    Intent::StartRun,
                    RetryTarget::Run(plan_id)
                )
            )]
        );
        assert_eq!(
            screen.update(Event::StartTapped),
            [Effect::StartRun { plan_id }]
        );
    }

    #[test]
    fn going_offline_keeps_the_state_and_disables_writes_with_a_reason() {
        let (mut screen, _) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        screen.set_online(false);
        let view = screen.view();
        assert_eq!(view.tasks.len(), 1, "the last known state stays (ADR-16)");
        assert!(view.stale && !view.is_live);
        assert!(!view.can_start && !view.can_cancel);
        assert_eq!(view.cancel_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(screen.update(Event::CancelTapped), []);
    }

    #[test]
    fn a_failed_run_says_why_and_a_requested_run_wins_over_the_active_one() {
        let plan_id = PlanId::new_v7();
        let mut failed = run(plan_id, RunStatus::Failed);
        failed.settled_reason = Some("tests failed".to_owned());
        let open = run(plan_id, RunStatus::InProgress);
        let mut screen = RunScreen::new(plan_id, Some(failed.id), POLL_INTERVAL);
        screen.set_online(true);
        screen.update(Event::Loaded {
            plan_id,
            plan_title: "Spike".to_owned(),
            tasks: vec![snap(1, WorkStatus::Pending)],
            runs: vec![open, failed],
        });
        let view = screen.view();
        assert_eq!(view.run_status_label, "Failed");
        assert_eq!(view.banner.as_deref(), Some("Run failed: tests failed"));
        assert_eq!(view.banner_tone, Tone::Danger);
    }

    #[test]
    fn restored_state_is_stale_and_keeps_its_cursor() {
        let plan_id = PlanId::new_v7();
        let mut screen = RunScreen::new(plan_id, None, POLL_INTERVAL);
        screen.restore(RunSnapshot {
            plan_id,
            title: "Cached".to_owned(),
            tasks: vec![snap(1, WorkStatus::Pending)],
            run: Some(run(plan_id, RunStatus::InProgress)),
            lines: vec![OutputLine {
                task: None,
                text: "old line".to_owned(),
            }],
            log_dropped: 3,
            cursor: Some(42),
        });
        let view = screen.view();
        assert!(view.stale);
        assert_eq!((view.title.as_str(), view.log_hidden), ("Cached", 3));
        assert_eq!(screen.snapshot().and_then(|s| s.cursor), Some(42));
        screen.set_online(true);
        let effects = screen.update(Event::Loaded {
            plan_id,
            plan_title: "Cached".to_owned(),
            tasks: Vec::new(),
            runs: vec![PlanRun {
                id: screen.run.as_ref().map(|r| r.id).expect("run"),
                ..run(plan_id, RunStatus::InProgress)
            }],
        });
        assert_eq!(
            poll_of(&effects).map(|p| p.0),
            Some(Some(42)),
            "continues from the cursor"
        );
    }

    #[test]
    fn output_is_grouped_by_task_with_unowned_chunks_in_time_order() {
        let (a, b) = (
            snap(1, WorkStatus::InProgress),
            snap(2, WorkStatus::Pending),
        );
        let plan = PlanId::new_v7();
        let screen = polled(
            vec![
                chunk_of(plan, 1, None, "plan one"),
                chunk_of(plan, 2, Some(a.id), "a1\na2"),
                chunk_of(plan, 3, None, "plan two"),
            ],
            &[a.clone(), b],
        );
        let view = screen.view();
        let blocks: Vec<(&str, Vec<String>)> = view
            .blocks
            .iter()
            .map(|b| {
                (
                    b.heading.as_str(),
                    b.lines
                        .iter()
                        .map(|l| l.segments.iter().map(|s| s.text.as_str()).collect())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            blocks,
            [
                (
                    "Run output",
                    vec!["plan one".to_owned(), "plan two".to_owned()]
                ),
                ("Task 1 · task 1", vec!["a1".to_owned(), "a2".to_owned()]),
                ("Task 2 · task 2", Vec::new()),
            ]
        );
        assert_eq!(view.blocks[1].status_label.as_deref(), Some("Running"));
        assert_eq!(
            view.blocks[2].empty_label.as_deref(),
            Some("No output recorded")
        );
        assert_eq!(view.blocks[1].empty_label, None);
        assert_eq!(view.log_lines, ["plan one", "plan two", "a1", "a2"]);
    }

    #[test]
    fn live_output_keeps_streaming_into_the_blocks_and_follow_is_state() {
        let (a, b) = (
            snap(1, WorkStatus::InProgress),
            snap(2, WorkStatus::Pending),
        );
        let plan = PlanId::new_v7();
        let mut screen = polled(
            vec![chunk_of(plan, 1, Some(a.id), "first")],
            &[a.clone(), b],
        );
        assert!(screen.view().follow, "follow starts on");
        screen.update(Event::FollowSet(false));
        assert!(!screen.view().follow);
        let (generation, run_id) = (
            screen.generation,
            screen.run.as_ref().map(|r| r.id).expect("run"),
        );
        let effects = screen.update(Event::OutputPolled {
            generation,
            run_id,
            chunks: vec![chunk_of(plan, 2, Some(a.id), "second")],
            run: screen.run.clone(),
        });
        assert_eq!(poll_of(&effects).map(|p| p.0), Some(Some(2)));
        assert_eq!(screen.view().log_lines, ["first", "second"]);
    }

    #[test]
    fn the_rail_selects_a_task_and_the_switch_follows_it() {
        let (a, b) = (
            snap(1, WorkStatus::InProgress),
            snap(2, WorkStatus::Pending),
        );
        let plan = PlanId::new_v7();
        let mut screen = polled(
            vec![
                chunk_of(plan, 1, Some(a.id), "from a"),
                chunk_of(plan, 2, Some(b.id), "from b"),
            ],
            &[a.clone(), b.clone()],
        );
        let view = screen.view();
        assert!(!view.task_only && !view.can_scope_task);
        assert_eq!(view.task_scope_label, "Selected task");
        assert_eq!(view.rail.row_count(), 2);

        screen.update(Event::RailOpenSet(true));
        assert!(screen.view().rail_open);
        screen.update(Event::TaskSelected(b.id));
        let view = screen.view();
        assert!(!view.rail_open, "picking a row closes the sheet");
        assert!(view.task_only && view.can_scope_task);
        assert_eq!(view.task_scope_label, "Task 2 only");
        assert_eq!(view.log_lines, ["from b"]);
        assert_eq!(view.blocks.len(), 1);
        let selected: Vec<bool> = view
            .rail
            .groups
            .iter()
            .flat_map(|g| g.rows.iter().map(|r| r.selected))
            .collect();
        assert_eq!(selected, [false, true]);

        screen.update(Event::ScopeSet { task_only: false });
        let view = screen.view();
        assert_eq!(view.log_lines, ["from a", "from b"]);
        assert!(view.can_scope_task, "the pick is remembered");
        screen.update(Event::ScopeSet { task_only: true });
        assert_eq!(screen.view().log_lines, ["from b"]);

        let before = screen.view();
        screen.update(Event::TaskSelected(TaskId::new_v7()));
        assert_eq!(screen.view(), before, "an unknown task changes nothing");
    }

    #[test]
    fn find_filters_and_highlights_and_copy_copies_what_is_shown() {
        let (a, b) = (
            snap(1, WorkStatus::InProgress),
            snap(2, WorkStatus::Pending),
        );
        let plan = PlanId::new_v7();
        let mut screen = polled(
            vec![
                chunk_of(plan, 1, Some(a.id), "Compiling foo\nlinking"),
                chunk_of(plan, 2, Some(b.id), "foo done"),
                chunk_of(plan, 3, None, "boot"),
            ],
            &[a.clone(), b.clone()],
        );
        assert_eq!(
            screen.output_text(),
            "Run output\nboot\n\nTask 1 · task 1\nCompiling foo\nlinking\n\nTask 2 · task 2\nfoo done"
        );
        screen.update(Event::FindChanged("FOO".to_owned()));
        let view = screen.view();
        assert_eq!(view.find_matches, 2);
        assert_eq!(view.log_lines, ["Compiling foo", "foo done"]);
        let hits: Vec<&str> = view.blocks[0].lines[0]
            .segments
            .iter()
            .filter(|s| s.hit)
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(hits, ["foo"]);
        assert_eq!(
            screen.output_text(),
            "Task 1 · task 1\nCompiling foo\n\nTask 2 · task 2\nfoo done"
        );

        screen.update(Event::TaskSelected(b.id));
        assert_eq!(screen.output_text(), "foo done");
        screen.update(Event::FindChanged("zzz".to_owned()));
        let view = screen.view();
        assert_eq!(
            view.output_message.as_deref(),
            Some("No lines match \"zzz\"")
        );
        assert_eq!(screen.output_text(), "");
        assert!(screen.toolbar().secondary[0].disabled_reason.is_some());
    }

    #[test]
    fn a_stale_run_marks_the_stalled_task_with_the_reason_and_resume() {
        let plan = PlanId::new_v7();
        let (done, stuck, later) = (
            snap(1, WorkStatus::Completed),
            snap(2, WorkStatus::InProgress),
            snap(3, WorkStatus::Pending),
        );
        let mut lost = run(plan, RunStatus::Stale);
        lost.settled_reason = Some("v1 run imported".to_owned());
        let (screen, _) = loaded(vec![done, stuck.clone(), later], vec![lost]);
        let view = screen.view();
        let blocks: Vec<_> = view.blocks.iter().filter(|b| b.task_id.is_some()).collect();
        assert_eq!(blocks[1].status_label.as_deref(), Some("Stalled"));
        assert_eq!(blocks[1].tone, Tone::Warning);
        let notice = blocks[1].notice.as_ref().expect("notice");
        assert_eq!(notice.message, "v1 run imported");
        let action = notice.action.as_ref().expect("action");
        assert_eq!(
            (action.label.as_str(), &action.intent),
            ("Resume from task 2", &Intent::StartRun)
        );
        assert!(blocks[0].notice.is_none() && blocks[2].notice.is_none());
        assert_eq!(
            view.rail.groups[0].rows[1].status.as_deref(),
            Some("Stalled")
        );
        let primary = screen.toolbar().primary.expect("primary").action;
        assert_eq!(primary.label, "Resume from task 2");
        assert!(primary.enabled());
    }

    #[test]
    fn the_toolbar_is_cancel_while_live_and_keeps_the_reasons() {
        let (screen, _) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(PlanId::new_v7(), RunStatus::InProgress)],
        );
        let bar = screen.toolbar();
        assert_eq!(
            bar.breadcrumb.expect("crumbs").text(),
            "Plans / Spike / Run"
        );
        let primary = bar.primary.expect("primary").action;
        assert_eq!(
            (primary.label.as_str(), &primary.intent),
            ("Cancel run", &Intent::CancelRun)
        );
        assert!(primary.enabled());
        assert_eq!(
            bar.secondary[0].disabled_reason.as_deref(),
            Some("No output to copy")
        );
        assert_eq!(
            bar.secondary[1].disabled_reason.as_deref(),
            Some("This run has no worktree recorded")
        );

        let (mut screen, _) = loaded(vec![snap(1, WorkStatus::Pending)], Vec::new());
        let primary = screen.toolbar().primary.expect("primary").action;
        assert_eq!(
            (primary.label.as_str(), &primary.intent),
            ("Start loop", &Intent::StartRun)
        );
        screen.set_online(false);
        let primary = screen.toolbar().primary.expect("primary").action;
        assert_eq!(primary.disabled_reason.as_deref(), Some(OFFLINE_REASON));
    }

    #[test]
    fn the_facts_and_the_status_button_read_the_run_and_the_clock() {
        let plan = PlanId::new_v7();
        let mut r = run(plan, RunStatus::InProgress);
        r.last_heartbeat_at = Some(UnixMillis(1_000_000 - 12_000));
        r.pr_number = Some(7);
        r.pr_url = Some("https://example.com/pr/7".to_owned());
        let (mut screen, _) = loaded(vec![snap(1, WorkStatus::InProgress)], vec![r]);
        screen.set_clock(Clock::fixed(1_000_000));
        let facts = screen.view().facts;
        let get = |label: &str| facts.iter().find(|f| f.label == label).expect("fact");
        assert_eq!(get("Progress").value, "0 of 1 tasks");
        assert_eq!(get("Heartbeat").value, "12s ago");
        assert_eq!(
            get("Pull request").url.as_deref(),
            Some("https://example.com/pr/7")
        );
        assert_eq!(get("Branch").value, "ot/spikes");
        let status = screen.toolbar().status.expect("status");
        assert_eq!(
            (status.label.as_str(), status.tone),
            ("Running", Tone::Active)
        );
        assert_eq!(status.details.expect("details").facts, facts);

        screen.set_clock(Clock::fixed(1_000_000 + 168_000));
        let late = screen.toolbar().status.expect("status");
        assert_eq!(
            (late.label.as_str(), late.tone),
            ("No heartbeat for 3 min", Tone::Warning)
        );
        screen.set_online(false);
        assert_eq!(screen.toolbar().status.expect("status").label, "Running");
    }

    fn more_labels(screen: &RunScreen) -> Vec<String> {
        screen.toolbar().more.into_iter().map(|a| a.label).collect()
    }

    #[test]
    fn close_out_is_offered_only_for_an_open_run_no_executor_owns() {
        let plan = PlanId::new_v7();
        let open = |status, job: bool| {
            let mut r = run(plan, status);
            r.job_id = job.then(JobId::new_v7);
            loaded(vec![snap(1, WorkStatus::InProgress)], vec![r]).0
        };
        for status in [RunStatus::InProgress, RunStatus::Queued] {
            assert_eq!(more_labels(&open(status, false)), ["Close out run"]);
        }
        // An executor-owned run settles itself.
        assert!(more_labels(&open(RunStatus::InProgress, true)).is_empty());
        // A settled run, `STALE` included, has nothing to close out (a failed one offers Mark
        // recovered instead).
        for status in [RunStatus::Completed, RunStatus::Cancelled, RunStatus::Stale] {
            assert!(more_labels(&open(status, false)).is_empty(), "{status}");
        }
        assert_eq!(
            more_labels(&open(RunStatus::Failed, false)),
            ["Mark recovered"]
        );
        let mut screen = open(RunStatus::InProgress, false);
        screen.update(Event::CloseOutTapped);
        // Settled while the confirmation is open: it goes away.
        let mut done = run(plan, RunStatus::Completed);
        done.id = screen.run.as_ref().expect("run").id;
        screen.run = Some(done);
        assert_eq!(screen.view().close_out, None);
    }

    #[test]
    fn close_out_is_disabled_offline_and_cannot_be_opened() {
        let plan = PlanId::new_v7();
        let (mut screen, _) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(plan, RunStatus::InProgress)],
        );
        screen.set_online(false);
        let action = screen.toolbar().more.remove(0);
        assert_eq!(action.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(screen.update(Event::CloseOutTapped).is_empty());
        assert_eq!(screen.view().close_out, None);
    }

    #[test]
    fn close_out_asks_first_then_settles_with_the_chosen_status_and_refreshes() {
        let plan = PlanId::new_v7();
        let (mut screen, _) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(plan, RunStatus::InProgress)],
        );
        let run_id = screen.run.as_ref().expect("run").id;
        assert_eq!(screen.toolbar().more[0].intent, Intent::CloseOutRun);

        // Choosing without having been asked does nothing.
        assert!(
            screen
                .update(Event::CloseOutChosen(RunStatus::Completed))
                .is_empty()
        );
        assert_eq!(screen.view().close_out, None);

        screen.update(Event::CloseOutTapped);
        let confirm = screen.view().close_out.expect("confirmation");
        let choices: Vec<(&str, &Intent)> = confirm
            .choices
            .iter()
            .map(|c| (c.label.as_str(), &c.intent))
            .collect();
        assert_eq!(
            choices,
            [
                (
                    "Completed",
                    &Intent::CloseOutRunAs {
                        status: "COMPLETED".to_owned()
                    }
                ),
                (
                    "Cancelled",
                    &Intent::CloseOutRunAs {
                        status: "CANCELLED".to_owned()
                    }
                ),
                (
                    "Failed",
                    &Intent::CloseOutRunAs {
                        status: "FAILED".to_owned()
                    }
                ),
            ]
        );

        // Dismissing closes it without sending anything.
        assert!(screen.update(Event::CloseOutDismissed).is_empty());
        assert_eq!(screen.view().close_out, None);
        screen.update(Event::CloseOutTapped);

        // `STALE` is not a status to close out as.
        assert!(
            screen
                .update(Event::CloseOutChosen(RunStatus::Stale))
                .is_empty()
        );
        let effects = screen.update(Event::CloseOutChosen(RunStatus::Cancelled));
        assert_eq!(
            effects,
            [Effect::CloseOutRun {
                run_id,
                status: RunStatus::Cancelled
            }]
        );
        assert!(screen.view().close_out.expect("open").closing);
        // A second choice while it is in flight sends nothing.
        assert!(
            screen
                .update(Event::CloseOutChosen(RunStatus::Failed))
                .is_empty()
        );

        let mut settled = screen.run.clone().expect("run");
        settled.status = RunStatus::Cancelled;
        let effects = screen.update(Event::ClosedOut { run: settled });
        assert_eq!(
            effects,
            [
                Effect::LoadRun {
                    plan_id: screen.plan_id()
                },
                Effect::ReloadPlans,
                Effect::Persist
            ]
        );
        let view = screen.view();
        assert_eq!(view.run_status_label, "Cancelled");
        assert!(!view.is_running);
        assert_eq!(view.close_out, None);
        assert!(screen.toolbar().more.is_empty());
    }

    #[test]
    fn a_failed_close_out_reopens_the_choices_and_says_so() {
        let plan = PlanId::new_v7();
        let (mut screen, _) = loaded(
            vec![snap(1, WorkStatus::InProgress)],
            vec![run(plan, RunStatus::InProgress)],
        );
        screen.update(Event::CloseOutTapped);
        screen.update(Event::CloseOutChosen(RunStatus::Failed));
        let toasts = screen.update(Event::CloseOutFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "no"),
        });
        assert!(!toasts.is_empty());
        let confirm = screen.view().close_out.expect("still open");
        assert!(!confirm.closing && confirm.choices.iter().all(ToolbarActionView::enabled));
    }

    fn failed_screen() -> RunScreen {
        let mut failed = run(PlanId::new_v7(), RunStatus::Failed);
        failed.settled_reason = Some("tests failed".to_owned());
        loaded(vec![snap(1, WorkStatus::Blocked)], vec![failed]).0
    }

    #[test]
    fn mark_recovered_is_offered_only_for_a_failed_run() {
        let plan = PlanId::new_v7();
        for status in [
            RunStatus::Queued,
            RunStatus::InProgress,
            RunStatus::Completed,
            RunStatus::Cancelled,
            RunStatus::Stale,
        ] {
            let mut r = run(plan, status);
            r.job_id = Some(JobId::new_v7());
            let (mut screen, _) = loaded(vec![snap(1, WorkStatus::InProgress)], vec![r]);
            assert!(
                !more_labels(&screen).contains(&"Mark recovered".to_owned()),
                "{status}"
            );
            screen.update(Event::RecoverTapped);
            assert_eq!(screen.view().recover, None, "{status}");
        }
        let screen = failed_screen();
        let action = screen.toolbar().more.remove(0);
        assert_eq!(
            (action.label.as_str(), &action.intent),
            ("Mark recovered", &Intent::MarkRunRecovered)
        );
        assert!(action.enabled());
    }

    #[test]
    fn mark_recovered_is_disabled_offline_and_cannot_be_opened() {
        let mut screen = failed_screen();
        screen.set_online(false);
        let action = screen.toolbar().more.remove(0);
        assert_eq!(action.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(screen.update(Event::RecoverTapped).is_empty());
        assert_eq!(screen.view().recover, None);
    }

    #[test]
    fn the_recover_dialog_takes_only_a_pull_request_number_of_one_or_more() {
        let mut screen = failed_screen();
        // Confirming without having been asked does nothing.
        assert!(screen.update(Event::RecoverConfirmed).is_empty());

        screen.update(Event::RecoverTapped);
        let dialog = screen.view().recover.expect("dialog");
        assert_eq!(dialog.heading, "Mark recovered");
        assert_eq!(dialog.confirm_label, "Mark recovered");
        // Blank: disabled, but no error until something is typed.
        assert!(!dialog.can_confirm && dialog.error.is_none());
        assert!(dialog.confirm_disabled_reason.is_some());
        for bad in [
            "",
            "  ",
            "0",
            "abc",
            "#12",
            "1.5",
            "-3",
            "99999999999999999999",
        ] {
            screen.update(Event::RecoverDraftChanged(bad.to_owned()));
            let dialog = screen.view().recover.expect("dialog");
            assert!(!dialog.can_confirm, "{bad:?}");
            assert_eq!(dialog.error.is_some(), !bad.trim().is_empty(), "{bad:?}");
            assert!(screen.update(Event::RecoverConfirmed).is_empty(), "{bad:?}");
        }
        screen.update(Event::RecoverDraftChanged(" 42 ".to_owned()));
        let dialog = screen.view().recover.expect("dialog");
        assert!(dialog.can_confirm && dialog.error.is_none());

        // Dismissing closes it without sending anything, and reopening starts blank.
        assert!(screen.update(Event::RecoverDismissed).is_empty());
        assert_eq!(screen.view().recover, None);
        screen.update(Event::RecoverTapped);
        assert_eq!(screen.view().recover.expect("dialog").draft, "");
    }

    #[test]
    fn mark_recovered_settles_with_the_number_and_refreshes() {
        let mut screen = failed_screen();
        let run_id = screen.run.as_ref().expect("run").id;
        screen.update(Event::RecoverTapped);
        screen.update(Event::RecoverDraftChanged("42".to_owned()));
        let effects = screen.update(Event::RecoverConfirmed);
        assert_eq!(
            effects,
            [Effect::MarkRunRecovered {
                run_id,
                pr_number: 42
            }]
        );
        let dialog = screen.view().recover.expect("open");
        assert!(dialog.recovering && !dialog.can_confirm);
        // A second confirm while it is in flight sends nothing.
        assert!(screen.update(Event::RecoverConfirmed).is_empty());

        let mut recovered = screen.run.clone().expect("run");
        recovered.status = RunStatus::Completed;
        recovered.pr_number = Some(42);
        recovered.recovered_at = Some(UnixMillis(1));
        let effects = screen.update(Event::Recovered {
            run: recovered,
            changed: true,
        });
        assert_eq!(
            effects,
            [
                Effect::LoadRun {
                    plan_id: screen.plan_id()
                },
                Effect::ReloadPlans,
                Effect::Persist
            ]
        );
        let view = screen.view();
        assert_eq!(view.run_status_label, "Completed · recovered by hand");
        assert_eq!(
            view.banner.as_deref(),
            Some("Recovered by hand after it failed: tests failed")
        );
        assert_eq!(view.recover, None);
        assert!(screen.toolbar().more.is_empty());
    }

    #[test]
    fn a_recover_that_changed_nothing_says_so() {
        let mut screen = failed_screen();
        screen.update(Event::RecoverTapped);
        screen.update(Event::RecoverDraftChanged("7".to_owned()));
        screen.update(Event::RecoverConfirmed);
        let mut completed = screen.run.clone().expect("run");
        completed.status = RunStatus::Completed;
        let effects = screen.update(Event::Recovered {
            run: completed,
            changed: false,
        });
        assert_eq!(effects.len(), 4);
        assert!(matches!(effects.last(), Some(Effect::Toast(_))));
        assert_eq!(screen.view().run_status_label, "Completed");
    }

    #[test]
    fn a_failed_recover_keeps_the_dialog_and_says_so() {
        let mut screen = failed_screen();
        screen.update(Event::RecoverTapped);
        screen.update(Event::RecoverDraftChanged("7".to_owned()));
        screen.update(Event::RecoverConfirmed);
        let toasts = screen.update(Event::RecoverFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "no"),
        });
        assert!(!toasts.is_empty());
        let dialog = screen.view().recover.expect("still open");
        assert!(!dialog.recovering && dialog.can_confirm);
        assert_eq!(dialog.draft, "7");
    }
}
