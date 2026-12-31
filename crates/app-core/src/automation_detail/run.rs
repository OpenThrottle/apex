//! One command run, opened from its automation (plan 735b50a9): its status, trigger and duration,
//! its steps with what each printed, its log as it is written, its questions, the threads its
//! script started and the event that started it. Cancel, Resume and Start over are here, each
//! with its reason when it cannot be used.
//!
//! The run is read again whenever its automation's runs change (the app's entity stream); the log is
//! followed on its own subscription from the last byte held, so a reconnect or a resume goes on
//! where it stopped. What a step printed is read only once the step is opened.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use ot_client::domain::{
    AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus, AutomationRunTrigger,
    ChatListItem, UnixMillis,
};
use ot_client::{
    AutomationListItem, CommandLogEvent, CommandLogPage, CommandRunDetail, CommandRunEvent,
    CommandStepItem, CommandStepOutput, CommandStepState,
};

use super::run_log::{RunLog, plain_text};
use super::trigger_tone;
use crate::app::{Intent, Tab};
use crate::automations::{
    APPROVE_FIRST, relative_time, run_label, run_reason, run_tone, trigger_label,
};
use crate::chat_list::{ChatRowState, row_state};
use crate::client::{ClientFailure, FailureKind};
use crate::common::{OFFLINE_REASON, Tone};
use crate::drawer::elapsed;
use crate::effect::Effect;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
};
use crate::run_question::{self, CommandQuestionView};
use crate::toasts::Toast;

/// How long to wait before following a log again whose stream was cut.
const REFOLLOW_DELAY: Duration = Duration::from_secs(2);
/// How often an open run's duration moves.
const TICK: Duration = Duration::from_secs(1);
/// The most characters of one step's output that are drawn.
const STEP_OUTPUT_SHOWN: usize = 64 * 1024;

const DELETED_AUTOMATION: &str = "Its automation was deleted";
const EVENT_GONE: &str = "The webhook delivery that started it was deleted after 7 days";
const STEPS_GONE: &str = "Its finished steps were deleted 30 days after it ended";

/// What the run's view asks for, sent with `Intent::CommandRun`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandRunInput {
    /// Stop it, with its processes and the threads it started.
    Cancel,
    /// Run it again in the same run: its finished steps are skipped.
    Resume,
    /// Run it again from the beginning, as a new run.
    StartOver,
    /// Show or hide what the finished step `name` printed.
    ToggleStep { name: String },
    /// Read the page of the log before what is shown.
    LoadEarlierLog,
}

/// The writes of [`CommandRunInput`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandRunWrite {
    Cancel,
    Resume,
    StartOver,
}

/// What can happen to an open run.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandRunUpdate {
    Loaded(Result<Box<CommandRunDetail>, ClientFailure>),
    EventLoaded(Result<CommandRunEvent, ClientFailure>),
    StepOutput {
        name: String,
        outcome: Result<CommandStepOutput, ClientFailure>,
    },
    EarlierLog(Result<CommandLogPage, ClientFailure>),
    /// A message of the log's subscription. `token` echoes [`Effect::FollowRunLog`].
    Log {
        token: u64,
        event: CommandLogEvent,
    },
    /// That subscription ended without saying the log had.
    LogCut {
        token: u64,
    },
    /// The daemon answered a write with the run (for Start over, the new one).
    Wrote {
        write: CommandRunWrite,
        outcome: Result<Box<AutomationRun>, ClientFailure>,
    },
    Ticked {
        token: u64,
    },
}

/// A finished step's output, read when the user opens the step.
#[derive(Debug)]
enum Output {
    Loading,
    Loaded { text: String, note: Option<String> },
    Failed(String),
}

#[derive(Debug)]
pub(crate) struct CommandRunScreen {
    automation_id: AutomationId,
    run_id: AutomationRunId,
    detail: Option<CommandRunDetail>,
    loading: bool,
    /// Something changed while a read was in flight: read again when it lands.
    dirty: bool,
    not_found: bool,
    error: Option<String>,
    online: bool,
    working: Option<CommandRunWrite>,
    event: Option<Result<CommandRunEvent, String>>,
    outputs: BTreeMap<String, Output>,
    log: RunLog,
    log_error: Option<String>,
    earlier_loading: bool,
    /// The log subscription now open.
    following: bool,
    token: u64,
    /// The timer that moves the duration runs.
    ticking: bool,
}

/// What the view reads beside its own state.
pub(crate) struct RunContext<'a> {
    /// The run's automation, when the list has it.
    pub automation: Option<&'a AutomationListItem>,
    /// The automations list has loaded, so an automation it does not have is gone.
    pub automations_loaded: bool,
    /// The questions whose answers are on their way.
    pub sending: &'a HashSet<(AutomationRunId, String)>,
    pub now: i64,
}

/// One step of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandStepView {
    pub name: String,
    /// "Finished", "Running", "Failed (exit 2)", "Skipped, already done".
    pub state_label: String,
    pub tone: Tone,
    pub running: bool,
    /// The command it runs, when it is known.
    pub command: Option<String>,
    pub when_label: String,
    /// It finished and printed something: `CommandRunInput::ToggleStep` shows it.
    pub can_open: bool,
    pub open: bool,
    pub output: Option<String>,
    /// Beside or in place of the output: "Loading…", "Only the first 1 MB was saved".
    pub output_note: Option<String>,
}

/// A thread the run's script started; open it with `Intent::OpenChat`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRunThreadView {
    pub chat_id: String,
    pub title: String,
    pub state_label: String,
    pub tone: Tone,
    pub when_label: String,
}

/// Why a run ended as it did, over its steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRunNoticeView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
}

/// A command run, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandRunView {
    pub automation_id: String,
    pub run_id: String,
    pub automation_name: String,
    /// Automations / automation / run, with Cancel, Resume and Start over as its state allows.
    pub toolbar: RouteToolbarView,
    pub status_label: String,
    pub tone: Tone,
    /// It is queued, running or waiting.
    pub open: bool,
    /// "Run now", "Webhook" …
    pub trigger_label: String,
    pub trigger_tone: Tone,
    /// "Started 2 min ago", or "Queued just now".
    pub when_label: String,
    /// "1m 30s", without the time it waited on questions.
    pub duration_label: Option<String>,
    /// "Exit code 2", once its command ended.
    pub exit_label: Option<String>,
    pub command: String,
    pub checkout_path: Option<String>,
    pub notice: Option<CommandRunNoticeView>,
    /// Why Resume or Start over cannot be used, under the notice: a tooltip cannot be read on a
    /// phone.
    pub blocked_note: Option<String>,
    pub questions: Vec<CommandQuestionView>,
    pub steps: Vec<CommandStepView>,
    /// In place of the steps: it has none.
    pub steps_note: Option<String>,
    pub log: String,
    /// The log is followed live.
    pub log_live: bool,
    /// Over the log, or in place of it.
    pub log_note: Option<String>,
    pub can_load_earlier_log: bool,
    pub threads: Vec<CommandRunThreadView>,
    /// The JSON its script reads from `OT_EVENT_FILE`.
    pub event: Option<String>,
    pub event_note: Option<String>,
    pub loading: bool,
    pub not_found: bool,
    pub banner: Option<String>,
}

impl CommandRunScreen {
    pub(crate) fn new(automation_id: AutomationId, run_id: AutomationRunId, online: bool) -> Self {
        Self {
            automation_id,
            run_id,
            detail: None,
            loading: false,
            dirty: false,
            not_found: false,
            error: None,
            online,
            working: None,
            event: None,
            outputs: BTreeMap::new(),
            log: RunLog::default(),
            log_error: None,
            earlier_loading: false,
            following: false,
            token: 0,
            ticking: false,
        }
    }

    pub(crate) const fn automation_id(&self) -> AutomationId {
        self.automation_id
    }

    pub(crate) const fn run_id(&self) -> AutomationRunId {
        self.run_id
    }

    pub(crate) const fn is_not_found(&self) -> bool {
        self.not_found
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.dirty = false;
            self.working = None;
            self.following = false;
            self.earlier_loading = false;
            self.outputs
                .retain(|_, output| matches!(output, Output::Loaded { .. }));
        }
    }

    fn run(&self) -> Option<&AutomationRun> {
        self.detail.as_ref().map(|d| &d.run)
    }

    fn is_open(&self) -> bool {
        self.run().is_some_and(|run| run.status.is_open())
    }

    /// Read the run, and what started it when that is not known.
    pub(crate) fn refresh(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        if self.loading {
            self.dirty = true;
            return Vec::new();
        }
        self.loading = true;
        let mut effects = vec![Effect::LoadCommandRun {
            run_id: self.run_id,
        }];
        if !matches!(self.event, Some(Ok(_))) {
            effects.push(Effect::LoadCommandRunEvent {
                run_id: self.run_id,
            });
        }
        effects
    }

    /// Follow the log unless it is followed, or all of it is here.
    fn follow(&mut self, delay: Duration) -> Vec<Effect> {
        let cleaned = self
            .run()
            .and_then(|run| run.command.as_ref())
            .is_none_or(|command| command.cleaned_at.is_some());
        if !self.online || self.following || cleaned || (self.log.loaded && !self.is_open()) {
            return Vec::new();
        }
        self.following = true;
        self.token += 1;
        vec![Effect::FollowRunLog {
            run_id: self.run_id,
            from: self.log.follow_from(),
            token: self.token,
            delay,
        }]
    }

    fn tick(&mut self) -> Vec<Effect> {
        if self.ticking || !self.online || !self.is_open() {
            return Vec::new();
        }
        self.ticking = true;
        vec![Effect::TickCommandRun {
            run_id: self.run_id,
            token: self.token,
            delay: TICK,
        }]
    }

    pub(crate) fn update(&mut self, update: CommandRunUpdate) -> Vec<Effect> {
        match update {
            CommandRunUpdate::Loaded(outcome) => {
                self.loading = false;
                match outcome {
                    Ok(detail) => {
                        self.error = None;
                        self.not_found = detail.run.command.is_none();
                        self.detail = Some(*detail);
                    }
                    Err(failure) if failure.kind == FailureKind::NotFound => {
                        self.not_found = true;
                    }
                    Err(failure) => self.error = failure.display(),
                }
                let mut effects = self.follow(Duration::ZERO);
                effects.extend(self.tick());
                if std::mem::take(&mut self.dirty) {
                    effects.extend(self.refresh());
                }
                effects
            }
            CommandRunUpdate::EventLoaded(outcome) => {
                self.event = match outcome {
                    Ok(event) => Some(Ok(event)),
                    Err(failure) => failure.display().map(Err),
                };
                Vec::new()
            }
            CommandRunUpdate::StepOutput { name, outcome } => {
                if let Some(output) = self.outputs.get_mut(&name) {
                    *output = match outcome {
                        Ok(output) => step_output(&output),
                        Err(failure) => Output::Failed(
                            failure
                                .display()
                                .unwrap_or_else(|| "The daemon is away".to_owned()),
                        ),
                    };
                }
                Vec::new()
            }
            CommandRunUpdate::EarlierLog(outcome) => {
                self.earlier_loading = false;
                match outcome {
                    Ok(page) => {
                        self.log.prepend(&page);
                        Vec::new()
                    }
                    Err(failure) => Toast::action_failed("Could not load earlier output", &failure),
                }
            }
            CommandRunUpdate::Log { token, event } => {
                if token != self.token {
                    return Vec::new();
                }
                self.log_error = None;
                match event {
                    CommandLogEvent::Data { start, data } => self.log.append(start, &data.0),
                    CommandLogEvent::Ended => {
                        self.following = false;
                        self.log.loaded = true;
                    }
                }
                Vec::new()
            }
            CommandRunUpdate::LogCut { token } => {
                if token != self.token || !self.following {
                    return Vec::new();
                }
                self.following = false;
                if !self.log.loaded {
                    self.log_error = Some("Could not read the log. Trying again…".to_owned());
                }
                self.follow(REFOLLOW_DELAY)
            }
            CommandRunUpdate::Wrote { write, outcome } => {
                self.working = None;
                match outcome {
                    Ok(run) => {
                        if let Some(detail) = self.detail.as_mut().filter(|d| d.run.id == run.id) {
                            detail.run = *run;
                        }
                        self.refresh()
                    }
                    Err(failure) => {
                        let title = match write {
                            CommandRunWrite::Cancel => "Could not cancel the run",
                            CommandRunWrite::Resume => "Could not resume the run",
                            CommandRunWrite::StartOver => "Could not start the run over",
                        };
                        let mut effects = Toast::action_failed(title, &failure);
                        // It may have moved on without this view hearing of it.
                        effects.extend(self.refresh());
                        effects
                    }
                }
            }
            CommandRunUpdate::Ticked { .. } => {
                self.ticking = false;
                self.tick()
            }
        }
    }

    pub(crate) fn input(&mut self, input: CommandRunInput, cx: &RunContext<'_>) -> Vec<Effect> {
        match input {
            CommandRunInput::Cancel => self.write(CommandRunWrite::Cancel, cx),
            CommandRunInput::Resume => self.write(CommandRunWrite::Resume, cx),
            CommandRunInput::StartOver => self.write(CommandRunWrite::StartOver, cx),
            CommandRunInput::ToggleStep { name } => {
                if self.outputs.remove(&name).is_some() || !self.online {
                    return Vec::new();
                }
                self.outputs.insert(name.clone(), Output::Loading);
                vec![Effect::LoadStepOutput {
                    run_id: self.run_id,
                    name,
                }]
            }
            CommandRunInput::LoadEarlierLog => match self.log.earlier() {
                Some(before) if self.online && !self.earlier_loading => {
                    self.earlier_loading = true;
                    vec![Effect::LoadRunLogBefore {
                        run_id: self.run_id,
                        before,
                    }]
                }
                _ => Vec::new(),
            },
        }
    }

    fn write(&mut self, write: CommandRunWrite, cx: &RunContext<'_>) -> Vec<Effect> {
        let allowed = self
            .actions(cx)
            .into_iter()
            .any(|(offered, reason)| offered == write && reason.is_none());
        if !allowed {
            return Vec::new();
        }
        self.working = Some(write);
        vec![Effect::WriteCommandRun {
            run_id: self.run_id,
            write,
        }]
    }

    /// A thread was published again: its row here moves with it.
    pub(crate) fn chat_changed(&mut self, item: &ChatListItem) {
        let Some(detail) = &mut self.detail else {
            return;
        };
        match detail.chats.iter_mut().find(|c| c.chat.id == item.chat.id) {
            Some(row) => *row = item.clone(),
            None if item.chat.command_run_id == Some(self.run_id) => {
                detail.chats.push(item.clone());
            }
            None => {}
        }
    }

    /// What the run's state offers, the main one first, each with why it cannot be used now.
    fn actions(&self, cx: &RunContext<'_>) -> Vec<(CommandRunWrite, Option<String>)> {
        let Some(run) = self.run() else {
            return Vec::new();
        };
        let Some(command) = run.command.as_ref() else {
            return Vec::new();
        };
        let block = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            self.working.map(|write| {
                match write {
                    CommandRunWrite::Cancel => "Cancelling…",
                    CommandRunWrite::Resume => "Resuming…",
                    CommandRunWrite::StartOver => "Starting over…",
                }
                .to_owned()
            })
        };
        if run.status.is_open() {
            return vec![(CommandRunWrite::Cancel, block)];
        }
        if !matches!(
            run.status,
            AutomationRunStatus::Failed
                | AutomationRunStatus::Interrupted
                | AutomationRunStatus::Cancelled
        ) {
            return Vec::new();
        }
        let pending = cx.automation.is_some_and(|item| {
            item.automation.approval_state == ot_client::domain::ApprovalState::Pending
        });
        let event_gone = run.trigger == AutomationRunTrigger::Webhook
            && matches!(&self.event, Some(Ok(event)) if event.text.is_none());
        let again = block.or_else(|| {
            if cx.automation.is_none() && cx.automations_loaded {
                Some(DELETED_AUTOMATION.to_owned())
            } else if pending {
                Some(APPROVE_FIRST.to_owned())
            } else if event_gone {
                Some(EVENT_GONE.to_owned())
            } else {
                None
            }
        });
        let mut actions = Vec::new();
        // A step that changed since it was done cannot be skipped: the only way on is a new run.
        if command.changed_step.is_none() {
            let resume = again
                .clone()
                .or_else(|| command.cleaned_at.is_some().then(|| STEPS_GONE.to_owned()));
            actions.push((CommandRunWrite::Resume, resume));
        }
        actions.push((CommandRunWrite::StartOver, again));
        actions
    }

    fn toolbar(&self, automation_name: &str, title: &str, cx: &RunContext<'_>) -> RouteToolbarView {
        let mut buttons = self.actions(cx).into_iter().map(|(write, reason)| {
            let (label, input, tip) = match write {
                CommandRunWrite::Cancel => (
                    "Cancel",
                    CommandRunInput::Cancel,
                    "Stops the command and the threads it started",
                ),
                CommandRunWrite::Resume => (
                    "Resume",
                    CommandRunInput::Resume,
                    "Runs the command again and skips the steps that finished",
                ),
                CommandRunWrite::StartOver => (
                    "Start over",
                    CommandRunInput::StartOver,
                    "Runs every step again, as a new run",
                ),
            };
            let action =
                ToolbarActionView::new(label, Intent::CommandRun { input }).with_tooltip(tip);
            match reason {
                Some(reason) => action.disabled(reason),
                None => action,
            }
        });
        let primary = buttons.next().map(PrimaryActionView::new);
        RouteToolbarView {
            breadcrumb: Some(BreadcrumbView::new(
                vec![
                    CrumbView::new(
                        "Automations",
                        Intent::OpenTab {
                            tab: Tab::Automations,
                        },
                    ),
                    CrumbView::new(
                        automation_name,
                        Intent::OpenAutomation {
                            automation_id: self.automation_id.to_string(),
                        },
                    ),
                ],
                title,
            )),
            secondary: buttons.collect(),
            primary,
            ..RouteToolbarView::default()
        }
    }

    pub(crate) fn view(&self, cx: &RunContext<'_>) -> CommandRunView {
        let now = cx.now;
        let automation_name = self
            .detail
            .as_ref()
            .map(|d| d.automation_name.clone())
            .or_else(|| cx.automation.map(|i| i.automation.draft.name.clone()))
            .unwrap_or_else(|| "Automation".to_owned());
        let toolbar = self.toolbar(&automation_name, "Run", cx);
        let run = self.run();
        let command = run.and_then(|run| run.command.as_ref());
        let cleaned = command.is_some_and(|c| c.cleaned_at.is_some());
        let actions = self.actions(cx);
        let blocked_note = actions
            .iter()
            .filter(|_| self.online && self.working.is_none())
            .find_map(|(write, reason)| {
                let what = if *write == CommandRunWrite::Resume {
                    "Resume"
                } else {
                    "Start over"
                };
                reason
                    .as_ref()
                    .map(|r| format!("{what} is off: {}.", lower_first(r)))
            });
        let steps: Vec<CommandStepView> = self
            .detail
            .iter()
            .flat_map(|detail| detail.steps.iter().map(|step| self.step(step, detail, now)))
            .collect();
        let queued = run.is_some_and(|run| run.status == AutomationRunStatus::Queued);
        let log_note = if cleaned {
            Some("Its log was deleted 30 days after it ended.".to_owned())
        } else if let Some(error) = &self.log_error {
            Some(error.clone())
        } else if self.log.gap {
            Some("Some output came too fast to be shown here.".to_owned())
        } else if self.log.text().is_empty() && queued {
            Some("It has not started yet.".to_owned())
        } else if self.log.text().is_empty() && run.is_some_and(|run| run.status.is_open()) {
            Some("Nothing printed yet.".to_owned())
        } else if self.log.text().is_empty() && self.log.loaded {
            Some("It printed nothing.".to_owned())
        } else if self.log.text().is_empty() && run.is_some() {
            Some("Loading…".to_owned())
        } else {
            None
        };
        let (event, event_note) = match &self.event {
            Some(Ok(CommandRunEvent {
                text: Some(text),
                truncated,
            })) => (
                Some(pretty(text)),
                truncated.then(|| "Only its first 256 KB is shown.".to_owned()),
            ),
            Some(Ok(_)) => (
                None,
                Some("The event is deleted 7 days after the run is made.".to_owned()),
            ),
            Some(Err(error)) => (None, Some(error.clone())),
            None => (None, Some("Loading…".to_owned())),
        };
        CommandRunView {
            automation_id: self.automation_id.to_string(),
            run_id: self.run_id.to_string(),
            toolbar,
            status_label: run.map_or_else(String::new, |run| run_label(run).to_owned()),
            tone: run.map_or(Tone::Neutral, run_tone),
            open: self.is_open(),
            trigger_label: run
                .map_or_else(String::new, |run| trigger_label(run.trigger).to_owned()),
            trigger_tone: run.map_or(Tone::Neutral, |run| trigger_tone(run.trigger)),
            when_label: run.map_or_else(String::new, |run| match run.started_at {
                Some(at) => format!("Started {}", relative_time(now, at.0.min(now))),
                None => format!("Queued {}", relative_time(now, run.created_at.0.min(now))),
            }),
            duration_label: run
                .and_then(|run| run.running_ms(UnixMillis(now)))
                .map(elapsed),
            exit_label: command
                .filter(|_| !self.is_open())
                .and_then(|c| c.exit_code)
                .map(|code| format!("Exit code {code}")),
            command: command.map_or_else(String::new, |c| c.command.clone()),
            checkout_path: run.and_then(|run| run.checkout_path.clone()),
            notice: self.notice(),
            blocked_note,
            questions: self.questions(&automation_name, cx),
            steps_note: (steps.is_empty() && run.is_some()).then(|| {
                if cleaned {
                    "Its steps were deleted 30 days after it ended."
                } else {
                    "No steps. A command marks one with `ot step`, and a resumed run skips the \
                     ones that finished."
                }
                .to_owned()
            }),
            steps,
            log: self.log.text().to_owned(),
            log_live: self.following && self.is_open(),
            log_note,
            can_load_earlier_log: self.online
                && !cleaned
                && !self.earlier_loading
                && self.log.earlier().is_some(),
            threads: self
                .detail
                .iter()
                .flat_map(|d| d.chats.iter().map(|chat| thread(chat, now)))
                .collect(),
            event,
            event_note,
            loading: run.is_none() && !self.not_found && self.error.is_none(),
            not_found: self.not_found,
            banner: if self.not_found {
                Some("That run no longer exists".to_owned())
            } else {
                self.error.clone()
            },
            automation_name,
        }
    }

    /// The open questions first, since the run waits on them.
    fn questions(&self, automation_name: &str, cx: &RunContext<'_>) -> Vec<CommandQuestionView> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let mut questions: Vec<CommandQuestionView> = detail
            .questions
            .iter()
            .map(|question| {
                let asked = &question.question;
                run_question::view(
                    question,
                    automation_name,
                    detail.run.status.is_open(),
                    cx.sending.contains(&(asked.run_id, asked.name.clone())),
                    self.online,
                    cx.now,
                )
            })
            .collect();
        questions.sort_by_key(|q| !q.open);
        questions
    }

    fn notice(&self) -> Option<CommandRunNoticeView> {
        let detail = self.detail.as_ref()?;
        let run = &detail.run;
        if let Some(name) = run.command.as_ref().and_then(|c| c.changed_step.as_ref()) {
            let is_step = detail.steps.iter().any(|s| &s.name == name);
            let is_question = detail.questions.iter().any(|q| &q.question.name == name);
            let (kind, what) = if is_question && !is_step {
                (
                    "question",
                    "asked with other choices than when it was answered",
                )
            } else {
                (
                    "step",
                    "run with a different command than the one that finished",
                )
            };
            return Some(CommandRunNoticeView {
                title: format!("The {kind} “{name}” changed"),
                message: format!(
                    "It was {what}, so its saved result no longer fits and the run stopped. \
                     Start over to run every step again."
                ),
                tone: Tone::Danger,
            });
        }
        let (title, message, tone) = match run.status {
            AutomationRunStatus::Failed => (
                "The run failed",
                run_reason(run).map_or_else(
                    || "Its log says more.".to_owned(),
                    |reason| sentence(&reason),
                ),
                Tone::Danger,
            ),
            AutomationRunStatus::Interrupted => (
                "The run was interrupted",
                run.outcome
                    .clone()
                    .unwrap_or_else(|| "OpenThrottle or this Mac stopped while it ran.".to_owned()),
                Tone::Warning,
            ),
            AutomationRunStatus::Skipped => (
                "The run was skipped",
                run_reason(run).unwrap_or_default(),
                Tone::Neutral,
            ),
            AutomationRunStatus::Queued => ("Waiting to start", run_reason(run)?, Tone::Neutral),
            _ => return None,
        };
        Some(CommandRunNoticeView {
            title: title.to_owned(),
            message,
            tone,
        })
    }

    fn step(&self, step: &CommandStepItem, detail: &CommandRunDetail, now: i64) -> CommandStepView {
        // Resuming starts the run again, so a step done before that is one it does not run again.
        let resumed = detail.run.started_at.is_none_or(|at| step.at < at);
        let (state_label, tone) = match step.state {
            CommandStepState::Running => ("Running".to_owned(), Tone::Active),
            CommandStepState::Finished { .. } if resumed => {
                ("Skipped, already done".to_owned(), Tone::Neutral)
            }
            CommandStepState::Finished { .. } => ("Finished".to_owned(), Tone::Success),
            CommandStepState::Failed { exit_code } => {
                (format!("Failed (exit {exit_code})"), Tone::Danger)
            }
        };
        let can_open = matches!(step.state, CommandStepState::Finished { output_bytes, .. } if output_bytes > 0);
        let shown = self.outputs.get(&step.name).filter(|_| can_open);
        let (output, output_note) = match shown {
            Some(Output::Loaded { text, note }) => (Some(text.clone()), note.clone()),
            Some(Output::Loading) => (None, Some("Loading…".to_owned())),
            Some(Output::Failed(error)) => (None, Some(error.clone())),
            None => (None, None),
        };
        CommandStepView {
            name: step.name.clone(),
            state_label,
            tone,
            running: step.state == CommandStepState::Running,
            command: step.command.clone(),
            when_label: relative_time(now, step.at.0.min(now)),
            can_open,
            open: shown.is_some(),
            output,
            output_note,
        }
    }
}

fn step_output(output: &CommandStepOutput) -> Output {
    let mut text = plain_text(&output.output.0);
    let note = if text.len() > STEP_OUTPUT_SHOWN {
        text.truncate(text.floor_char_boundary(STEP_OUTPUT_SHOWN));
        Some("Only its first 64 KB is shown.".to_owned())
    } else if output.truncated {
        Some("It printed more than was saved.".to_owned())
    } else {
        None
    };
    Output::Loaded { text, note }
}

fn thread(item: &ChatListItem, now: i64) -> CommandRunThreadView {
    let state = row_state(item);
    CommandRunThreadView {
        chat_id: item.chat.id.to_string(),
        title: if item.chat.title.trim().is_empty() {
            "New thread".to_owned()
        } else {
            item.chat.title.clone()
        },
        state_label: state.label().to_owned(),
        tone: match state {
            ChatRowState::NeedsYou => Tone::Warning,
            ChatRowState::Working => Tone::Active,
            ChatRowState::ToReview | ChatRowState::Idle | ChatRowState::Archived => Tone::Neutral,
        },
        when_label: relative_time(now, item.chat.updated_at.0.min(now)),
    }
}

fn pretty(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| text.to_owned())
}

/// "Its automation was deleted" as the end of a sentence.
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The daemon's reason ("exited with code 2") as the notice says it: with a capital.
fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
