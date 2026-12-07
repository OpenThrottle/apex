//! The Loop queue panel on the Plans list (plan 9be2c046): the plans queued to run one after
//! another, laid out as a stack of branches from the default branch, with the queue's settings and
//! its Start, Pause and Stop controls. The daemon owns the queue (`loopQueue.*`); this model holds
//! its last answer, turns every user action into one write, and builds the panel's view.
//!
//! Every action a drag could do has a plain path: `Add` and `Move { before }` are what a drop
//! sends, `MoveUp`, `MoveDown`, `Remove` and the row menu's `Add` are the buttons and keys.
//!
//! The panel follows the daemon live: `loop.queueChanged` (any client's write) reloads it, and
//! while the queue is running a task or a run changing reloads it too, so the running entry's
//! task position stays fresh (a run settling emits no queue event).

use ot_client::domain::{
    AgentStatus, DriverCapabilities, LoopQueueState, OnFailure, Patch, PlanId, QueueEntryState,
};
use ot_client::{LoopQueue, LoopQueueItem, LoopQueueSettingsPatch};

use crate::agents::{self, DriverChoiceView};
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::composer::ChoiceView;
use crate::effect::Effect;
use crate::plans::{PlanRowView, PlansView};
use crate::run_config;
use crate::toasts::Toast;

/// What the Loop queue panel's controls send. Every id is the string a view carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopQueueInput {
    /// Append a plan to the queue (a row's menu, or a plan row dropped on the panel).
    Add {
        plan_id: String,
    },
    /// A plan row dropped on a queued card: join the queue just before that card.
    AddBefore {
        plan_id: String,
        before: String,
    },
    /// Take a queued plan out of the queue.
    Remove {
        plan_id: String,
    },
    /// Move a queued card one place earlier or later among the queued ones.
    MoveUp {
        plan_id: String,
    },
    MoveDown {
        plan_id: String,
    },
    /// A card dropped before another (`None`: at the end of the queued ones).
    Move {
        plan_id: String,
        before: Option<String>,
    },
    SetStack {
        stack: bool,
    },
    /// On failure: skip the plan and go on (`true`), or stop the loop (`false`).
    SetSkipOnFailure {
        skip: bool,
    },
    /// The agent every run uses; empty is automatic. The model and effort follow it.
    SetDriver {
        driver: String,
    },
    SetModel {
        model: Option<String>,
    },
    SetEffort {
        effort: Option<String>,
    },
    /// Start the loop, or resume it when paused or stopped, or cancel a pending pause.
    Start,
    /// Pause after the plan in hand.
    Pause,
    /// Ask to stop the loop now; nothing stops until `ConfirmStop`.
    RequestStop,
    CancelStop,
    ConfirmStop,
    /// Queue a failed or skipped plan again.
    Retry {
        plan_id: String,
    },
    /// Remove the done, failed and skipped entries.
    ClearFinished,
}

/// One write to the daemon's queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopQueueWrite {
    Add(Vec<PlanId>),
    Remove(PlanId),
    /// Every queued entry, exactly once, in the new order.
    Reorder(Vec<PlanId>),
    Retry(PlanId),
    ClearFinished,
    Settings(LoopQueueSettingsPatch),
    Start,
    Pause,
    Stop,
}

impl LoopQueueWrite {
    /// The toast's title when the write is refused.
    const fn failure_title(&self) -> &'static str {
        match self {
            Self::Add(_) => "Could not add to the loop queue",
            Self::Remove(_) => "Could not remove from the loop queue",
            Self::Reorder(_) => "Could not reorder the loop queue",
            Self::Retry(_) => "Could not queue the plan again",
            Self::ClearFinished => "Could not clear the finished plans",
            Self::Settings(_) => "Could not change the loop settings",
            Self::Start => "Could not start the loop",
            Self::Pause => "Could not pause the loop",
            Self::Stop => "Could not stop the loop",
        }
    }
}

/// What can happen to the panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Read the queue again (reads that overlap fold into one follow-up).
    Refresh,
    Loaded {
        generation: u64,
        queue: LoopQueue,
    },
    LoadFailed {
        generation: u64,
    },
    Input(LoopQueueInput),
    /// A write answered, with the whole queue.
    Written {
        write: LoopQueueWrite,
        outcome: Result<LoopQueue, ClientFailure>,
    },
    /// A task or a plan's runs changed: reload when the queue is working.
    RunMoved,
    AgentsLoaded {
        agents: Vec<AgentStatus>,
        capabilities: Vec<DriverCapabilities>,
    },
}

// ----- the view -----

/// Where the queue is, for the pill and which controls show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopPhase {
    /// Not started (idle, or nothing loaded): the panel builds the queue.
    Building,
    Running,
    /// Finishing the plan in hand, then pausing.
    Pausing,
    Paused,
    Stopped,
}

/// Where one card is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopCardState {
    Queued,
    Running,
    Done,
    Failed,
    Skipped,
}

/// One plan's share of the progress bar: as wide as its tasks.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopSegmentView {
    pub plan_id: String,
    /// Its task count (at least 1): the segment's relative width.
    pub weight: u32,
    /// 0.0 to 1.0 of the segment filled.
    pub progress: f32,
    pub state: LoopCardState,
    /// For the bar's accessible label: "Plan 2: 1 of 5 tasks done".
    pub label: String,
}

/// One plan in the stack.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopCardView {
    pub plan_id: String,
    /// 1-based, as the "stacks on N" notes number them.
    pub number: u32,
    pub title: String,
    pub state: LoopCardState,
    /// "feature · 4 tasks" while queued; "Done · 5 of 5 tasks", "Running · task 2 of 5",
    /// "Failed", "Skipped" after.
    pub status: String,
    pub tone: Tone,
    /// "from main", "stacks on 2" (queued: "will stack on 2"), "stacked on 1".
    pub stack_note: String,
    /// The running card's bar, 0.0 to 1.0.
    pub progress: Option<f32>,
    /// Why it failed or was skipped.
    pub failure: Option<String>,
    /// "Draft PR #12" once the entry's run opened one, and its link when the forge gave an
    /// address. An entry from before runs kept the address at settle has a number and no link:
    /// draw the label as plain text then.
    pub pr_label: Option<String>,
    pub pr_url: Option<String>,
    /// The run to open ("View run"), once there is one.
    pub run_id: Option<String>,
    /// Queued: it can be dragged, moved and removed.
    pub reorderable: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub can_remove: bool,
    pub can_retry: bool,
}

/// A button of the panel: its label and whether it works now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopActionView {
    pub label: String,
    pub enabled: bool,
    /// Why it is off.
    pub reason: Option<String>,
}

/// The queue's settings: switchable before the loop runs, a summary while it does.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopSettingsView {
    pub stack: bool,
    pub skip_on_failure: bool,
    /// "Automatic" (empty id), then each driver.
    pub drivers: Vec<DriverChoiceView>,
    /// "Automatic", then the chosen driver's models; only "Automatic" with no driver chosen.
    pub models: Vec<ChoiceView>,
    pub efforts: Vec<ChoiceView>,
    pub editable: bool,
    /// Why they cannot be changed now.
    pub disabled_reason: Option<String>,
    /// The read-only lines for a running loop: "Stacking on · stops if a plan fails",
    /// "Claude Code · Opus · medium".
    pub summary: Vec<String>,
    /// The keep-awake line, while the loop runs.
    pub keep_awake: Option<String>,
}

/// The Stop loop confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopStopConfirmView {
    pub heading: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

/// The panel, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopQueuePanelView {
    pub loaded: bool,
    pub phase: LoopPhase,
    /// The pill: "Running", "Pausing", "Paused", "Stopped"; none before the loop starts.
    pub status_label: Option<String>,
    pub tone: Tone,
    /// Before start: "3 plans · 14 tasks". After: "Plan 2 of 3 · 6 of 14 tasks done".
    pub summary: String,
    pub plan_count: u32,
    pub task_count: u32,
    pub tasks_done: u32,
    pub segments: Vec<LoopSegmentView>,
    /// The column's root: "main".
    pub base_label: String,
    pub cards: Vec<LoopCardView>,
    /// The drop target's text.
    pub drop_label: String,
    /// Shown inside the drop target when the queue is empty.
    pub empty_hint: Option<String>,
    pub settings: LoopSettingsView,
    pub start: LoopActionView,
    pub pause: LoopActionView,
    pub stop: LoopActionView,
    pub can_clear_finished: bool,
    pub confirm_stop: Option<LoopStopConfirmView>,
    /// A write is on its way.
    pub busy: bool,
    /// Plans can be added now (the daemon is reachable and the queue is loaded).
    pub can_add: bool,
}

impl Default for LoopQueuePanelView {
    fn default() -> Self {
        LoopModel::default().panel()
    }
}

// ----- pure logic -----

/// The queued entries' plans, in queue order.
#[must_use]
pub fn queued_ids(queue: &LoopQueue) -> Vec<PlanId> {
    queue
        .entries
        .iter()
        .filter(|item| item.entry.state == QueueEntryState::Queued)
        .map(|item| item.entry.plan_id)
        .collect()
}

/// `queued` with `id` moved `delta` places (negative: earlier); `None` when it is not there or
/// would not move.
#[must_use]
pub fn move_by(queued: &[PlanId], id: PlanId, delta: isize) -> Option<Vec<PlanId>> {
    let from = queued.iter().position(|p| *p == id)?;
    let to = from.checked_add_signed(delta)?;
    if to >= queued.len() || to == from {
        return None;
    }
    let mut next = queued.to_vec();
    let moved = next.remove(from);
    next.insert(to, moved);
    Some(next)
}

/// `queued` with `id` placed just before `before` (`None`: last); `None` when nothing changes,
/// when `id` is not queued, or when `before` is not.
#[must_use]
pub fn move_before(queued: &[PlanId], id: PlanId, before: Option<PlanId>) -> Option<Vec<PlanId>> {
    if before == Some(id) || !queued.contains(&id) {
        return None;
    }
    let mut next: Vec<PlanId> = queued.iter().copied().filter(|p| *p != id).collect();
    let at = match before {
        Some(before) => next.iter().position(|p| *p == before)?,
        None => next.len(),
    };
    next.insert(at, id);
    (next != queued).then_some(next)
}

/// The card number of `plan_id` among the entries (1-based).
fn number_of(queue: &LoopQueue, plan_id: PlanId) -> Option<u32> {
    queue
        .entries
        .iter()
        .position(|item| item.entry.plan_id == plan_id)
        .map(|i| i as u32 + 1)
}

fn plural(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn card_state(state: QueueEntryState) -> LoopCardState {
    match state {
        QueueEntryState::Queued => LoopCardState::Queued,
        QueueEntryState::Running => LoopCardState::Running,
        QueueEntryState::Done => LoopCardState::Done,
        QueueEntryState::Failed => LoopCardState::Failed,
        QueueEntryState::Skipped => LoopCardState::Skipped,
    }
}

/// The running entry's task position: the task being worked on, among all of them.
fn task_position(item: &LoopQueueItem) -> u32 {
    (item.tasks_done + 1).min(item.tasks_total.max(1))
}

fn fraction(done: u32, total: u32) -> f32 {
    if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    }
}

fn stack_note(queue: &LoopQueue, item: &LoopQueueItem) -> String {
    let queued = item.entry.state == QueueEntryState::Queued;
    match item.stacks_on {
        None => "from main".to_owned(),
        Some(base) => match number_of(queue, base) {
            Some(n) if queued => format!("stacks on {n}"),
            Some(n) => format!("stacked on {n}"),
            None => "stacked on a finished plan".to_owned(),
        },
    }
}

fn card(queue: &LoopQueue, index: usize, queued: &[PlanId]) -> LoopCardView {
    let item = &queue.entries[index];
    let state = card_state(item.entry.state);
    let plan_id = item.entry.plan_id;
    let tasks = plural(item.tasks_total, "task", "tasks");
    let (status, tone) = match state {
        LoopCardState::Queued => (format!("{} · {tasks}", item.category), Tone::Neutral),
        LoopCardState::Running => (
            format!(
                "Running · task {} of {}",
                task_position(item),
                item.tasks_total.max(1)
            ),
            Tone::Active,
        ),
        LoopCardState::Done => (
            format!("Done · {} of {} tasks", item.tasks_done, item.tasks_total),
            Tone::Success,
        ),
        LoopCardState::Failed => ("Failed".to_owned(), Tone::Danger),
        LoopCardState::Skipped => ("Skipped".to_owned(), Tone::Warning),
    };
    let at = queued.iter().position(|p| *p == plan_id);
    let is_queued = state == LoopCardState::Queued;
    LoopCardView {
        plan_id: plan_id.to_string(),
        number: index as u32 + 1,
        title: item.title.clone(),
        state,
        status,
        tone,
        stack_note: stack_note(queue, item),
        progress: (state == LoopCardState::Running)
            .then(|| fraction(item.tasks_done, item.tasks_total)),
        failure: item.entry.failure_reason.clone(),
        pr_label: match (item.entry.pr_number, &item.entry.pr_url) {
            (Some(n), _) => Some(format!("Draft PR #{n}")),
            (None, Some(_)) => Some("Draft PR".to_owned()),
            (None, None) => None,
        },
        pr_url: item.entry.pr_url.clone(),
        run_id: item.entry.run_id.map(|id| id.to_string()),
        reorderable: is_queued,
        can_move_up: is_queued && at.is_some_and(|i| i > 0),
        can_move_down: is_queued && at.is_some_and(|i| i + 1 < queued.len()),
        can_remove: is_queued,
        can_retry: matches!(state, LoopCardState::Failed | LoopCardState::Skipped),
    }
}

// ----- the model -----

/// The panel's model: the daemon's last answer plus the few things the panel itself holds.
#[derive(Debug, Default)]
pub struct LoopModel {
    queue: Option<LoopQueue>,
    generation: u64,
    loading: bool,
    /// Something changed while a read was in flight: read again when it lands.
    dirty: bool,
    online: bool,
    /// Writes sent and not yet answered.
    writing: u32,
    confirming_stop: bool,
    /// A plan added by a drop on a card, and the card it goes before once the add lands.
    placing: Option<(PlanId, PlanId)>,
    agents: Vec<AgentStatus>,
    capabilities: Vec<DriverCapabilities>,
    agents_loaded: bool,
}

impl LoopModel {
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.dirty = false;
            self.writing = 0;
            self.placing = None;
        }
    }

    pub(crate) fn set_agent_setup(
        &mut self,
        agents: &[AgentStatus],
        capabilities: &[DriverCapabilities],
    ) {
        self.agents = agents.to_vec();
        self.capabilities = capabilities.to_vec();
        self.agents_loaded = true;
    }

    pub(crate) const fn agents_loaded(&self) -> bool {
        self.agents_loaded
    }

    /// The queue as last read.
    #[must_use]
    pub const fn queue(&self) -> Option<&LoopQueue> {
        self.queue.as_ref()
    }

    fn state(&self) -> LoopQueueState {
        self.queue
            .as_ref()
            .map_or(LoopQueueState::Idle, |q| q.state)
    }

    fn working(&self) -> bool {
        self.state().is_active()
    }

    fn request(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        if self.loading {
            self.dirty = true;
            return Vec::new();
        }
        self.loading = true;
        self.generation += 1;
        vec![Effect::LoadLoopQueue {
            generation: self.generation,
        }]
    }

    fn write(&mut self, write: LoopQueueWrite) -> Vec<Effect> {
        if !self.online || self.queue.is_none() {
            return Vec::new();
        }
        self.writing += 1;
        vec![Effect::WriteLoopQueue { write }]
    }

    fn settings_write(&mut self, patch: LoopQueueSettingsPatch) -> Vec<Effect> {
        if self.working() {
            return Vec::new();
        }
        self.write(LoopQueueWrite::Settings(patch))
    }

    fn id(text: &str) -> Option<PlanId> {
        text.parse().ok()
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Refresh => self.request(),
            Event::RunMoved => {
                if self.working() {
                    self.request()
                } else {
                    Vec::new()
                }
            }
            Event::Loaded { generation, queue } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.loading = false;
                self.set_queue(queue);
                if std::mem::take(&mut self.dirty) {
                    return self.request();
                }
                Vec::new()
            }
            Event::LoadFailed { generation } => {
                if generation == self.generation {
                    self.loading = false;
                    self.dirty = false;
                }
                Vec::new()
            }
            Event::Written { write, outcome } => {
                self.writing = self.writing.saturating_sub(1);
                let placing = match &write {
                    LoopQueueWrite::Add(added) => {
                        self.placing.take().filter(|(id, _)| added == &[*id])
                    }
                    _ => None,
                };
                match outcome {
                    Ok(queue) => {
                        // An older read in flight would put back what this answer replaced.
                        self.generation += 1;
                        self.loading = false;
                        self.dirty = false;
                        // A plan dropped on a card joined at the end: now put it before that card
                        // (it stays last when that card has started or left meanwhile).
                        let next = placing.and_then(|(id, before)| {
                            move_before(&queued_ids(&queue), id, Some(before))
                        });
                        self.set_queue(queue);
                        self.reorder(next)
                    }
                    Err(failure) => {
                        // The queue may have moved under us (another client): read it again.
                        let mut effects = Toast::action_failed(write.failure_title(), &failure);
                        effects.extend(self.request());
                        effects
                    }
                }
            }
            Event::AgentsLoaded {
                agents,
                capabilities,
            } => {
                self.set_agent_setup(&agents, &capabilities);
                Vec::new()
            }
            Event::Input(input) => self.input(input),
        }
    }

    fn set_queue(&mut self, queue: LoopQueue) {
        if !matches!(
            queue.state,
            LoopQueueState::Running | LoopQueueState::Pausing | LoopQueueState::Paused
        ) {
            // Nothing left to stop.
            self.confirming_stop = false;
        }
        self.queue = Some(queue);
    }

    fn input(&mut self, input: LoopQueueInput) -> Vec<Effect> {
        let Some(queue) = &self.queue else {
            return Vec::new();
        };
        let queued = queued_ids(queue);
        match input {
            LoopQueueInput::Add { plan_id } => match Self::id(&plan_id) {
                Some(id) if queue.entries.iter().all(|i| i.entry.plan_id != id) => {
                    self.write(LoopQueueWrite::Add(vec![id]))
                }
                _ => Vec::new(),
            },
            LoopQueueInput::AddBefore { plan_id, before } => {
                match (Self::id(&plan_id), Self::id(&before)) {
                    (Some(id), Some(before))
                        if queue.entries.iter().all(|i| i.entry.plan_id != id)
                            && queued.contains(&before) =>
                    {
                        self.placing = Some((id, before));
                        self.write(LoopQueueWrite::Add(vec![id]))
                    }
                    _ => Vec::new(),
                }
            }
            LoopQueueInput::Remove { plan_id } => match Self::id(&plan_id) {
                Some(id) if queued.contains(&id) => self.write(LoopQueueWrite::Remove(id)),
                _ => Vec::new(),
            },
            LoopQueueInput::MoveUp { plan_id } => {
                self.reorder(Self::id(&plan_id).and_then(|id| move_by(&queued, id, -1)))
            }
            LoopQueueInput::MoveDown { plan_id } => {
                self.reorder(Self::id(&plan_id).and_then(|id| move_by(&queued, id, 1)))
            }
            LoopQueueInput::Move { plan_id, before } => {
                let before = before.as_deref().map(Self::id);
                if before == Some(None) {
                    return Vec::new();
                }
                let next =
                    Self::id(&plan_id).and_then(|id| move_before(&queued, id, before.flatten()));
                self.reorder(next)
            }
            LoopQueueInput::SetStack { stack } => self.settings_write(LoopQueueSettingsPatch {
                stack: Some(stack),
                ..LoopQueueSettingsPatch::default()
            }),
            LoopQueueInput::SetSkipOnFailure { skip } => {
                self.settings_write(LoopQueueSettingsPatch {
                    on_failure: Some(if skip {
                        OnFailure::Skip
                    } else {
                        OnFailure::Stop
                    }),
                    ..LoopQueueSettingsPatch::default()
                })
            }
            LoopQueueInput::SetDriver { driver } => {
                let driver = (!driver.is_empty()).then_some(driver);
                if let Some(id) = &driver
                    && (agents::unusable_reason(&self.agents, id).is_some()
                        || !self.capabilities.iter().any(|c| &c.id == id))
                {
                    return Vec::new();
                }
                // The model and effort follow the driver: keep only what it offers.
                let settings = &queue.settings;
                let caps = driver
                    .as_ref()
                    .and_then(|id| self.capabilities.iter().find(|c| &c.id == id));
                let keep_model = settings
                    .model
                    .as_ref()
                    .is_some_and(|m| caps.is_some_and(|c| c.models.iter().any(|o| &o.id == m)));
                let keep_effort = settings
                    .effort
                    .as_ref()
                    .is_some_and(|e| caps.is_some_and(|c| c.efforts.contains(e)));
                self.settings_write(LoopQueueSettingsPatch {
                    driver: driver.map_or(Patch::Clear, Patch::Set),
                    model: if keep_model || settings.model.is_none() {
                        Patch::Keep
                    } else {
                        Patch::Clear
                    },
                    effort: if keep_effort || settings.effort.is_none() {
                        Patch::Keep
                    } else {
                        Patch::Clear
                    },
                    ..LoopQueueSettingsPatch::default()
                })
            }
            LoopQueueInput::SetModel { model } => {
                let offered = model.as_ref().is_none_or(|id| {
                    self.driver_caps(queue)
                        .is_some_and(|c| c.models.iter().any(|m| &m.id == id))
                });
                if !offered {
                    return Vec::new();
                }
                self.settings_write(LoopQueueSettingsPatch {
                    model: model.map_or(Patch::Clear, Patch::Set),
                    ..LoopQueueSettingsPatch::default()
                })
            }
            LoopQueueInput::SetEffort { effort } => {
                let offered = effort.as_ref().is_none_or(|e| {
                    self.driver_caps(queue)
                        .is_some_and(|c| c.efforts.contains(e))
                });
                if !offered {
                    return Vec::new();
                }
                self.settings_write(LoopQueueSettingsPatch {
                    effort: effort.map_or(Patch::Clear, Patch::Set),
                    ..LoopQueueSettingsPatch::default()
                })
            }
            LoopQueueInput::Start => {
                if self.start_block().is_some() {
                    return Vec::new();
                }
                self.write(LoopQueueWrite::Start)
            }
            LoopQueueInput::Pause => {
                if queue.state != LoopQueueState::Running {
                    return Vec::new();
                }
                self.write(LoopQueueWrite::Pause)
            }
            LoopQueueInput::RequestStop => {
                if self.stop_block().is_none() {
                    self.confirming_stop = true;
                }
                Vec::new()
            }
            LoopQueueInput::CancelStop => {
                self.confirming_stop = false;
                Vec::new()
            }
            LoopQueueInput::ConfirmStop => {
                if !std::mem::take(&mut self.confirming_stop) || self.stop_block().is_some() {
                    return Vec::new();
                }
                self.write(LoopQueueWrite::Stop)
            }
            LoopQueueInput::Retry { plan_id } => match Self::id(&plan_id) {
                Some(id)
                    if queue.entries.iter().any(|i| {
                        i.entry.plan_id == id
                            && matches!(
                                i.entry.state,
                                QueueEntryState::Failed | QueueEntryState::Skipped
                            )
                    }) =>
                {
                    self.write(LoopQueueWrite::Retry(id))
                }
                _ => Vec::new(),
            },
            LoopQueueInput::ClearFinished => {
                if queue.entries.iter().any(|i| i.entry.state.is_finished()) {
                    self.write(LoopQueueWrite::ClearFinished)
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn reorder(&mut self, next: Option<Vec<PlanId>>) -> Vec<Effect> {
        next.map_or_else(Vec::new, |ids| self.write(LoopQueueWrite::Reorder(ids)))
    }

    fn driver_caps(&self, queue: &LoopQueue) -> Option<&DriverCapabilities> {
        let id = queue.settings.driver.as_deref()?;
        self.capabilities.iter().find(|c| c.id == id)
    }

    /// Why Start is off, or `None`.
    fn start_block(&self) -> Option<String> {
        let Some(queue) = &self.queue else {
            return Some("Loading the queue…".to_owned());
        };
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        if queue.stop_requested_at.is_some() {
            return Some("The loop is still stopping. Try again in a moment.".to_owned());
        }
        if queue.state == LoopQueueState::Running {
            return Some("The loop is already running.".to_owned());
        }
        if queue.next_queued().is_none() {
            return Some("Add a plan to the queue first.".to_owned());
        }
        None
    }

    fn stop_block(&self) -> Option<String> {
        let Some(queue) = &self.queue else {
            return Some("Loading the queue…".to_owned());
        };
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        match queue.state {
            LoopQueueState::Running | LoopQueueState::Pausing | LoopQueueState::Paused => None,
            LoopQueueState::Idle | LoopQueueState::Stopped => {
                Some("The loop isn't running.".to_owned())
            }
        }
    }

    /// Mark the plan rows the queue holds ("In loop queue · N") and attach the panel.
    pub(crate) fn decorate(&self, view: &mut PlansView) {
        let mark = |row: &mut PlanRowView| self.mark(row);
        view.rows.iter_mut().for_each(mark);
        for group in &mut view.groups {
            group.rows.iter_mut().for_each(mark);
        }
        view.loop_queue = self.panel();
    }

    fn mark(&self, row: &mut PlanRowView) {
        let Some(queue) = &self.queue else {
            return;
        };
        let held = row.id.parse().ok().and_then(|id: PlanId| {
            queue
                .entries
                .iter()
                .position(|i| i.entry.plan_id == id)
                .map(|at| (at as u32 + 1, queue.entries[at].entry.state))
        });
        match held {
            Some((number, QueueEntryState::Queued)) => {
                row.loop_queue_number = Some(number);
                row.state.note = format!("In loop queue · {number}");
            }
            Some((number, _)) => row.loop_queue_number = Some(number),
            None => {}
        }
        row.can_queue = held.is_none()
            && self.online
            && !matches!(row.state.group, crate::plan_state::PlanGroup::Completed);
    }

    fn driver_name(&self, id: &str) -> String {
        self.capabilities
            .iter()
            .find(|c| c.id == id)
            .map_or_else(|| id.to_owned(), |c| c.name.clone())
    }

    fn settings_view(&self, queue: &LoopQueue) -> LoopSettingsView {
        let settings = &queue.settings;
        let working = queue.state.is_active();
        let caps = self.driver_caps(queue);
        let selected = settings.driver.as_deref().unwrap_or("");
        let mut drivers = vec![DriverChoiceView {
            id: String::new(),
            name: "Automatic".to_owned(),
            label: "Automatic".to_owned(),
            selected: settings.driver.is_none(),
            can_select: true,
            disabled_reason: None,
        }];
        drivers.extend(agents::driver_choices(
            &self.capabilities,
            &self.agents,
            selected,
        ));
        let editable = !working && self.online && self.agents_loaded;
        let disabled_reason = if working {
            Some(
                "Settings apply from the next plan; pause or stop the loop to change them."
                    .to_owned(),
            )
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if !self.agents_loaded {
            Some("Loading the agents…".to_owned())
        } else {
            None
        };
        let failure = if settings.on_failure == OnFailure::Skip {
            "skips a plan that fails"
        } else {
            "stops if a plan fails"
        };
        let stacking = if settings.stack {
            "Stacking on"
        } else {
            "Stacking off"
        };
        let mut summary = vec![format!("{stacking} · {failure}")];
        let run_with = match &settings.driver {
            None => "Default agent".to_owned(),
            Some(id) => {
                let model = settings.model.as_ref().map(|m| {
                    caps.and_then(|c| c.models.iter().find(|o| &o.id == m))
                        .map_or_else(|| m.clone(), |o| o.name.clone())
                });
                let mut parts = vec![self.driver_name(id)];
                parts.extend(model);
                parts.extend(settings.effort.clone());
                parts.join(" · ")
            }
        };
        summary.push(run_with);
        LoopSettingsView {
            stack: settings.stack,
            skip_on_failure: settings.on_failure == OnFailure::Skip,
            drivers,
            models: run_config::choices(
                caps.into_iter()
                    .flat_map(|c| c.models.iter().map(|m| (m.id.clone(), m.name.clone()))),
                settings.model.as_deref(),
                "Automatic",
            ),
            efforts: run_config::choices(
                caps.into_iter()
                    .flat_map(|c| c.efforts.iter().map(|e| (e.clone(), e.clone()))),
                settings.effort.as_deref(),
                "Automatic",
            ),
            editable,
            disabled_reason,
            summary,
            keep_awake: working.then(|| "Keeps this Mac awake until the loop ends".to_owned()),
        }
    }

    /// The panel as a UI draws it.
    #[must_use]
    pub fn panel(&self) -> LoopQueuePanelView {
        let off = |label: &str, reason: Option<String>| LoopActionView {
            label: label.to_owned(),
            enabled: reason.is_none(),
            reason,
        };
        let Some(queue) = &self.queue else {
            let waiting = Some("Loading the queue…".to_owned());
            return LoopQueuePanelView {
                loaded: false,
                phase: LoopPhase::Building,
                status_label: None,
                tone: Tone::Neutral,
                summary: String::new(),
                plan_count: 0,
                task_count: 0,
                tasks_done: 0,
                segments: Vec::new(),
                base_label: "main".to_owned(),
                cards: Vec::new(),
                drop_label: "Drop a plan to start the queue".to_owned(),
                empty_hint: None,
                settings: LoopSettingsView {
                    stack: true,
                    skip_on_failure: false,
                    drivers: Vec::new(),
                    models: Vec::new(),
                    efforts: Vec::new(),
                    editable: false,
                    disabled_reason: waiting.clone(),
                    summary: Vec::new(),
                    keep_awake: None,
                },
                start: off("Start loop", waiting.clone()),
                pause: off("Pause after this plan", waiting.clone()),
                stop: off("Stop loop", waiting),
                can_clear_finished: false,
                confirm_stop: None,
                busy: false,
                can_add: false,
            };
        };
        let queued = queued_ids(queue);
        let cards: Vec<LoopCardView> = (0..queue.entries.len())
            .map(|i| card(queue, i, &queued))
            .collect();
        let segments: Vec<LoopSegmentView> = queue
            .entries
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let state = card_state(item.entry.state);
                let progress = match state {
                    LoopCardState::Done => 1.0,
                    LoopCardState::Running => fraction(item.tasks_done, item.tasks_total),
                    _ => 0.0,
                };
                LoopSegmentView {
                    plan_id: item.entry.plan_id.to_string(),
                    weight: item.tasks_total.max(1),
                    progress,
                    state,
                    label: format!(
                        "Plan {}: {} of {} tasks done",
                        i + 1,
                        item.tasks_done,
                        item.tasks_total
                    ),
                }
            })
            .collect();
        let plan_count = queue.entries.len() as u32;
        let task_count: u32 = queue.entries.iter().map(|i| i.tasks_total).sum();
        let tasks_done: u32 = queue.entries.iter().map(|i| i.tasks_done).sum();
        let phase = match queue.state {
            LoopQueueState::Idle => LoopPhase::Building,
            LoopQueueState::Running => LoopPhase::Running,
            LoopQueueState::Pausing => LoopPhase::Pausing,
            LoopQueueState::Paused => LoopPhase::Paused,
            LoopQueueState::Stopped => LoopPhase::Stopped,
        };
        let (status_label, tone) = match phase {
            LoopPhase::Building => (None, Tone::Neutral),
            LoopPhase::Running => (Some("Running"), Tone::Active),
            LoopPhase::Pausing => (Some("Pausing"), Tone::Warning),
            LoopPhase::Paused => (Some("Paused"), Tone::Warning),
            LoopPhase::Stopped => (Some("Stopped"), Tone::Danger),
        };
        let current = queue
            .running()
            .and_then(|r| number_of(queue, r.entry.plan_id))
            .or_else(|| {
                queue
                    .next_queued()
                    .and_then(|n| number_of(queue, n.entry.plan_id))
            });
        let summary =
            if phase == LoopPhase::Building || current.is_none() && phase != LoopPhase::Stopped {
                format!(
                    "{} · {}",
                    plural(plan_count, "plan", "plans"),
                    plural(task_count, "task", "tasks")
                )
            } else {
                format!(
                    "Plan {} of {plan_count} · {tasks_done} of {task_count} tasks done",
                    current.unwrap_or(plan_count)
                )
            };
        let working = queue.state.is_active();
        let paused_like = matches!(
            queue.state,
            LoopQueueState::Paused | LoopQueueState::Stopped
        );
        let start_label = match queue.state {
            LoopQueueState::Pausing => "Keep going",
            _ if paused_like => "Resume loop",
            _ => "Start loop",
        };
        let pause_block = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            match queue.state {
                LoopQueueState::Running => None,
                LoopQueueState::Pausing => Some("The loop will pause after this plan.".to_owned()),
                _ => Some("The loop isn't running.".to_owned()),
            }
        };
        let start_block = if queue.state == LoopQueueState::Running {
            Some("The loop is already running.".to_owned())
        } else {
            self.start_block()
        };
        LoopQueuePanelView {
            loaded: true,
            phase,
            status_label: status_label.map(str::to_owned),
            tone,
            summary,
            plan_count,
            task_count,
            tasks_done,
            segments,
            base_label: "main".to_owned(),
            drop_label: if plan_count == 0 {
                "Drop a plan to start the queue".to_owned()
            } else {
                format!("Drop a plan to run it after {plan_count}")
            },
            empty_hint: (plan_count == 0).then(|| {
                "or choose Add to loop queue from a plan's menu".to_owned()
            }),
            settings: self.settings_view(queue),
            start: off(start_label, start_block),
            pause: off("Pause after this plan", pause_block),
            stop: off("Stop loop", self.stop_block()),
            can_clear_finished: !working && queue.entries.iter().any(|i| i.entry.state.is_finished()),
            confirm_stop: self.confirming_stop.then(|| LoopStopConfirmView {
                heading: "Stop the loop?".to_owned(),
                message: "The plan that is running is cancelled now and the plans after it stay queued. Work already pushed is kept.".to_owned(),
                confirm_label: "Stop loop".to_owned(),
                cancel_label: "Keep running".to_owned(),
            }),
            busy: self.writing > 0,
            can_add: self.online,
            cards,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{LoopQueueSettings, UnixMillis, WorkStatus};
    use ot_client::{Change, EntityChanged};

    use super::*;
    use crate::app::{App, AppConfig, ConnectionEvent, Event as AppEvent};
    use crate::client::{AppClient, FailureKind};
    use crate::memory::MemoryDaemon;
    use crate::testing::{plan, task};

    fn item(
        plan_id: PlanId,
        title: &str,
        state: QueueEntryState,
        done: u32,
        total: u32,
        stacks_on: Option<PlanId>,
    ) -> LoopQueueItem {
        LoopQueueItem {
            entry: ot_client::domain::QueueEntry {
                plan_id,
                position: 1,
                state,
                run_id: None,
                branch: None,
                base_branch: None,
                base_plan_id: None,
                pr_number: None,
                pr_url: None,
                failure_reason: None,
                interrupted_at: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                started_at: None,
                finished_at: None,
            },
            title: title.to_owned(),
            category: "feature".to_owned(),
            plan_status: WorkStatus::Pending,
            tasks_done: done,
            tasks_total: total,
            repository_id: None,
            run_status: None,
            stacks_on,
        }
    }

    fn queue(state: LoopQueueState, entries: Vec<LoopQueueItem>) -> LoopQueue {
        LoopQueue {
            state,
            settings: LoopQueueSettings::default(),
            stop_requested_at: None,
            updated_at: UnixMillis(1),
            entries,
        }
    }

    fn model(queue: LoopQueue) -> LoopModel {
        let mut model = LoopModel::default();
        model.set_online(true);
        model.update(Event::Refresh);
        model.update(Event::Loaded {
            generation: 1,
            queue,
        });
        model
    }

    fn ids(n: usize) -> Vec<PlanId> {
        (0..n).map(|_| PlanId::new_v7()).collect()
    }

    #[test]
    fn moving_computes_the_whole_queued_list() {
        let p = ids(3);
        assert_eq!(move_by(&p, p[0], 1), Some(vec![p[1], p[0], p[2]]));
        assert_eq!(move_by(&p, p[2], -1), Some(vec![p[0], p[2], p[1]]));
        assert_eq!(move_by(&p, p[0], -1), None);
        assert_eq!(move_by(&p, p[2], 1), None);
        assert_eq!(
            move_before(&p, p[2], Some(p[0])),
            Some(vec![p[2], p[0], p[1]])
        );
        assert_eq!(move_before(&p, p[0], None), Some(vec![p[1], p[2], p[0]]));
        assert_eq!(move_before(&p, p[0], Some(p[1])), None, "already there");
        assert_eq!(move_before(&p, p[0], Some(p[0])), None);
        assert_eq!(move_before(&p, p[0], Some(PlanId::new_v7())), None);
    }

    #[test]
    fn before_the_loop_starts_the_panel_totals_and_numbers_the_stack() {
        let p = ids(3);
        let q = queue(
            LoopQueueState::Idle,
            vec![
                item(p[0], "One", QueueEntryState::Queued, 0, 3, None),
                item(p[1], "Two", QueueEntryState::Queued, 0, 5, Some(p[0])),
                item(p[2], "Three", QueueEntryState::Queued, 0, 4, Some(p[1])),
            ],
        );
        let panel = model(q).panel();
        assert_eq!(panel.phase, LoopPhase::Building);
        assert_eq!(panel.status_label, None);
        assert_eq!(panel.summary, "3 plans · 12 tasks");
        let notes: Vec<_> = panel.cards.iter().map(|c| c.stack_note.as_str()).collect();
        assert_eq!(notes, ["from main", "stacks on 1", "stacks on 2"]);
        assert_eq!(panel.cards[0].status, "feature · 3 tasks");
        let weights: Vec<_> = panel.segments.iter().map(|s| s.weight).collect();
        assert_eq!(weights, [3, 5, 4]);
        assert!(panel.start.enabled);
        assert!(!panel.stop.enabled && !panel.pause.enabled);
        assert!(panel.settings.editable || !panel.settings.disabled_reason.is_none());
        assert!(!panel.cards[0].can_move_up && panel.cards[0].can_move_down);
        assert!(panel.cards[1].can_move_up && panel.cards[1].can_move_down);
        assert!(!panel.cards[2].can_move_down);
    }

    #[test]
    fn an_empty_queue_cannot_start() {
        let panel = model(queue(LoopQueueState::Idle, Vec::new())).panel();
        assert!(!panel.start.enabled);
        assert_eq!(
            panel.start.reason.as_deref(),
            Some("Add a plan to the queue first.")
        );
        assert!(panel.empty_hint.is_some());
    }

    /// An entry from before runs kept their PR address at settle has a number and no URL: the
    /// card still names its draft PR, unlinked.
    #[test]
    fn a_done_entry_with_a_number_and_no_address_names_its_pr_unlinked() {
        let p = ids(1);
        let mut done = item(p[0], "One", QueueEntryState::Done, 2, 2, None);
        done.entry.pr_number = Some(4);
        let panel = model(queue(LoopQueueState::Idle, vec![done])).panel();
        assert_eq!(panel.cards[0].pr_label.as_deref(), Some("Draft PR #4"));
        assert_eq!(panel.cards[0].pr_url, None);

        let none = item(p[0], "One", QueueEntryState::Done, 2, 2, None);
        let panel = model(queue(LoopQueueState::Idle, vec![none])).panel();
        assert_eq!(panel.cards[0].pr_label, None);
    }

    #[test]
    fn mid_run_the_panel_shows_progress_links_and_the_running_position() {
        let p = ids(3);
        let mut done = item(p[0], "One", QueueEntryState::Done, 5, 5, None);
        done.entry.pr_url = Some("https://example.com/pr/9".to_owned());
        done.entry.pr_number = Some(9);
        let running = item(p[1], "Two", QueueEntryState::Running, 1, 5, Some(p[0]));
        let queued = item(p[2], "Three", QueueEntryState::Queued, 0, 4, Some(p[1]));
        let panel = model(queue(LoopQueueState::Running, vec![done, running, queued])).panel();
        assert_eq!(panel.status_label.as_deref(), Some("Running"));
        assert_eq!(panel.summary, "Plan 2 of 3 · 6 of 14 tasks done");
        assert_eq!(panel.cards[0].pr_label.as_deref(), Some("Draft PR #9"));
        assert_eq!(
            panel.cards[0].pr_url.as_deref(),
            Some("https://example.com/pr/9")
        );
        assert_eq!(panel.cards[0].status, "Done · 5 of 5 tasks");
        assert_eq!(panel.cards[1].status, "Running · task 2 of 5");
        assert_eq!(panel.cards[1].progress, Some(0.2));
        assert_eq!(panel.cards[1].stack_note, "stacked on 1");
        assert_eq!(panel.cards[2].stack_note, "stacks on 2");
        assert!(!panel.cards[1].reorderable && panel.cards[2].reorderable);
        assert!(panel.cards[2].can_remove && !panel.cards[0].can_remove);
        assert_eq!(panel.segments[0].progress, 1.0);
        assert_eq!(panel.segments[1].progress, 0.2);
        assert!(panel.pause.enabled && panel.stop.enabled && !panel.start.enabled);
        assert!(!panel.settings.editable);
        assert_eq!(
            panel.settings.keep_awake.as_deref(),
            Some("Keeps this Mac awake until the loop ends")
        );
        assert_eq!(
            panel.settings.summary[0],
            "Stacking on · stops if a plan fails"
        );
    }

    #[test]
    fn a_plan_dropped_on_a_card_joins_then_moves_before_that_card() {
        let p = ids(4);
        let before = |entries: Vec<LoopQueueItem>| queue(LoopQueueState::Idle, entries);
        let mut m = model(before(vec![
            item(p[0], "A", QueueEntryState::Queued, 0, 2, None),
            item(p[1], "B", QueueEntryState::Queued, 0, 2, None),
        ]));
        let effects = m.update(Event::Input(LoopQueueInput::AddBefore {
            plan_id: p[2].to_string(),
            before: p[1].to_string(),
        }));
        let add = LoopQueueWrite::Add(vec![p[2]]);
        assert_eq!(effects, [Effect::WriteLoopQueue { write: add.clone() }]);
        // The daemon appends it; the panel then places it before the card it was dropped on.
        let appended = before(vec![
            item(p[0], "A", QueueEntryState::Queued, 0, 2, None),
            item(p[1], "B", QueueEntryState::Queued, 0, 2, None),
            item(p[2], "C", QueueEntryState::Queued, 0, 2, None),
        ]);
        let effects = m.update(Event::Written {
            write: add,
            outcome: Ok(appended.clone()),
        });
        assert_eq!(
            effects,
            [Effect::WriteLoopQueue {
                write: LoopQueueWrite::Reorder(vec![p[0], p[2], p[1]])
            }]
        );
        // Placing happens once: a later add of another plan does not reorder.
        let add = LoopQueueWrite::Add(vec![p[3]]);
        assert!(
            m.update(Event::Written {
                write: add,
                outcome: Ok(appended),
            })
            .is_empty()
        );
        // A plan already in the queue, or a card that is not queued, sends nothing.
        assert!(
            m.update(Event::Input(LoopQueueInput::AddBefore {
                plan_id: p[0].to_string(),
                before: p[1].to_string(),
            }))
            .is_empty()
        );
        assert!(
            m.update(Event::Input(LoopQueueInput::AddBefore {
                plan_id: p[3].to_string(),
                before: p[3].to_string(),
            }))
            .is_empty()
        );
    }

    #[test]
    fn a_dropped_plan_stays_last_when_its_card_left_and_a_failed_add_forgets_it() {
        let p = ids(4);
        let mut m = model(queue(
            LoopQueueState::Running,
            vec![
                item(p[0], "A", QueueEntryState::Queued, 0, 2, None),
                item(p[1], "B", QueueEntryState::Queued, 0, 2, None),
            ],
        ));
        m.update(Event::Input(LoopQueueInput::AddBefore {
            plan_id: p[2].to_string(),
            before: p[0].to_string(),
        }));
        // The card started before the add landed: nothing to place it before.
        let started = queue(
            LoopQueueState::Running,
            vec![
                item(p[0], "A", QueueEntryState::Running, 0, 2, None),
                item(p[1], "B", QueueEntryState::Queued, 0, 2, None),
                item(p[2], "C", QueueEntryState::Queued, 0, 2, None),
            ],
        );
        assert!(
            m.update(Event::Written {
                write: LoopQueueWrite::Add(vec![p[2]]),
                outcome: Ok(started.clone()),
            })
            .is_empty()
        );
        // A refused add drops the placing, so a later add of the same plan only appends.
        let sent = m.update(Event::Input(LoopQueueInput::AddBefore {
            plan_id: p[3].to_string(),
            before: p[1].to_string(),
        }));
        assert_eq!(sent.len(), 1);
        m.update(Event::Written {
            write: LoopQueueWrite::Add(vec![p[3]]),
            outcome: Err(ClientFailure {
                kind: FailureKind::Conflict,
                message: "already queued".to_owned(),
                field: None,
                conflict: None,
            }),
        });
        let mut appended = started;
        appended
            .entries
            .push(item(p[3], "D", QueueEntryState::Queued, 0, 2, None));
        assert!(
            m.update(Event::Written {
                write: LoopQueueWrite::Add(vec![p[3]]),
                outcome: Ok(appended),
            })
            .is_empty()
        );
    }

    #[test]
    fn reordering_sends_every_queued_entry_and_leaves_the_running_one_out() {
        let p = ids(4);
        let q = queue(
            LoopQueueState::Running,
            vec![
                item(p[0], "Run", QueueEntryState::Running, 0, 2, None),
                item(p[1], "A", QueueEntryState::Queued, 0, 2, None),
                item(p[2], "B", QueueEntryState::Queued, 0, 2, None),
                item(p[3], "C", QueueEntryState::Queued, 0, 2, None),
            ],
        );
        let mut m = model(q);
        let effects = m.update(Event::Input(LoopQueueInput::MoveUp {
            plan_id: p[3].to_string(),
        }));
        assert_eq!(
            effects,
            [Effect::WriteLoopQueue {
                write: LoopQueueWrite::Reorder(vec![p[1], p[3], p[2]])
            }]
        );
        // The first queued card cannot go above the running one; a running card cannot move.
        assert!(
            m.update(Event::Input(LoopQueueInput::MoveUp {
                plan_id: p[1].to_string()
            }))
            .is_empty()
        );
        assert!(
            m.update(Event::Input(LoopQueueInput::MoveDown {
                plan_id: p[0].to_string()
            }))
            .is_empty()
        );
        let drop = m.update(Event::Input(LoopQueueInput::Move {
            plan_id: p[1].to_string(),
            before: None,
        }));
        assert_eq!(
            drop,
            [Effect::WriteLoopQueue {
                write: LoopQueueWrite::Reorder(vec![p[2], p[3], p[1]])
            }]
        );
        assert!(
            m.update(Event::Input(LoopQueueInput::Remove {
                plan_id: p[0].to_string()
            }))
            .is_empty(),
            "a running plan cannot be removed"
        );
    }

    #[test]
    fn stop_asks_first_and_only_the_confirmation_writes() {
        let p = ids(1);
        let mut m = model(queue(
            LoopQueueState::Running,
            vec![item(p[0], "Run", QueueEntryState::Running, 0, 2, None)],
        ));
        assert!(
            m.update(Event::Input(LoopQueueInput::RequestStop))
                .is_empty()
        );
        let panel = m.panel();
        assert!(panel.confirm_stop.is_some());
        assert!(
            m.update(Event::Input(LoopQueueInput::CancelStop))
                .is_empty()
        );
        assert!(m.panel().confirm_stop.is_none());
        assert!(
            m.update(Event::Input(LoopQueueInput::ConfirmStop))
                .is_empty(),
            "a confirmation nobody asked for does nothing"
        );
        m.update(Event::Input(LoopQueueInput::RequestStop));
        assert_eq!(
            m.update(Event::Input(LoopQueueInput::ConfirmStop)),
            [Effect::WriteLoopQueue {
                write: LoopQueueWrite::Stop
            }]
        );
    }

    #[test]
    fn settings_change_only_while_the_loop_is_not_working() {
        let p = ids(1);
        let mut m = model(queue(
            LoopQueueState::Idle,
            vec![item(p[0], "A", QueueEntryState::Queued, 0, 2, None)],
        ));
        let effects = m.update(Event::Input(LoopQueueInput::SetSkipOnFailure {
            skip: true,
        }));
        assert_eq!(
            effects,
            [Effect::WriteLoopQueue {
                write: LoopQueueWrite::Settings(LoopQueueSettingsPatch {
                    on_failure: Some(OnFailure::Skip),
                    ..LoopQueueSettingsPatch::default()
                })
            }]
        );
        let mut running = model(queue(
            LoopQueueState::Running,
            vec![item(p[0], "A", QueueEntryState::Running, 0, 2, None)],
        ));
        assert!(
            running
                .update(Event::Input(LoopQueueInput::SetStack { stack: false }))
                .is_empty()
        );
    }

    #[test]
    fn reads_fold_and_the_queue_reloads_while_working() {
        let p = ids(1);
        let mut m = model(queue(
            LoopQueueState::Running,
            vec![item(p[0], "A", QueueEntryState::Running, 0, 2, None)],
        ));
        assert_eq!(
            m.update(Event::RunMoved),
            [Effect::LoadLoopQueue { generation: 2 }]
        );
        assert!(
            m.update(Event::RunMoved).is_empty(),
            "folded into one follow-up"
        );
        let again = m.update(Event::Loaded {
            generation: 2,
            queue: queue(
                LoopQueueState::Running,
                vec![item(p[0], "A", QueueEntryState::Running, 1, 2, None)],
            ),
        });
        assert_eq!(again, [Effect::LoadLoopQueue { generation: 3 }]);
        // Idle: tasks moving do not read the queue.
        let mut idle = model(queue(LoopQueueState::Idle, Vec::new()));
        assert!(idle.update(Event::RunMoved).is_empty());
    }

    #[test]
    fn a_change_from_another_client_reloads_the_queue() {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(AppEvent::Connection(ConnectionEvent::Connected));
        let effects = app.update(AppEvent::EntityChanged(EntityChanged {
            event_id: 3,
            change: Change::LoopQueueChanged,
            at: UnixMillis(1),
        }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadLoopQueue { .. }))
        );
    }

    #[test]
    fn plan_rows_show_their_place_in_the_queue() {
        let a = plan("Queued plan", WorkStatus::Pending, 1);
        let b = plan("Free plan", WorkStatus::Pending, 2);
        let a_id = a.id;
        let model = model(queue(
            LoopQueueState::Idle,
            vec![
                item(PlanId::new_v7(), "x", QueueEntryState::Queued, 0, 1, None),
                item(a_id, "Queued plan", QueueEntryState::Queued, 0, 1, None),
            ],
        ));
        let snap = |p: ot_client::domain::Plan| crate::plans::PlanSnapshot {
            plan: p,
            tasks: Vec::new(),
            task_titles: Vec::new(),
            latest_run: None,
        };
        let catalog = crate::catalog::Catalog::default();
        let mut rows = vec![
            crate::plans::plan_row(&snap(a), &catalog),
            crate::plans::plan_row(&snap(b), &catalog),
        ];
        for row in &mut rows {
            model.mark(row);
        }
        assert_eq!(rows[0].state.note, "In loop queue · 2");
        assert_eq!(rows[0].loop_queue_number, Some(2));
        assert!(!rows[0].can_queue);
        assert_eq!(rows[1].loop_queue_number, None);
        assert!(rows[1].can_queue);
    }

    #[tokio::test]
    async fn the_memory_daemon_orders_refuses_and_runs_the_queue() {
        let daemon = MemoryDaemon::empty();
        let mut plans = Vec::new();
        for n in 0..3 {
            let p = plan(&format!("Plan {n}"), WorkStatus::Pending, n);
            let t = task(p.id, 1, WorkStatus::Pending);
            plans.push(p.id);
            daemon.insert_plan(p, vec![t]);
        }
        daemon.loop_queue_add(plans.clone()).await.expect("added");
        let again = daemon.loop_queue_add(vec![plans[0]]).await;
        assert!(again.is_err_and(|f| f.kind == FailureKind::Conflict));
        let reordered = daemon
            .loop_queue_reorder(vec![plans[2], plans[0], plans[1]])
            .await
            .expect("reordered");
        let order: Vec<_> = reordered.entries.iter().map(|i| i.entry.plan_id).collect();
        assert_eq!(order, [plans[2], plans[0], plans[1]]);
        assert!(daemon.loop_queue_reorder(vec![plans[0]]).await.is_err());
        let started = daemon.loop_queue_start().await.expect("started");
        assert_eq!(started.state, LoopQueueState::Running);
        assert_eq!(started.entries[0].entry.state, QueueEntryState::Running);
        let moved = daemon.loop_queue_remove(plans[2]).await;
        assert!(moved.is_err(), "a running plan cannot be removed");
        let settled = daemon
            .settle_loop_entry(plans[2], QueueEntryState::Done, Some((7, "https://x/7")))
            .expect("settled");
        assert_eq!(settled.entries[1].entry.state, QueueEntryState::Running);
        let stopped = daemon.loop_queue_stop().await.expect("stopped");
        assert_eq!(stopped.state, LoopQueueState::Stopped);
        assert!(daemon.loop_queue_pause().await.is_err());
        let _ = AppClient::loop_queue_get(&daemon).await.expect("read");
    }
}
