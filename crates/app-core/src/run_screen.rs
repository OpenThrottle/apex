//! The live run screen: one run of a plan, its tasks, its status, and its output as it streams.
//!
//! The daemon has no output subscription yet, so the screen polls `output.list` with an integer
//! cursor while the run is open: each [`Effect::PollOutput`] is a timer plus one read, and the
//! model asks for the next one until the run has settled and its output is drained. Task statuses
//! come from the app's single status-event stream.

use std::collections::VecDeque;
use std::time::Duration;

use ot_client::domain::{
    AgentAccountRecord, OutputChunk, PlanId, PlanRun, RunId, RunStatus, TaskId, WorkStatus,
};
use serde::{Deserialize, Serialize};

use crate::app::Intent;
use crate::client::{ClientFailure, OUTPUT_PAGE};
use crate::common::{OFFLINE_REASON, Tone, progress, run_label, work_label};
use crate::effect::Effect;
use crate::toasts::{RetryTarget, Toast};

/// How many log lines the view carries. Older lines are counted, not kept: the view is copied to
/// the UI every frame, so it must stay small however long the run.
pub const LOG_WINDOW: usize = 500;

/// How many lines the screen keeps in memory.
const LOG_KEEP: usize = 5_000;

/// How often the open run's output is polled.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// A task as loaded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSnapshot {
    pub id: TaskId,
    pub title: String,
    pub status: WorkStatus,
}

/// What the offline cache keeps of a run screen: enough to show it, and the output cursor to
/// continue from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSnapshot {
    pub plan_id: PlanId,
    pub title: String,
    pub tasks: Vec<TaskSnapshot>,
    pub run: Option<PlanRun>,
    /// The newest [`LOG_WINDOW`] lines.
    pub log: Vec<String>,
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
    /// The newest [`LOG_WINDOW`] lines, oldest first.
    pub log_lines: Vec<String>,
    /// How many lines came before `log_lines`.
    pub log_hidden: u64,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub can_start: bool,
    /// Why starting is disabled; set whenever `can_start` is false.
    pub start_disabled_reason: Option<String>,
    pub can_cancel: bool,
    /// Why cancelling is disabled; set whenever `can_cancel` is false.
    pub cancel_disabled_reason: Option<String>,
    /// The daemon is reachable.
    pub is_live: bool,
    /// From the offline cache, or the daemon is unreachable.
    pub stale: bool,
    pub loading: bool,
}

#[derive(Debug)]
pub struct RunScreen {
    plan_id: PlanId,
    requested_run: Option<RunId>,
    title: String,
    tasks: Vec<TaskSnapshot>,
    run: Option<PlanRun>,
    log: VecDeque<String>,
    log_dropped: u64,
    cursor: Option<i64>,
    loaded: bool,
    loading: bool,
    from_cache: bool,
    starting: bool,
    cancelling: bool,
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
            log: VecDeque::new(),
            log_dropped: 0,
            cursor: None,
            loaded: false,
            loading: false,
            from_cache: false,
            starting: false,
            cancelling: false,
            polling: false,
            generation: 0,
            online: false,
            error: None,
            poll_interval,
        }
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
        self.log = snapshot.log.into();
        self.log_dropped = snapshot.log_dropped;
        self.cursor = snapshot.cursor;
        self.from_cache = true;
    }

    pub(crate) fn snapshot(&self) -> Option<RunSnapshot> {
        (!self.title.is_empty()).then(|| RunSnapshot {
            plan_id: self.plan_id,
            title: self.title.clone(),
            tasks: self.tasks.clone(),
            run: self.run.clone(),
            log: self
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
                if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id)
                    && task.status != status
                {
                    task.status = status;
                    let line = format!("▸ {} → {}", task.title, work_label(status));
                    self.push_log(line);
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
                        self.push_log(line.to_owned());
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
            Event::Loaded { .. }
            | Event::LoadFailed { .. }
            | Event::TaskStatusChanged { .. }
            | Event::RunStarted { .. } => Vec::new(),
        }
    }

    fn push_log(&mut self, line: String) {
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

    /// The screen as a UI should draw it.
    #[must_use]
    pub fn view(&self) -> RunView {
        let done = self.tasks.iter().filter(|t| t.status.is_resolved()).count();
        let (subtitle, progress) = progress(done, self.tasks.len());
        let skip = self.log.len().saturating_sub(LOG_WINDOW);
        let cancelling = self.is_open()
            && (self.cancelling
                || self
                    .run
                    .as_ref()
                    .is_some_and(|r| r.cancel_requested_at.is_some()));
        let (run_status_label, run_tone) = match &self.run {
            None => ("No run yet".to_owned(), Tone::Neutral),
            Some(_) if cancelling => ("Cancelling…".to_owned(), Tone::Warning),
            Some(run) => (run_label(run.status).to_owned(), Tone::of_run(run.status)),
        };
        let (banner, banner_tone) = match (&self.error, &self.run) {
            (Some(error), _) => (Some(error.clone()), Tone::Danger),
            (None, Some(run)) => match run.status {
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
            billed_account: self
                .run
                .as_ref()
                .and_then(|r| r.agent_account.as_ref())
                .map(AgentAccountRecord::label),
            is_running: self.is_open(),
            tasks: self
                .tasks
                .iter()
                .map(|task| TaskRowView {
                    id: task.id.to_string(),
                    title: task.title.clone(),
                    status_label: work_label(task.status).to_owned(),
                    tone: Tone::of_work(task.status),
                    is_active: task.status == WorkStatus::InProgress,
                })
                .collect(),
            log_lines: self.log.iter().skip(skip).cloned().collect(),
            log_hidden: self.log_dropped + skip as u64,
            banner,
            banner_tone,
            can_start: start_disabled_reason.is_none(),
            start_disabled_reason,
            can_cancel: cancel_disabled_reason.is_none(),
            cancel_disabled_reason,
            is_live: self.online,
            stale: self.from_cache || !self.online,
            loading: self.loading,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;

    use super::*;
    use crate::testing::run;

    fn snap(n: u8, status: WorkStatus) -> TaskSnapshot {
        TaskSnapshot {
            id: TaskId::new_v7(),
            title: format!("task {n}"),
            status,
        }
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
        assert_eq!(
            view.log_lines,
            ["▸ task 1 → Running"],
            "a repeated status logs nothing"
        );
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
            log: vec!["old line".to_owned()],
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
}
