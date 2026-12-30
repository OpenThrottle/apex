//! Plan detail: the plan's fields, its tasks in order, its runs, and the intents to start a run and
//! cancel the active one.

use ot_client::domain::{
    AgentStatus, AgentsOff, DriverCapabilities, Plan, PlanId, PlanIssueLink, PlanRun, ProjectId,
    RepositoryId, RunStatus, Task, TaskId, WorkStatus, requirement_text,
};
use ot_client::{Conflict, ResolvedItem, ResolvedKind};
use ot_markdown::Document;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::agents::{self, DriverChoiceView};
use crate::app::Intent;
use crate::badge::ProjectRefView;
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{
    OFFLINE_REASON, Tone, conflict_message, progress, run_label, task_label, work_label,
};
use crate::composer::ChoiceView;
use crate::effect::Effect;
use crate::plan_context::{self, PlanContextModel, PlanContextView};
use crate::plan_layout::{self, PlanTab, RunBannerView, SegmentView};
use crate::plan_rail::plan_task_rail;
use crate::projects::RepositoryChoiceView;
use crate::route_toolbar::{RouteToolbarView, UnderlineTabView};
use crate::run_config::{self, RunSettings};
use crate::toasts::{RetryTarget, Toast};

/// What the offline cache keeps of a plan's detail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetailSnapshot {
    pub plan: Plan,
    pub tasks: Vec<Task>,
    pub runs: Vec<PlanRun>,
}

/// How far a plan's detail has got loading, for a start asked for before it arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoadState {
    Loading,
    Failed,
    Ready,
}

/// What can happen to the detail screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Refresh,
    Loaded {
        plan_id: PlanId,
        /// `None`: the plan no longer exists.
        plan: Option<Plan>,
        tasks: Vec<Task>,
        runs: Vec<PlanRun>,
    },
    LoadFailed {
        plan_id: PlanId,
        failure: ClientFailure,
    },
    /// The descriptions' references, resolved (`Effect::ResolveItems`).
    ItemsResolved {
        plan_id: PlanId,
        items: Vec<ResolvedItem>,
    },
    /// Resolving failed; the references stay text until the next load.
    ResolveFailed {
        plan_id: PlanId,
    },
    /// The plan's linked issues (`plan.issueLinks`), read with the plan.
    IssueLinksLoaded {
        plan_id: PlanId,
        links: Vec<PlanIssueLink>,
    },
    TaskStatus {
        plan_id: PlanId,
        task_id: TaskId,
        status: WorkStatus,
    },
    /// The user asked to run the plan.
    StartTapped,
    RunStarted {
        run: PlanRun,
    },
    StartFailed {
        failure: ClientFailure,
    },
    /// The user asked to stop the active run.
    CancelTapped,
    CancelRequested {
        run: PlanRun,
    },
    CancelFailed {
        failure: ClientFailure,
    },
    /// The user opened the project picker.
    ChangeProjectTapped,
    /// A project was chosen in the picker (`None`: no project).
    ProjectPicked(Option<ProjectId>),
    /// A repository was chosen in the picker (`None`: none).
    RepositoryPicked(Option<RepositoryId>),
    /// The picker was saved: the project and repository go out in one `plan.update`.
    SaveProjectTapped,
    CancelProjectEdit,
    /// The plan as the daemon has it after the update.
    PlanUpdated {
        plan: Plan,
    },
    PlanUpdateFailed {
        failure: ClientFailure,
    },
    /// The agent CLIs and the drivers' capabilities arrived (the run configuration's options).
    AgentsLoaded {
        agents: Vec<AgentStatus>,
        capabilities: Vec<DriverCapabilities>,
    },
    /// The run configuration's driver picker: models and efforts that the new driver does not
    /// offer are dropped.
    RunDriverPicked(String),
    /// A model for every task of the plan; `None` is automatic (the routing by task category).
    RunModelPicked(Option<String>),
    /// An effort for every task; `None` is the driver's own.
    RunEffortPicked(Option<String>),
    /// Whether the run waits for a review of each task.
    RunReviewPicked(bool),
    /// The project context the plan's prompts get.
    Context {
        plan_id: PlanId,
        event: plan_context::Event,
    },
    /// A tab of the detail was picked.
    TabPicked(PlanTab),
}

/// Why the daemon refused to start a run, shown inline where the user pressed start, with the
/// way out: the plan has nowhere to run (`runTargetNone`) or could run in several repositories
/// (`runTargetAmbiguous`). No run was made, so the plan's history stays as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartProblemView {
    pub title: String,
    /// The daemon's reason in plain words; the ambiguous case names the candidates.
    pub message: String,
    pub tone: Tone,
    /// The button that fixes it: opens the project and repository picker
    /// (`Intent::ChangePlanProject`).
    pub action_label: String,
}

/// The chip in a queued plan's header: where it waits, opening the loop or chain that holds it
/// (`Intent::Loops { SelectStack }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueChipView {
    /// "Waiting for a slot · 3rd in line", "Queued · 3rd in <loop>".
    pub label: String,
    /// The stack it opens: `loop:<id>` or `chain:<id>`.
    pub stack_id: Option<String>,
}

/// The plan's run configuration: which agent runs it, on which model and effort.
#[derive(Clone, Debug, PartialEq)]
pub struct RunConfigView {
    /// The options have loaded (until then nothing can be picked).
    pub loaded: bool,
    pub driver_id: String,
    /// Each registered driver; an unusable one is disabled with its fix.
    pub drivers: Vec<DriverChoiceView>,
    /// "Automatic" (empty id), then the chosen driver's models.
    pub models: Vec<ChoiceView>,
    /// "Automatic" (empty id), then the chosen driver's efforts.
    pub efforts: Vec<ChoiceView>,
    /// The run waits after each task until its work is approved.
    pub review_each_task: bool,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub saving: bool,
    /// The chosen driver cannot run, with the fix (also why starting is disabled).
    pub driver_warning: Option<String>,
}

/// One project in the picker.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectChoiceView {
    pub project: ProjectRefView,
    /// Pinned projects come first, in a group of their own.
    pub pinned: bool,
    pub selected: bool,
}

/// The project picker, open: the project, then the repository among the project's.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanProjectEditView {
    /// By name.
    pub projects: Vec<ProjectChoiceView>,
    /// "No project" is the choice.
    pub no_project_selected: bool,
    /// The selected project's active repositories; with no project, every active repository.
    pub repositories: Vec<RepositoryChoiceView>,
    pub selected_repository_id: Option<String>,
    /// Said under the repository picker, e.g. when the project has none to pick.
    pub repository_hint: Option<String>,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub saving: bool,
}

/// The picker's draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProjectEdit {
    project: Option<ProjectId>,
    repository: Option<RepositoryId>,
    saving: bool,
}

/// One task of the plan, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskDetailRowView {
    pub id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    /// The description as written, for copying and editing.
    pub description: Option<String>,
    /// The description as plain text, without its Markdown, for a clamped preview in the row.
    /// The task detail screen renders it in full (`TaskDetailView::description_doc`).
    pub description_excerpt: Option<String>,
    pub category: Option<String>,
    /// Concurrency layer, when the plan has one.
    pub wave: Option<i64>,
    pub requirements: Vec<String>,
}

/// One task in the Tasks tab, ready to draw. Open it with `Intent::OpenTask`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanTaskRowView {
    pub id: String,
    /// 1-based, in run order.
    pub number: u32,
    pub title: String,
    /// One line of the description, without its Markdown.
    pub excerpt: Option<String>,
    pub category: Option<String>,
    /// "Done", "Stalled", "Pending", ...
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    /// In progress in a run that lost contact.
    pub stalled: bool,
}

/// A wave of tasks under its header; a plan with no waves has one group with no header.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskGroupView {
    /// "Wave 3".
    pub header: Option<String>,
    /// "2 of 5 done", "Waits on wave 2".
    pub note: Option<String>,
    pub rows: Vec<PlanTaskRowView>,
}

/// What a resolved reference names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceKind {
    Plan,
    Task,
}

/// A plan or task id in a description that names a known item, ready to draw as a link. A
/// reference not listed here draws as the text it was written as. Open it with
/// `Intent::OpenReference`.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceView {
    /// The id in lower case, as `Inline::Reference::id` carries it.
    pub id: String,
    pub kind: ReferenceKind,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    /// The plan itself, or the task's plan.
    pub plan_id: String,
}

/// One run of the plan, ready to draw. Open it with `Intent::OpenRun`.
#[derive(Clone, Debug, PartialEq)]
pub struct RunRowView {
    pub id: String,
    pub status_label: String,
    pub tone: Tone,
    pub is_active: bool,
    pub driver: String,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub pr_number: Option<i64>,
    /// Why it ended the way it did (a failure's cause).
    pub settled_reason: Option<String>,
    pub created_at_ms: i64,
    pub settled_at_ms: Option<i64>,
}

/// An issue the plan is linked to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanIssueView {
    /// "#42 Fix the login", "ENG-42 Fix the login".
    pub label: String,
    /// The issue's page on its tracker.
    pub url: String,
    /// Sends `OpenLinkedIssue`: the issue in the Issues screen.
    pub intent: Intent,
}

/// The plan detail screen, ready to draw.
///
/// The main column draws the title, status, description, tasks and runs. The inspector (OT plan
/// 2472466d) draws the details (`author`, `category`, `assignee`, `project` with its picker,
/// `repository`, `created_at_ms`, `updated_at_ms`) and `run_config`, beside the main column when
/// the window is wide and as a sheet when it is narrow.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanDetailView {
    pub plan_id: String,
    pub title: String,
    pub status_label: String,
    pub tone: Tone,
    /// The description as written, for copying and editing.
    pub description: Option<String>,
    /// The description parsed as Markdown, for display. `None` when there is nothing to show.
    pub description_doc: Option<Document>,
    /// The references in the plan's and its tasks' descriptions that name a plan or a task.
    pub references: Vec<ReferenceView>,
    /// The issues the plan is linked to, the oldest link first.
    pub issues: Vec<PlanIssueView>,
    pub summary: Option<String>,
    pub author: String,
    pub category: String,
    pub assignee: Option<String>,
    /// The repository runs use, by name (the id, until the repository is known).
    pub repository: Option<String>,
    pub repository_id: Option<String>,
    pub project: Option<ProjectRefView>,
    pub can_change_project: bool,
    pub change_project_disabled_reason: Option<String>,
    /// The picker, while it is open (`Intent::ChangePlanProject`).
    pub project_edit: Option<PlanProjectEditView>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// e.g. "3 of 7 tasks done".
    pub subtitle: String,
    /// 0.0 to 1.0.
    pub progress: f32,
    /// In run order.
    pub tasks: Vec<TaskDetailRowView>,
    /// Newest first.
    pub runs: Vec<RunRowView>,
    /// The run that has not settled, when there is one.
    pub active_run_id: Option<String>,
    /// Driver, model and effort of the plan's runs.
    pub run_config: RunConfigView,
    pub can_start_run: bool,
    /// Why starting is disabled; set whenever `can_start_run` is false.
    pub start_disabled_reason: Option<String>,
    /// The daemon refused the last start because the plan has no repository to run in, or
    /// several; cleared when the plan's project or repository changes, or on the next start.
    pub start_problem: Option<StartProblemView>,
    pub can_cancel_run: bool,
    /// Why cancelling is disabled; set whenever `can_cancel_run` is false.
    pub cancel_disabled_reason: Option<String>,
    pub loading: bool,
    /// From the offline cache, or the daemon is unreachable.
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// Whether the inspector is shown (`Intent::ToggleInspector`); the app sets it.
    pub inspector_open: bool,
    /// The plan chat dock at the foot of the main column; the app sets it.
    pub dock: crate::dock::DockView,
    /// The tab on show; it stays while a task is open and Back returns.
    pub tab: PlanTab,
    pub tabs: Vec<UnderlineTabView>,
    /// The header pill: the plan's status, or "Lost contact" while its newest run is stale.
    pub pill_label: String,
    pub pill_tone: Tone,
    /// Where the plan waits, while it is queued past the slots or in a chain; set by the app from
    /// the plans list, which holds the queue place.
    pub queue_chip: Option<QueueChipView>,
    /// Category, author, repository and branch, for the line under the title.
    pub meta: Vec<String>,
    /// One per task, in run order.
    pub segments: Vec<SegmentView>,
    /// "2 of 9 tasks · wave 3 of 5".
    pub progress_label: String,
    /// The Tasks tab: tasks under their waves.
    pub task_groups: Vec<TaskGroupView>,
    /// Over the tasks: the newest run is live, or stopped responding.
    pub run_banner: Option<RunBannerView>,
    /// The newest run, for the inspector's card.
    pub latest_run: Option<RunRowView>,
    /// "Claude Code · Opus · medium": what the next run uses.
    pub run_summary: String,
    /// The context the plan's prompts get: its own items and its project's.
    pub context: Option<PlanContextView>,
}

#[derive(Debug)]
pub struct PlanDetailScreen {
    plan_id: PlanId,
    plan: Option<Plan>,
    tasks: Vec<Task>,
    runs: Vec<PlanRun>,
    /// Descriptions parsed once, when the plan or its tasks arrive, never in `view()`.
    plan_doc: Option<Document>,
    /// Parallel to `tasks`.
    task_docs: Vec<Option<ParsedDescription>>,
    /// The descriptions' references that name a plan or a task.
    resolved: Vec<ResolvedItem>,
    /// The ids last sent to `item.resolve`, so a reload with the same references asks nothing.
    asked: Vec<Uuid>,
    /// The issues the plan is linked to.
    issues: Vec<PlanIssueLink>,
    loading: bool,
    from_cache: bool,
    not_found: bool,
    starting: bool,
    /// The run-target conflict the last start was refused with.
    start_conflict: Option<Conflict>,
    cancelling: bool,
    online: bool,
    error: Option<String>,
    /// Projects and repositories, for names and the picker: the app keeps it current.
    catalog: Catalog,
    project_edit: Option<ProjectEdit>,
    /// The agent CLIs and what each driver offers, for the run configuration.
    agents: Vec<AgentStatus>,
    agents_off: AgentsOff,
    capabilities: Vec<DriverCapabilities>,
    agents_loaded: bool,
    /// The run configuration is being written.
    run_saving: bool,
    /// The tab on show. The screen outlives a task opened from it, so it is still there on Back.
    tab: PlanTab,
    context: PlanContextModel,
}

impl PlanDetailScreen {
    #[must_use]
    pub fn new(plan_id: PlanId) -> Self {
        Self {
            plan_id,
            plan: None,
            tasks: Vec::new(),
            runs: Vec::new(),
            plan_doc: None,
            task_docs: Vec::new(),
            resolved: Vec::new(),
            asked: Vec::new(),
            issues: Vec::new(),
            loading: false,
            from_cache: false,
            not_found: false,
            starting: false,
            start_conflict: None,
            cancelling: false,
            online: false,
            error: None,
            catalog: Catalog::default(),
            project_edit: None,
            agents: Vec::new(),
            agents_off: AgentsOff::default(),
            capabilities: Vec::new(),
            agents_loaded: false,
            run_saving: false,
            tab: PlanTab::default(),
            context: PlanContextModel::new(plan_id),
        }
    }

    /// The tab on show.
    pub(crate) const fn tab(&self) -> PlanTab {
        self.tab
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

    pub(crate) fn set_agents_off(&mut self, off: &AgentsOff) {
        self.agents_off = off.clone();
    }

    /// Why a run of this plan cannot start on `driver`: it is off for the plan's repository, or
    /// its CLI cannot run.
    fn driver_block(&self, driver: &str) -> Option<String> {
        agents::blocked_reason(
            &self.agents,
            &self.agents_off,
            self.current_repository().as_slice(),
            &self.capabilities,
            driver,
        )
    }

    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) {
        self.catalog = catalog.clone();
    }

    /// Whether the project and repository picker is open.
    #[must_use]
    pub(crate) const fn editing_project(&self) -> bool {
        self.project_edit.is_some()
    }

    #[must_use]
    pub const fn plan_id(&self) -> PlanId {
        self.plan_id
    }

    #[must_use]
    pub fn title(&self) -> &str {
        self.plan.as_ref().map_or("Plan", |p| p.title.as_str())
    }

    /// The plan, once loaded (or restored from the cache).
    pub(crate) const fn plan(&self) -> Option<&Plan> {
        self.plan.as_ref()
    }

    /// The plan's tasks, in run order.
    pub(crate) fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    pub(crate) const fn is_loading(&self) -> bool {
        self.loading
    }

    /// The daemon is unreachable, so what shows is saved data. A load in flight is not this:
    /// that is [`Self::is_loading`].
    pub(crate) const fn is_stale(&self) -> bool {
        !self.online
    }

    /// The daemon said the plan does not exist.
    pub(crate) const fn is_not_found(&self) -> bool {
        self.not_found
    }

    /// The last load or write failure, to show.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn restore(&mut self, snapshot: DetailSnapshot) {
        self.set_plan(snapshot.plan);
        self.set_tasks(snapshot.tasks);
        self.runs = snapshot.runs;
        self.from_cache = true;
    }

    fn set_plan(&mut self, plan: Plan) {
        // A new project or repository may give the plan somewhere to run: the refusal is old news.
        if self.plan.as_ref().is_some_and(|old| {
            old.project_id != plan.project_id || old.repository_id != plan.repository_id
        }) {
            self.start_conflict = None;
        }
        self.context.set_project(plan.project_id);
        self.plan_doc = description_doc(plan.description.as_deref());
        self.plan = Some(plan);
    }

    fn set_tasks(&mut self, tasks: Vec<Task>) {
        self.task_docs = tasks
            .iter()
            .map(|t| {
                description_doc(t.description.as_deref()).map(|doc| ParsedDescription {
                    excerpt: excerpt(&doc),
                    doc,
                })
            })
            .collect();
        self.tasks = tasks;
    }

    /// Every id the plan's and its tasks' descriptions reference, sorted, each once.
    fn reference_ids(&self) -> Vec<Uuid> {
        let docs = self
            .plan_doc
            .iter()
            .chain(self.task_docs.iter().flatten().map(|p| &p.doc));
        let mut ids: Vec<Uuid> = docs
            .flat_map(Document::reference_ids)
            .filter_map(|id| id.parse().ok())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Ask for the references to be resolved when they changed since the last ask.
    fn resolve_references(&mut self) -> Option<Effect> {
        let ids = self.reference_ids();
        if ids.is_empty() || ids == self.asked {
            return None;
        }
        self.asked.clone_from(&ids);
        Some(Effect::ResolveItems {
            plan_id: self.plan_id,
            ids,
        })
    }

    /// The resolved references, ready to draw.
    pub(crate) fn reference_views(&self) -> Vec<ReferenceView> {
        self.resolved
            .iter()
            .map(|item| {
                let (kind, title, status, plan_id) = match &item.kind {
                    ResolvedKind::Plan { title, status } => {
                        (ReferenceKind::Plan, title, *status, item.id.to_string())
                    }
                    ResolvedKind::Task {
                        plan_id,
                        title,
                        status,
                    } => (ReferenceKind::Task, title, *status, plan_id.to_string()),
                };
                ReferenceView {
                    id: item.id.to_string(),
                    kind,
                    title: title.clone(),
                    status_label: work_label(status).to_owned(),
                    tone: Tone::of_work(status),
                    plan_id,
                }
            })
            .collect()
    }

    /// Where a resolved reference leads: its plan, and the task when it is one. `None` for an
    /// id that is not one of this screen's resolved references.
    pub(crate) fn reference_target(&self, id: &str) -> Option<(PlanId, Option<TaskId>)> {
        let id: Uuid = id.parse().ok()?;
        let item = self.resolved.iter().find(|item| item.id == id)?;
        Some(match &item.kind {
            ResolvedKind::Plan { .. } => (PlanId::from(item.id), None),
            ResolvedKind::Task { plan_id, .. } => (*plan_id, Some(TaskId::from(item.id))),
        })
    }

    /// The parsed description of the task at `index` in run order.
    pub(crate) fn task_description_doc(&self, index: usize) -> Option<&Document> {
        self.task_docs.get(index)?.as_ref().map(|p| &p.doc)
    }

    pub(crate) fn snapshot(&self) -> Option<DetailSnapshot> {
        self.plan.clone().map(|plan| DetailSnapshot {
            plan,
            tasks: self.tasks.clone(),
            runs: self.runs.clone(),
        })
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        self.context.set_online(online);
        if !online {
            self.loading = false;
            self.starting = false;
            self.cancelling = false;
            self.run_saving = false;
            if let Some(edit) = &mut self.project_edit {
                edit.saving = false;
            }
        }
    }

    fn active_run(&self) -> Option<&PlanRun> {
        self.runs.iter().find(|r| !r.status.is_settled())
    }

    /// Whether Run plan can be judged: the plan and its runs are fresh from the
    /// daemon (not a cached copy), so a start would not repeat a run already going.
    pub(crate) fn load_state(&self) -> LoadState {
        if self.not_found || (self.error.is_some() && !self.loading) {
            LoadState::Failed
        } else if !self.online {
            // Offline, nothing will arrive: the start is refused with its reason.
            LoadState::Ready
        } else if self.loading || self.from_cache || self.plan.is_none() {
            LoadState::Loading
        } else {
            LoadState::Ready
        }
    }

    fn all_resolved(&self) -> bool {
        !self.tasks.is_empty() && self.tasks.iter().all(|t| t.status.is_resolved())
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        let plan_id = self.plan_id;
        match event {
            Event::Opened | Event::Refresh => {
                if self.online {
                    self.loading = true;
                    vec![Effect::LoadPlan { plan_id }, Effect::LoadAgents]
                } else {
                    Vec::new()
                }
            }
            Event::Loaded {
                plan_id: id,
                plan,
                tasks,
                runs,
            } if id == plan_id => {
                self.loading = false;
                self.from_cache = false;
                self.error = None;
                self.not_found = plan.is_none();
                if let Some(plan) = plan {
                    self.set_plan(plan);
                }
                self.set_tasks(tasks);
                self.runs = runs;
                let mut effects = vec![Effect::Persist];
                effects.extend(self.resolve_references());
                effects.extend(self.context.load());
                effects
            }
            Event::ItemsResolved { plan_id: id, items } if id == plan_id => {
                self.resolved = items;
                Vec::new()
            }
            Event::ResolveFailed { plan_id: id } if id == plan_id => {
                self.asked.clear();
                Vec::new()
            }
            Event::IssueLinksLoaded { plan_id: id, links } if id == plan_id => {
                self.issues = links;
                Vec::new()
            }
            Event::LoadFailed {
                plan_id: id,
                failure,
            } if id == plan_id => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::TaskStatus {
                plan_id: id,
                task_id,
                status,
            } if id == plan_id => {
                if let Some(task) = self.tasks.iter_mut().find(|t| t.id == task_id) {
                    task.status = status;
                }
                Vec::new()
            }
            Event::StartTapped => {
                if self.start_block().is_some() {
                    return Vec::new();
                }
                self.starting = true;
                self.start_conflict = None;
                vec![Effect::StartRun { plan_id }]
            }
            Event::RunStarted { run } if run.plan_id == plan_id => {
                self.starting = false;
                self.start_conflict = None;
                self.runs.retain(|r| r.id != run.id);
                self.runs.insert(0, run);
                Vec::new()
            }
            Event::StartFailed { failure } => {
                self.starting = false;
                // Nowhere to run is shown where start was pressed, with the fix; no toast.
                if let Some(conflict) = failure.conflict.as_deref().filter(|c| {
                    matches!(
                        c,
                        Conflict::RunTargetNone { .. } | Conflict::RunTargetAmbiguous { .. }
                    )
                }) {
                    self.start_conflict = Some(conflict.clone());
                    return Vec::new();
                }
                Toast::action_failed_retry(
                    "Could not start the run",
                    &failure,
                    Intent::StartRun,
                    RetryTarget::Plan(plan_id),
                )
            }
            Event::CancelTapped => {
                if self.cancel_block().is_some() {
                    return Vec::new();
                }
                let Some(run_id) = self.active_run().map(|r| r.id) else {
                    return Vec::new();
                };
                self.cancelling = true;
                vec![Effect::CancelRun { plan_id, run_id }]
            }
            Event::CancelRequested { run } if run.plan_id == plan_id => {
                self.cancelling = false;
                if let Some(slot) = self.runs.iter_mut().find(|r| r.id == run.id) {
                    *slot = run;
                }
                Vec::new()
            }
            Event::CancelFailed { failure } => {
                self.cancelling = false;
                Toast::action_failed_retry(
                    "Could not cancel the run",
                    &failure,
                    Intent::CancelRun,
                    RetryTarget::Plan(plan_id),
                )
            }
            Event::ChangeProjectTapped => {
                if self.project_block().is_none() {
                    self.project_edit = Some(ProjectEdit {
                        project: self.plan.as_ref().and_then(|p| p.project_id),
                        repository: self.current_repository(),
                        saving: false,
                    });
                }
                Vec::new()
            }
            Event::ProjectPicked(project) => {
                self.pick_project(project);
                Vec::new()
            }
            Event::RepositoryPicked(repository) => {
                let allowed = repository.is_none_or(|id| {
                    self.project_edit.is_some_and(|edit| {
                        self.repository_choices(edit.project)
                            .iter()
                            .any(|r| r.id == id)
                    })
                });
                if allowed && let Some(edit) = self.project_edit.as_mut().filter(|e| !e.saving) {
                    edit.repository = repository;
                }
                Vec::new()
            }
            Event::SaveProjectTapped => match (self.project_edit, self.save_block()) {
                (Some(edit), None) => {
                    if let Some(edit) = &mut self.project_edit {
                        edit.saving = true;
                    }
                    vec![Effect::UpdatePlanProject {
                        plan_id,
                        project_id: edit.project,
                        repository_id: edit.repository,
                    }]
                }
                _ => Vec::new(),
            },
            Event::CancelProjectEdit => {
                self.project_edit = None;
                Vec::new()
            }
            Event::PlanUpdated { plan } if plan.id == plan_id => {
                self.project_edit = None;
                self.run_saving = false;
                self.set_plan(plan);
                // The plans list and the project's counts follow.
                let mut effects = vec![Effect::Persist, Effect::ReloadPlans, Effect::LoadCatalog];
                if !self.context.loaded() {
                    effects.extend(self.context.load());
                }
                effects
            }
            Event::PlanUpdateFailed { failure } => {
                self.run_saving = false;
                // The project sheet stays open, so its save can be sent again as it was.
                let retry = self.project_edit.is_some();
                if let Some(edit) = &mut self.project_edit {
                    edit.saving = false;
                }
                if retry {
                    Toast::action_failed_retry(
                        "Could not update the plan",
                        &failure,
                        Intent::SavePlanProject,
                        RetryTarget::Plan(plan_id),
                    )
                } else {
                    Toast::action_failed("Could not update the plan", &failure)
                }
            }
            Event::AgentsLoaded {
                agents,
                capabilities,
            } => {
                self.set_agent_setup(&agents, &capabilities);
                Vec::new()
            }
            Event::RunDriverPicked(driver) => {
                let usable = self.driver_block(&driver).is_none();
                let caps = self.capabilities.iter().find(|c| c.id == driver);
                if self.run_config_block().is_some() || !usable || caps.is_none() {
                    return Vec::new();
                }
                let mut settings = self.run_settings();
                settings.driver = Some(driver);
                settings.fit_to(caps);
                self.save_run_settings(settings)
            }
            Event::RunModelPicked(model) => {
                let offered = model.as_ref().is_none_or(|id| {
                    self.driver_caps()
                        .is_some_and(|c| c.models.iter().any(|m| &m.id == id))
                });
                if self.run_config_block().is_some() || !offered {
                    return Vec::new();
                }
                let settings = RunSettings {
                    model,
                    ..self.run_settings()
                };
                self.save_run_settings(settings)
            }
            Event::RunEffortPicked(effort) => {
                let offered = effort
                    .as_ref()
                    .is_none_or(|e| self.driver_caps().is_some_and(|c| c.efforts.contains(e)));
                if self.run_config_block().is_some() || !offered {
                    return Vec::new();
                }
                let settings = RunSettings {
                    effort,
                    ..self.run_settings()
                };
                self.save_run_settings(settings)
            }
            Event::RunReviewPicked(review_each_task) => {
                if self.run_config_block().is_some() {
                    return Vec::new();
                }
                let settings = RunSettings {
                    review_each_task,
                    ..self.run_settings()
                };
                self.save_run_settings(settings)
            }
            Event::TabPicked(tab) => {
                self.tab = tab;
                Vec::new()
            }
            Event::Context { plan_id: id, event } if id == plan_id => self.context.update(event),
            // Results for another plan: a stale reply.
            Event::PlanUpdated { .. }
            | Event::Loaded { .. }
            | Event::LoadFailed { .. }
            | Event::ItemsResolved { .. }
            | Event::ResolveFailed { .. }
            | Event::IssueLinksLoaded { .. }
            | Event::TaskStatus { .. }
            | Event::RunStarted { .. }
            | Event::CancelRequested { .. }
            | Event::Context { .. } => Vec::new(),
        }
    }

    /// The driver, model and effort the plan's `run_config` holds.
    fn run_settings(&self) -> RunSettings {
        RunSettings::from_config(self.plan.as_ref().and_then(|p| p.run_config.as_ref()))
    }

    /// What the plan's driver offers, when the daemon registers it.
    fn driver_caps(&self) -> Option<&DriverCapabilities> {
        let settings = self.run_settings();
        self.capabilities
            .iter()
            .find(|c| c.id == settings.driver_id())
    }

    /// Write `settings` to the plan's `run_config`; a no-op change writes nothing.
    fn save_run_settings(&mut self, settings: RunSettings) -> Vec<Effect> {
        if settings == self.run_settings() {
            return Vec::new();
        }
        self.run_saving = true;
        vec![Effect::SavePlanRunConfig {
            plan_id: self.plan_id,
            settings,
        }]
    }

    /// Why the run configuration cannot be changed now, `None` when it can.
    fn run_config_block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.plan.is_none() {
            Some("The plan has not loaded".to_owned())
        } else if !self.agents_loaded {
            Some("Loading the agents…".to_owned())
        } else if self.run_saving {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    fn run_config_view(&self) -> RunConfigView {
        let settings = self.run_settings();
        let driver = settings.driver_id();
        let caps = self.driver_caps();
        let disabled_reason = self.run_config_block();
        RunConfigView {
            loaded: self.agents_loaded,
            driver_id: driver.to_owned(),
            drivers: agents::driver_choices(
                &self.capabilities,
                &self.agents,
                &self.agents_off,
                self.current_repository().as_slice(),
                driver,
            ),
            models: run_config::choices(
                caps.into_iter()
                    .flat_map(|c| &c.models)
                    .filter(|m| m.offered(settings.model.as_deref()))
                    .map(|m| (m.id.clone(), m.name.clone())),
                settings.model.as_deref(),
                "Automatic",
            ),
            efforts: run_config::choices(
                caps.into_iter()
                    .flat_map(|c| c.efforts.iter().map(|e| (e.clone(), e.clone()))),
                settings.effort.as_deref(),
                "Automatic",
            ),
            review_each_task: settings.review_each_task,
            can_edit: disabled_reason.is_none(),
            disabled_reason,
            saving: self.run_saving,
            driver_warning: self.driver_block(driver),
        }
    }

    /// The plan's repository, when it is one the app can parse.
    fn current_repository(&self) -> Option<RepositoryId> {
        self.plan
            .as_ref()
            .and_then(|p| p.repository_id.as_deref())
            .and_then(|id| id.parse().ok())
    }

    /// The repositories the picker offers for `project`: the project's active ones, or with no
    /// project every active one.
    fn repository_choices(
        &self,
        project: Option<ProjectId>,
    ) -> Vec<&ot_client::domain::Repository> {
        match project {
            Some(id) => self
                .catalog
                .project_repositories(id)
                .into_iter()
                .filter(|r| r.archived_at.is_none())
                .collect(),
            None => self
                .catalog
                .repositories()
                .iter()
                .filter(|r| r.archived_at.is_none())
                .collect(),
        }
    }

    /// Choose a project: the repository follows it. The project's only repository is selected;
    /// otherwise the current choice stays when the project has it, and is cleared when not.
    fn pick_project(&mut self, project: Option<ProjectId>) {
        let Some(edit) = self.project_edit.filter(|e| !e.saving) else {
            return;
        };
        if project.is_some_and(|id| self.catalog.project(id).is_none()) {
            return;
        }
        let choices = self.repository_choices(project);
        let repository = match (project, choices.as_slice()) {
            (Some(_), [only]) => Some(only.id),
            (Some(_), many) => edit
                .repository
                .filter(|id| many.iter().any(|r| r.id == *id)),
            (None, _) => edit.repository,
        };
        self.project_edit = Some(ProjectEdit {
            project,
            repository,
            saving: false,
        });
    }

    fn project_block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.plan.is_none() {
            Some("The plan has not loaded".to_owned())
        } else {
            None
        }
    }

    /// Why the picker's draft cannot be saved now, `None` when it can.
    fn save_block(&self) -> Option<String> {
        let edit = self.project_edit?;
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        if edit.saving {
            return Some("Saving…".to_owned());
        }
        let plan = self.plan.as_ref()?;
        if edit.project == plan.project_id && edit.repository == self.current_repository() {
            return Some("No changes to save".to_owned());
        }
        if let Some(project) = edit.project {
            let linked = self.catalog.project_repositories(project);
            if let Some(repository) = edit.repository
                && !linked.iter().any(|r| r.id == repository)
            {
                return Some("Pick one of the project's repositories".to_owned());
            }
        }
        None
    }

    fn project_edit_view(&self) -> Option<PlanProjectEditView> {
        let edit = self.project_edit?;
        let save_disabled_reason = self.save_block();
        let repositories: Vec<RepositoryChoiceView> = self
            .repository_choices(edit.project)
            .into_iter()
            .map(RepositoryChoiceView::of)
            .collect();
        let repository_hint = match edit.project {
            Some(_) if repositories.is_empty() => {
                Some("This project has no repositories yet. Link one to it first.".to_owned())
            }
            Some(_) if edit.repository.is_none() && repositories.len() > 1 => {
                Some("Pick the repository runs use, or leave it to the project.".to_owned())
            }
            _ => None,
        };
        Some(PlanProjectEditView {
            projects: self
                .catalog
                .projects_and(edit.project)
                .iter()
                .map(|p| ProjectChoiceView {
                    project: ProjectRefView::of(&p.project),
                    pinned: p.project.pinned_at.is_some(),
                    selected: edit.project == Some(p.project.id),
                })
                .collect(),
            no_project_selected: edit.project.is_none(),
            repositories,
            selected_repository_id: edit.repository.map(|id| id.to_string()),
            repository_hint,
            can_save: save_disabled_reason.is_none(),
            save_disabled_reason,
            saving: edit.saving,
        })
    }

    /// Why a run cannot be started now, `None` when it can.
    fn start_block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.plan.is_none() {
            Some("The plan has not loaded".to_owned())
        } else if self.starting {
            Some("Starting the run…".to_owned())
        } else if self.active_run().is_some() {
            Some("A run is already in progress".to_owned())
        } else if self.tasks.is_empty() {
            Some("Add tasks to this plan before running it".to_owned())
        } else if self.all_resolved() {
            Some("Every task is already done".to_owned())
        } else {
            self.driver_block(self.run_settings().driver_id())
        }
    }

    /// Why the active run cannot be cancelled now, `None` when it can.
    fn cancel_block(&self) -> Option<String> {
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        match self.active_run() {
            None => Some("No run is active".to_owned()),
            Some(run) if run.cancel_requested_at.is_some() || self.cancelling => {
                Some("Cancel already requested".to_owned())
            }
            Some(_) => None,
        }
    }

    /// The newest run (runs are newest first).
    fn latest_run(&self) -> Option<&PlanRun> {
        self.runs.first()
    }

    /// The plan's newest run's status, for a screen that marks a task stalled.
    pub(crate) fn latest_run_status(&self) -> Option<RunStatus> {
        self.latest_run().map(|r| r.status)
    }

    /// Where Run plan resumes (1-based) after a run that stopped short.
    fn resume_from(&self) -> Option<usize> {
        let statuses: Vec<WorkStatus> = self.tasks.iter().map(|t| t.status).collect();
        plan_layout::resume_position(&statuses, self.latest_run().map(|r| r.status))
    }

    /// The agent, model and effort of the next run, as one line.
    fn run_summary_of(config: &RunConfigView) -> String {
        let picked = |choices: &[ChoiceView]| {
            choices
                .iter()
                .find(|c| c.selected && !c.id.is_empty())
                .map(|c| c.label.clone())
        };
        let driver = config
            .drivers
            .iter()
            .find(|d| d.selected)
            .map_or_else(|| config.driver_id.clone(), |d| d.name.clone());
        plan_layout::run_summary(
            &driver,
            picked(&config.models).as_deref(),
            picked(&config.efforts).as_deref(),
        )
    }

    /// The title-bar toolbar: breadcrumb, Copy id, the more menu and the split Run plan.
    #[must_use]
    pub fn toolbar(&self) -> RouteToolbarView {
        let plan_id = self.plan_id.to_string();
        let live = self.active_run().is_some();
        let summary = Self::run_summary_of(&self.run_config_view());
        let (start, cancel, project) = (
            self.start_block(),
            self.cancel_block(),
            self.project_block(),
        );
        let project = project.or_else(|| {
            self.project_edit
                .is_some()
                .then(|| "Choosing a project already".to_owned())
        });
        plan_layout::plan_toolbar(&plan_layout::ToolbarInput {
            plan_id: &plan_id,
            title: self.title(),
            resume_from: self.resume_from(),
            start_block: start.as_deref(),
            live_run: live,
            cancel_block: cancel.as_deref(),
            project_block: project.as_deref(),
            run_summary: &summary,
        })
    }

    /// The Tasks tab's groups, from the plan's rail (waves and their notes), and the position of
    /// the task a banner is about: the stalled one, else the first unfinished.
    fn task_groups(&self, stalled_run: bool) -> (Vec<TaskGroupView>, Option<usize>) {
        let latest = self.latest_run().map(|r| r.status);
        let rail = plan_task_rail(&self.tasks, None, latest);
        let mut stalled_at = None;
        let groups = rail
            .groups
            .iter()
            .map(|group| TaskGroupView {
                header: group.header.clone(),
                note: group.note.clone(),
                rows: group
                    .rows
                    .iter()
                    .filter_map(|row| {
                        let index = self.tasks.iter().position(|t| t.id.to_string() == row.id)?;
                        let task = self.tasks.get(index)?;
                        let (label, tone) = task_label(task.status, task.in_review());
                        let stalled = stalled_run && row.status.as_deref() == Some("Stalled");
                        if stalled && stalled_at.is_none() {
                            stalled_at = Some(index + 1);
                        }
                        Some(PlanTaskRowView {
                            id: row.id.clone(),
                            number: u32::try_from(index + 1).unwrap_or(u32::MAX),
                            title: task.title.clone(),
                            excerpt: self
                                .task_docs
                                .get(index)
                                .and_then(Option::as_ref)
                                .map(|p| p.excerpt.clone())
                                .filter(|e| !e.is_empty()),
                            category: task.category.clone(),
                            status_label: if stalled {
                                "Stalled".to_owned()
                            } else {
                                label.to_owned()
                            },
                            tone: if stalled { Tone::Warning } else { tone },
                            is_active: task.status == WorkStatus::InProgress
                                && !stalled
                                && !task.in_review(),
                            stalled,
                        })
                    })
                    .collect(),
            })
            .collect();
        let first_unfinished = self
            .tasks
            .iter()
            .position(|t| !t.status.is_resolved())
            .map(|i| i + 1);
        (groups, stalled_at.or(first_unfinished))
    }

    /// (this wave's place among the plan's waves, how many waves) for the first unfinished task.
    fn wave_progress(&self) -> Option<(usize, usize)> {
        let mut waves: Vec<i64> = self.tasks.iter().filter_map(|t| t.wave).collect();
        waves.sort_unstable();
        waves.dedup();
        let current = self
            .tasks
            .iter()
            .find(|t| !t.status.is_resolved())
            .or_else(|| self.tasks.last())?
            .wave?;
        Some((waves.iter().position(|w| *w == current)? + 1, waves.len()))
    }

    #[must_use]
    pub fn view(&self) -> PlanDetailView {
        let done = self.tasks.iter().filter(|t| t.status.is_resolved()).count();
        let (subtitle, progress) = progress(done, self.tasks.len());
        let plan = self.plan.as_ref();
        let status = plan.map(|p| p.status);
        let (start_disabled_reason, cancel_disabled_reason) =
            (self.start_block(), self.cancel_block());
        let banner = if self.not_found {
            Some("That plan no longer exists".to_owned())
        } else {
            self.error.clone()
        };
        let latest = self.latest_run();
        let stalled_run = latest.is_some_and(|r| r.status == RunStatus::Stale);
        let (task_groups, banner_task) = self.task_groups(stalled_run);
        let run_config = self.run_config_view();
        let status_label = status.map_or_else(String::new, |s| work_label(s).to_owned());
        let tone = status.map_or(Tone::Neutral, Tone::of_work);
        let (pill_label, pill_tone) = if stalled_run && status == Some(WorkStatus::InProgress) {
            (run_label(RunStatus::Stale).to_owned(), Tone::Warning)
        } else {
            (status_label.clone(), tone)
        };
        let mut meta: Vec<String> = Vec::new();
        if let Some(p) = plan {
            meta.push(p.category.clone());
            meta.push(p.author.clone());
        }
        meta.extend(plan.and_then(|p| p.repository_id.as_deref()).map(|id| {
            self.catalog
                .repository_by_text(id)
                .map_or_else(|| id.to_owned(), |r| r.name.clone())
        }));
        meta.extend(latest.and_then(|r| r.branch.clone()));
        meta.retain(|m| !m.is_empty());
        let rows: Vec<&PlanTaskRowView> = task_groups.iter().flat_map(|g| &g.rows).collect();
        let segments = self
            .tasks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let row = rows.iter().find(|r| r.number as usize == i + 1);
                plan_layout::segment(
                    i + 1,
                    t.status,
                    row.is_some_and(|r| r.stalled),
                    row.map_or_else(|| work_label(t.status), |r| r.status_label.as_str()),
                )
            })
            .collect();
        let run_banner = plan_layout::run_banner(
            latest
                .map(|r| (r.id.to_string(), r.status))
                .as_ref()
                .map(|(id, s)| (id.as_str(), *s)),
            banner_task,
            self.tasks.len(),
        );
        let run_summary = Self::run_summary_of(&run_config);
        let progress_label =
            plan_layout::progress_label(done, self.tasks.len(), self.wave_progress());
        let latest_run = latest.map(run_row);
        let tabs = plan_layout::tab_views(
            self.tab,
            self.tasks.len(),
            self.runs.len(),
            status.is_some().then_some(pill_tone),
            latest.map(|r| r.status),
        );
        PlanDetailView {
            plan_id: self.plan_id.to_string(),
            title: match plan {
                Some(p) => p.title.clone(),
                None if self.loading => "Loading…".to_owned(),
                None => "Plan".to_owned(),
            },
            status_label,
            tone,
            description: plan.and_then(|p| p.description.clone()),
            description_doc: self.plan_doc.clone(),
            references: self.reference_views(),
            issues: self
                .issues
                .iter()
                .map(|link| PlanIssueView {
                    label: format!("{} {}", link.display_key, link.title),
                    url: link.url.clone(),
                    intent: Intent::OpenLinkedIssue {
                        repository_id: link.repository_id.to_string(),
                        key: link.key.clone(),
                    },
                })
                .collect(),
            summary: plan.and_then(|p| p.summary.clone()),
            author: plan.map_or_else(String::new, |p| p.author.clone()),
            category: plan.map_or_else(String::new, |p| p.category.clone()),
            assignee: plan.and_then(|p| p.assignee.clone()),
            repository: plan.and_then(|p| p.repository_id.as_deref()).map(|id| {
                self.catalog
                    .repository_by_text(id)
                    .map_or_else(|| id.to_owned(), |r| r.name.clone())
            }),
            repository_id: plan.and_then(|p| p.repository_id.clone()),
            project: plan
                .and_then(|p| p.project_id)
                .and_then(|id| self.catalog.project(id))
                .map(|p| ProjectRefView::of(&p.project)),
            can_change_project: self.project_block().is_none(),
            change_project_disabled_reason: self.project_block(),
            project_edit: self.project_edit_view(),
            created_at_ms: plan.map_or(0, |p| p.created_at.0),
            updated_at_ms: plan.map_or(0, |p| p.updated_at.0),
            subtitle,
            progress,
            tasks: self
                .tasks
                .iter()
                .zip(&self.task_docs)
                .map(|(t, parsed)| TaskDetailRowView {
                    id: t.id.to_string(),
                    title: t.title.clone(),
                    status_label: task_label(t.status, t.in_review()).0.to_owned(),
                    tone: task_label(t.status, t.in_review()).1,
                    is_active: t.status == WorkStatus::InProgress && !t.in_review(),
                    description: t.description.clone(),
                    description_excerpt: parsed.as_ref().map(|p| p.excerpt.clone()),
                    category: t.category.clone(),
                    wave: t.wave,
                    requirements: t
                        .requirements
                        .iter()
                        .map(|r| requirement_text(r).into_owned())
                        .collect(),
                })
                .collect(),
            runs: self.runs.iter().map(run_row).collect(),
            active_run_id: self.active_run().map(|r| r.id.to_string()),
            run_config,
            can_start_run: start_disabled_reason.is_none(),
            start_disabled_reason,
            start_problem: self.start_conflict.as_ref().map(start_problem),
            can_cancel_run: cancel_disabled_reason.is_none(),
            cancel_disabled_reason,
            loading: self.loading,
            stale: !self.online,
            banner_tone: if banner.is_some() {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner,
            inspector_open: false,
            dock: crate::dock::DockView::default(),
            tab: self.tab,
            tabs,
            pill_label,
            pill_tone,
            queue_chip: None,
            meta,
            segments,
            progress_label,
            task_groups,
            run_banner,
            latest_run,
            run_summary,
            context: self.context.view(),
        }
    }
}

/// One run as a row.
/// The inline notice for a start the daemon refused for want of a single repository.
fn start_problem(conflict: &Conflict) -> StartProblemView {
    StartProblemView {
        title: "The run did not start".to_owned(),
        message: conflict_message(conflict),
        tone: Tone::Warning,
        action_label: "Pick a repository".to_owned(),
    }
}

fn run_row(r: &PlanRun) -> RunRowView {
    RunRowView {
        id: r.id.to_string(),
        status_label: if r.cancel_requested_at.is_some() && !r.status.is_settled() {
            "Cancelling…".to_owned()
        } else {
            run_label(r.status).to_owned()
        },
        tone: Tone::of_run(r.status),
        is_active: !r.status.is_settled(),
        driver: r.driver.clone(),
        model: r.model_label(),
        branch: r.branch.clone(),
        pr_number: r.pr_number,
        settled_reason: r.settled_reason.clone(),
        created_at_ms: r.created_at.0,
        settled_at_ms: r.settled_at.map(|t| t.0),
    }
}

/// A task's description, parsed once when the task arrives.
#[derive(Debug)]
struct ParsedDescription {
    doc: Document,
    excerpt: String,
}

/// A description parsed for display: `None` when it is missing or renders as nothing.
fn description_doc(description: Option<&str>) -> Option<Document> {
    description
        .map(ot_markdown::parse_for_view)
        .filter(|doc| !doc.is_empty())
}

/// The longest excerpt a row gets; rows clamp to a few lines, so more is never shown.
const EXCERPT_CHARS: usize = 280;

/// A document as one line of plain text, for a row's preview.
fn excerpt(doc: &Document) -> String {
    let text = ot_markdown::to_plain_text(doc);
    let (mut out, mut chars) = (String::new(), 0);
    for word in text.split_whitespace() {
        let len = word.chars().count();
        if chars + len + 1 > EXCERPT_CHARS {
            out.push('…');
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        chars += len + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{RunStatus, UnixMillis};
    use ot_markdown::{Block, Inline};

    use super::*;
    use crate::testing::{plan, run, task};

    fn loaded(tasks: &[WorkStatus], runs: Vec<PlanRun>) -> (PlanDetailScreen, Plan, Vec<Task>) {
        let plan = plan("Spikes", WorkStatus::InProgress, 5);
        let tasks: Vec<_> = tasks
            .iter()
            .enumerate()
            .map(|(n, s)| task(plan.id, n as i64 + 1, *s))
            .collect();
        let mut screen = PlanDetailScreen::new(plan.id);
        screen.set_online(true);
        screen.update(Event::Opened);
        screen.update(Event::Loaded {
            plan_id: plan.id,
            plan: Some(plan.clone()),
            tasks: tasks.clone(),
            runs,
        });
        (screen, plan, tasks)
    }

    #[test]
    fn a_stopped_run_resumes_from_the_first_unfinished_task_with_a_plain_banner() {
        let p = plan("Spikes", WorkStatus::InProgress, 5);
        let stale = run(p.id, RunStatus::Stale);
        let stale_id = stale.id.to_string();
        let (screen, _, _) = loaded(
            &[
                WorkStatus::Completed,
                WorkStatus::InProgress,
                WorkStatus::Pending,
            ],
            vec![stale],
        );
        let view = screen.view();
        assert_eq!(view.pill_label, "Lost contact");
        assert_eq!(view.tab, PlanTab::Brief);
        let banner = view.run_banner.expect("banner");
        assert_eq!(
            banner.title,
            "The last run stopped responding during task 2"
        );
        assert_eq!(banner.run_id.as_deref(), Some(stale_id.as_str()));
        assert_eq!(view.progress_label, "1 of 3 tasks");
        let rows: Vec<_> = view.task_groups.iter().flat_map(|g| &g.rows).collect();
        assert!(rows[1].stalled && rows[1].status_label == "Stalled");
        assert_eq!(view.segments.len(), 3);
        assert_eq!(view.segments[1].tone, Tone::Warning);
        let primary = screen.toolbar().primary.expect("primary");
        assert_eq!(primary.action.label, "Resume from task 2");
        assert_eq!(primary.action.intent, Intent::StartRun);
    }

    #[test]
    fn the_toolbar_keeps_the_run_checks_and_their_reasons() {
        // A live run: Run plan is blocked, Cancel run is offered and works.
        let p = plan("Spikes", WorkStatus::InProgress, 5);
        let (screen, _, _) = loaded(
            &[WorkStatus::InProgress, WorkStatus::Pending],
            vec![run(p.id, RunStatus::InProgress)],
        );
        let toolbar = screen.toolbar();
        let primary = toolbar.primary.expect("primary");
        assert_eq!(primary.action.label, "Start loop");
        assert_eq!(
            primary.action.disabled_reason,
            screen.view().start_disabled_reason
        );
        assert!(!primary.action.enabled());
        let cancel = toolbar
            .more
            .iter()
            .find(|a| a.label == "Cancel run")
            .expect("cancel");
        assert!(cancel.enabled());
        assert!(toolbar.more.iter().any(|a| a.label == "Change project"));
        assert!(
            screen
                .view()
                .run_banner
                .is_some_and(|b| b.action_label == "Open live run")
        );

        // Offline: every write says why, and Cancel run is not offered without a live run.
        let (mut idle, _, _) = loaded(&[WorkStatus::Pending], Vec::new());
        idle.set_online(false);
        let toolbar = idle.toolbar();
        assert_eq!(toolbar.more.len(), 1);
        assert_eq!(
            toolbar.more[0].disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        let primary = toolbar.primary.expect("primary");
        assert_eq!(
            primary.action.disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        assert_eq!(toolbar.secondary[0].label, "Copy id");
    }

    #[test]
    fn the_tab_is_remembered_by_the_screen() {
        let (mut screen, _, _) = loaded(&[WorkStatus::Pending], Vec::new());
        screen.update(Event::TabPicked(PlanTab::Runs));
        let view = screen.view();
        assert_eq!(view.tab, PlanTab::Runs);
        assert!(view.tabs[2].selected);
    }

    /// A plan whose description names `other` (a plan), and whose first task's names `step` (a
    /// task of `other`) and an unknown id; the second task names `other` again.
    fn referencing(other: &Plan, step: &Task, unknown: Uuid) -> (Plan, Vec<Task>) {
        let mut p = plan("Links", WorkStatus::Pending, 1);
        p.description = Some(format!("Builds on `{}`.", other.id));
        let mut first = task(p.id, 1, WorkStatus::Pending);
        first.description = Some(format!("After {}, not {unknown}.", step.id));
        let mut second = task(p.id, 2, WorkStatus::Pending);
        second.description = Some(format!("Also {}.", other.id.to_string().to_uppercase()));
        (p, vec![first, second])
    }

    fn load(screen: &mut PlanDetailScreen, p: &Plan, tasks: &[Task]) -> Vec<Effect> {
        screen.update(Event::Loaded {
            plan_id: p.id,
            plan: Some(p.clone()),
            tasks: tasks.to_vec(),
            runs: Vec::new(),
        })
    }

    #[test]
    fn references_are_resolved_in_one_call_when_they_change() {
        let other = plan("Rebuild", WorkStatus::InProgress, 0);
        let step = task(other.id, 1, WorkStatus::Completed);
        let unknown = Uuid::from_u128(7);
        let (p, tasks) = referencing(&other, &step, unknown);
        let mut screen = PlanDetailScreen::new(p.id);
        screen.set_online(true);

        let mut ids = vec![other.id.as_uuid(), step.id.as_uuid(), unknown];
        ids.sort_unstable();
        let ask = Effect::ResolveItems { plan_id: p.id, ids };
        // The plan's own context is read too, with or without a project.
        let first = load(&mut screen, &p, &tasks);
        assert_eq!(first[..2], [Effect::Persist, ask.clone()]);
        assert!(
            matches!(first[2..], [Effect::LoadPlanContext { .. }]),
            "{first:?}"
        );
        assert!(
            screen.view().references.is_empty(),
            "unresolved until answered"
        );
        assert_eq!(
            load(&mut screen, &p, &tasks),
            [Effect::Persist],
            "the same references are not asked again"
        );

        screen.update(Event::ItemsResolved {
            plan_id: p.id,
            items: vec![
                ResolvedItem {
                    id: other.id.as_uuid(),
                    kind: ResolvedKind::Plan {
                        title: other.title.clone(),
                        status: other.status,
                    },
                },
                ResolvedItem {
                    id: step.id.as_uuid(),
                    kind: ResolvedKind::Task {
                        plan_id: other.id,
                        title: step.title.clone(),
                        status: step.status,
                    },
                },
            ],
        });
        let refs = screen.view().references;
        assert_eq!(refs.len(), 2);
        assert_eq!(
            (
                refs[0].kind,
                refs[0].title.as_str(),
                refs[0].status_label.as_str()
            ),
            (ReferenceKind::Plan, "Rebuild", "Running")
        );
        assert_eq!(refs[1].kind, ReferenceKind::Task);
        assert_eq!(refs[1].plan_id, other.id.to_string());
        assert_eq!(
            screen.reference_target(&other.id.to_string()),
            Some((other.id, None))
        );
        assert_eq!(
            screen.reference_target(&step.id.to_string().to_uppercase()),
            Some((other.id, Some(step.id)))
        );
        assert_eq!(screen.reference_target(&unknown.to_string()), None);
        assert_eq!(screen.reference_target("not an id"), None);

        screen.update(Event::ResolveFailed { plan_id: p.id });
        assert_eq!(
            load(&mut screen, &p, &tasks),
            [Effect::Persist, ask],
            "a failed resolve is asked again on the next load"
        );
    }

    #[test]
    fn a_plan_without_references_resolves_nothing() {
        let mut screen = PlanDetailScreen::new(PlanId::new_v7());
        screen.set_online(true);
        let mut p = plan("Plain", WorkStatus::Pending, 1);
        p.id = screen.plan_id();
        p.description = Some("No ids here, just `code`.".to_owned());
        // A plan with no project still has its own context items to read.
        let effects = load(&mut screen, &p, &[]);
        assert!(
            matches!(
                effects[..],
                [
                    Effect::Persist,
                    Effect::LoadPlanContext {
                        project_id: None,
                        ..
                    }
                ]
            ),
            "{effects:?}"
        );
    }

    #[test]
    fn opening_loads_the_plan() {
        let mut screen = PlanDetailScreen::new(PlanId::new_v7());
        screen.set_online(true);
        let plan_id = screen.plan_id();
        assert_eq!(
            screen.update(Event::Opened),
            [Effect::LoadPlan { plan_id }, Effect::LoadAgents]
        );
        assert_eq!(screen.view().title, "Loading…");
    }

    #[test]
    fn the_view_flattens_plan_tasks_and_runs() {
        let plan_id = PlanId::new_v7();
        let mut failed = run(plan_id, RunStatus::Failed);
        failed.settled_reason = Some("tests failed".to_owned());
        let (screen, plan, _) = loaded(&[WorkStatus::Completed, WorkStatus::Pending], vec![failed]);
        let view = screen.view();
        assert_eq!(view.title, plan.title);
        assert_eq!(view.status_label, "Running");
        assert_eq!(view.subtitle, "1 of 2 tasks done");
        assert_eq!(view.tasks[0].title, "task 1");
        assert_eq!(view.tasks[1].status_label, "Pending");
        assert_eq!(view.runs[0].status_label, "Failed");
        assert_eq!(view.runs[0].settled_reason.as_deref(), Some("tests failed"));
        assert_eq!(view.active_run_id, None);
        assert!(view.can_start_run && view.start_disabled_reason.is_none());
        assert!(!view.can_cancel_run);
        assert_eq!(
            view.cancel_disabled_reason.as_deref(),
            Some("No run is active")
        );
        assert!(!view.stale);
    }

    #[test]
    fn start_runs_once_and_the_run_appears() {
        let (mut screen, plan, _) = loaded(&[WorkStatus::Pending], Vec::new());
        assert_eq!(
            screen.update(Event::StartTapped),
            [Effect::StartRun { plan_id: plan.id }]
        );
        assert_eq!(
            screen.update(Event::StartTapped),
            [],
            "a second tap does nothing"
        );
        assert!(!screen.view().can_start_run);
        screen.update(Event::RunStarted {
            run: run(plan.id, RunStatus::InProgress),
        });
        let view = screen.view();
        assert!(view.active_run_id.is_some());
        assert_eq!(
            view.start_disabled_reason.as_deref(),
            Some("A run is already in progress")
        );
        assert!(view.can_cancel_run);
    }

    #[test]
    fn a_start_refused_for_several_repositories_names_them_until_the_plan_picks_one() {
        let (mut screen, plan, _) = loaded(&[WorkStatus::Pending], Vec::new());
        let repository = |name: &str| ot_client::domain::Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        };
        let (apex, web) = (repository("apex"), repository("web"));
        screen.update(Event::StartTapped);
        let effects = screen.update(Event::StartFailed {
            failure: ClientFailure::conflict(Conflict::RunTargetAmbiguous {
                plan_id: plan.id,
                project_id: ProjectId::new_v7(),
                candidates: vec![apex.clone(), web],
            }),
        });
        assert_eq!(effects, [], "no toast: the reason is shown inline");
        let view = screen.view();
        let problem = view.start_problem.expect("the refusal");
        assert_eq!(
            problem.message,
            "This plan could run in 2 repositories (apex, web). Pick one on the plan."
        );
        assert_eq!(problem.action_label, "Pick a repository");
        assert!(view.can_start_run && view.runs.is_empty());

        // Picking a repository makes the refusal old news.
        let mut picked = plan;
        picked.repository_id = Some(apex.id.to_string());
        screen.update(Event::PlanUpdated { plan: picked });
        assert_eq!(screen.view().start_problem, None);
    }

    #[test]
    fn another_start_failure_is_still_a_toast() {
        let (mut screen, _, _) = loaded(&[WorkStatus::Pending], Vec::new());
        screen.update(Event::StartTapped);
        let effects = screen.update(Event::StartFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "disk full"),
        });
        assert!(!effects.is_empty());
        assert_eq!(screen.view().start_problem, None);
    }

    #[test]
    fn cancel_targets_the_active_run_and_only_once() {
        let plan_id = PlanId::new_v7();
        let active = run(plan_id, RunStatus::InProgress);
        let (mut screen, plan, _) = loaded(&[WorkStatus::InProgress], vec![active.clone()]);
        // `loaded` made its own plan; point the run at it.
        let mut active = active;
        active.plan_id = plan.id;
        screen.update(Event::RunStarted {
            run: active.clone(),
        });
        assert_eq!(
            screen.update(Event::CancelTapped),
            [Effect::CancelRun {
                plan_id: plan.id,
                run_id: active.id
            }]
        );
        assert_eq!(screen.update(Event::CancelTapped), []);
        let mut cancelling = active;
        cancelling.cancel_requested_at = Some(UnixMillis(30));
        screen.update(Event::CancelRequested { run: cancelling });
        let view = screen.view();
        assert_eq!(view.runs[0].status_label, "Cancelling…");
        assert_eq!(
            view.cancel_disabled_reason.as_deref(),
            Some("Cancel already requested")
        );
    }

    #[test]
    fn offline_disables_writes_with_a_reason() {
        let (mut screen, plan, _) = loaded(&[WorkStatus::Pending], Vec::new());
        screen.set_online(false);
        let view = screen.view();
        assert!(view.stale);
        assert!(!view.can_start_run);
        assert_eq!(view.start_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(view.cancel_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(screen.update(Event::StartTapped), []);
        assert_eq!(view.tasks.len(), 1, "the last known state stays");
        assert_eq!(view.plan_id, plan.id.to_string());
    }

    #[test]
    fn a_plan_without_open_work_cannot_start() {
        let (screen, _, _) = loaded(&[WorkStatus::Completed, WorkStatus::Skipped], Vec::new());
        assert_eq!(
            screen.view().start_disabled_reason.as_deref(),
            Some("Every task is already done")
        );
        let (screen, _, _) = loaded(&[], Vec::new());
        assert!(!screen.view().can_start_run);
    }

    #[test]
    fn status_events_move_task_rows_and_stale_replies_are_ignored() {
        let (mut screen, plan, tasks) = loaded(&[WorkStatus::Pending], Vec::new());
        screen.update(Event::TaskStatus {
            plan_id: plan.id,
            task_id: tasks[0].id,
            status: WorkStatus::InProgress,
        });
        assert!(screen.view().tasks[0].is_active);
        screen.update(Event::Loaded {
            plan_id: PlanId::new_v7(),
            plan: None,
            tasks: Vec::new(),
            runs: Vec::new(),
        });
        assert_eq!(
            screen.view().tasks.len(),
            1,
            "another plan's reply is ignored"
        );
    }

    #[test]
    fn a_missing_plan_says_so() {
        let mut screen = PlanDetailScreen::new(PlanId::new_v7());
        screen.set_online(true);
        let plan_id = screen.plan_id();
        screen.update(Event::Loaded {
            plan_id,
            plan: None,
            tasks: Vec::new(),
            runs: Vec::new(),
        });
        assert_eq!(
            screen.view().banner.as_deref(),
            Some("That plan no longer exists")
        );
    }

    #[test]
    fn descriptions_are_parsed_once_and_kept_as_written() {
        let mut plan = plan("Docs", WorkStatus::Pending, 1);
        plan.description = Some("# Goal\n\n**Ship** it.".to_owned());
        let mut first = task(plan.id, 1, WorkStatus::Pending);
        first.description = Some("- [x] done".to_owned());
        let mut blank = task(plan.id, 2, WorkStatus::Pending);
        blank.description = Some("  \n".to_owned());
        let mut screen = PlanDetailScreen::new(plan.id);
        screen.set_online(true);
        screen.update(Event::Loaded {
            plan_id: plan.id,
            plan: Some(plan.clone()),
            tasks: vec![first, blank, task(plan.id, 3, WorkStatus::Pending)],
            runs: Vec::new(),
        });
        let view = screen.view();
        assert_eq!(view.description.as_deref(), Some("# Goal\n\n**Ship** it."));
        let doc = view
            .description_doc
            .expect("the plan's description is parsed");
        assert!(matches!(doc.blocks[0], Block::Heading { level: 1, .. }));
        assert!(matches!(
            &doc.blocks[1],
            Block::Paragraph { content } if matches!(content[0], Inline::Strong { .. })
        ));
        let task_doc = screen.task_description_doc(0).expect("parsed");
        assert!(matches!(
            &task_doc.blocks[0],
            Block::List { items, .. } if items[0].checked == Some(true)
        ));
        assert_eq!(view.tasks[0].description_excerpt.as_deref(), Some("done"));
        assert_eq!(
            view.tasks[1].description_excerpt, None,
            "a blank description"
        );
        assert_eq!(screen.task_description_doc(2), None, "no description");

        // A status change keeps each task's parsed description with its task.
        screen.update(Event::TaskStatus {
            plan_id: plan.id,
            task_id: screen.tasks[0].id,
            status: WorkStatus::Completed,
        });
        assert!(screen.task_description_doc(0).is_some());

        // Restoring from the offline cache parses too.
        let mut restored = PlanDetailScreen::new(plan.id);
        restored.restore(screen.snapshot().expect("a snapshot"));
        assert_eq!(
            restored.view().description_doc,
            screen.view().description_doc
        );
        assert_eq!(restored.view().tasks, screen.view().tasks);
    }

    fn caps_for(id: &str, name: &str, models: &[&str], efforts: &[&str]) -> DriverCapabilities {
        DriverCapabilities {
            id: id.to_owned(),
            name: name.to_owned(),
            models: models
                .iter()
                .enumerate()
                .map(|(at, m)| ot_client::domain::ModelOption {
                    id: (*m).to_owned(),
                    name: m.to_uppercase(),
                    is_default: at == 0,
                    context_window: None,
                    removed: false,
                })
                .collect(),
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            default_effort: efforts[0].to_owned(),
            access_modes: vec![],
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

    fn with_agents(screen: &mut PlanDetailScreen, codex: ot_client::domain::LoginStatus) {
        use crate::agents::tests::status;
        use ot_client::domain::LoginStatus;
        screen.update(Event::AgentsLoaded {
            agents: vec![
                status("claude", true, LoginStatus::Authenticated),
                status("codex", true, codex),
                status("antigravity", false, LoginStatus::Unknown),
            ],
            capabilities: vec![
                caps_for(
                    "claude",
                    "Claude Code",
                    &["opus", "sonnet"],
                    &["low", "high"],
                ),
                caps_for("codex", "Codex", &["gpt-6"], &["medium"]),
                caps_for("antigravity", "Antigravity", &["gemini"], &["low"]),
            ],
        });
    }

    #[test]
    fn the_run_configuration_picks_a_driver_and_its_models_and_efforts_follow() {
        use ot_client::domain::LoginStatus;
        let (mut screen, plan, _) = loaded(&[WorkStatus::Pending], Vec::new());
        assert!(!screen.view().run_config.loaded);
        assert_eq!(
            screen.update(Event::RunDriverPicked("codex".to_owned())),
            [],
            "nothing to pick before the agents load"
        );
        with_agents(&mut screen, LoginStatus::Authenticated);
        let v = screen.view().run_config;
        assert!(v.loaded && v.can_edit);
        assert_eq!(v.driver_id, "claude");
        assert_eq!(
            v.models
                .iter()
                .map(|m| (m.id.as_str(), m.selected))
                .collect::<Vec<_>>(),
            [("", true), ("opus", false), ("sonnet", false)],
            "automatic first, selected while unset"
        );

        // A model on the default driver, then a driver that does not offer it.
        let effects = screen.update(Event::RunModelPicked(Some("sonnet".to_owned())));
        let [Effect::SavePlanRunConfig { settings, .. }] = effects.as_slice() else {
            panic!("saves: {effects:?}");
        };
        assert_eq!(settings.model.as_deref(), Some("sonnet"));
        assert!(screen.view().run_config.saving && !screen.view().run_config.can_edit);
        let mut saved = plan.clone();
        saved.run_config = Some(settings.merged_into(None));
        screen.update(Event::PlanUpdated { plan: saved });
        assert_eq!(
            screen.update(Event::RunModelPicked(Some("gpt-6".to_owned()))),
            [],
            "claude does not offer it"
        );
        screen.update(Event::RunEffortPicked(Some("high".to_owned())));
        screen.update(Event::PlanUpdateFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "no"),
        });

        let effects = screen.update(Event::RunDriverPicked("codex".to_owned()));
        let [Effect::SavePlanRunConfig { settings, .. }] = effects.as_slice() else {
            panic!("saves: {effects:?}");
        };
        assert_eq!(settings.driver.as_deref(), Some("codex"));
        assert_eq!(settings.model, None, "sonnet is not a codex model");
        let mut saved = plan;
        saved.run_config = Some(settings.merged_into(None));
        screen.update(Event::PlanUpdated { plan: saved });
        let v = screen.view().run_config;
        assert_eq!(v.driver_id, "codex");
        assert_eq!(
            v.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["", "gpt-6"]
        );
        assert_eq!(
            v.efforts.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["", "medium"]
        );
    }

    #[test]
    fn an_agent_that_is_off_is_left_out_of_the_run_config_and_blocks_starting() {
        use ot_client::domain::{AgentOff, LoginStatus, SettingSource};
        let (mut screen, _, _) = loaded(&[WorkStatus::Pending], Vec::new());
        with_agents(&mut screen, LoginStatus::Authenticated);
        let off = |driver: &str| AgentsOff {
            global: vec![AgentOff {
                driver: driver.to_owned(),
                source: SettingSource::Global,
                scope_name: None,
            }],
            repositories: Vec::new(),
        };
        screen.set_agents_off(&off("codex"));
        let v = screen.view();
        assert!(!v.run_config.drivers.iter().any(|d| d.id == "codex"));
        assert_eq!(v.run_config.driver_warning, None);
        assert_eq!(
            screen.update(Event::RunDriverPicked("codex".to_owned())),
            []
        );
        // The plan's own agent stays on show, with why it cannot run.
        screen.set_agents_off(&off("claude"));
        let v = screen.view();
        assert_eq!(v.run_config.drivers[0].label, "Claude Code turned off");
        assert!(!v.run_config.drivers[0].can_select);
        let why = v.start_disabled_reason.unwrap_or_default();
        assert!(why.starts_with("Claude Code is turned off for all repositories"));
    }

    #[test]
    fn a_driver_that_cannot_run_is_disabled_and_blocks_starting_with_its_fix() {
        use ot_client::domain::LoginStatus;
        let (mut screen, mut plan, _) = loaded(&[WorkStatus::Pending], Vec::new());
        with_agents(&mut screen, LoginStatus::Unauthenticated);
        let v = screen.view().run_config;
        assert_eq!(
            v.drivers[1].disabled_reason.as_deref(),
            Some("Codex is not logged in: run `codex login`")
        );
        assert!(!v.drivers[1].can_select && !v.drivers[2].can_select);
        assert_eq!(
            screen.update(Event::RunDriverPicked("codex".to_owned())),
            []
        );
        assert_eq!(
            screen.update(Event::RunDriverPicked("antigravity".to_owned())),
            []
        );
        assert!(screen.view().can_start_run);

        // The plan is already configured for the driver whose login has gone.
        plan.run_config = Some(serde_json::json!({"run": {"driver": "codex"}}));
        screen.update(Event::PlanUpdated { plan });
        let v = screen.view();
        assert!(!v.can_start_run);
        assert_eq!(
            v.start_disabled_reason.as_deref(),
            Some("Codex is not logged in: run `codex login`")
        );
        assert_eq!(v.run_config.driver_warning, v.start_disabled_reason);
        assert_eq!(screen.update(Event::StartTapped), []);

        // An unknown login is not a block.
        with_agents(&mut screen, LoginStatus::Unknown);
        assert!(screen.view().can_start_run);
    }

    #[test]
    fn the_plans_issues_name_each_issue_and_open_it_in_the_issues_screen() {
        let (mut screen, plan, _) = loaded(&[], Vec::new());
        assert!(screen.view().issues.is_empty());
        let repository_id = RepositoryId::new_v7();
        let link = PlanIssueLink {
            repository_id,
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Fix the login".to_owned(),
            url: "https://github.com/o/r/issues/42".to_owned(),
            tracker: ot_client::domain::IssueTrackerKind::GitHub,
            linked_at: UnixMillis(3),
        };
        // Another plan's links are not this plan's.
        screen.update(Event::IssueLinksLoaded {
            plan_id: PlanId::new_v7(),
            links: vec![link.clone()],
        });
        assert!(screen.view().issues.is_empty());
        screen.update(Event::IssueLinksLoaded {
            plan_id: plan.id,
            links: vec![link],
        });
        let issues = screen.view().issues;
        assert_eq!(
            issues,
            [PlanIssueView {
                label: "#42 Fix the login".to_owned(),
                url: "https://github.com/o/r/issues/42".to_owned(),
                intent: Intent::OpenLinkedIssue {
                    repository_id: repository_id.to_string(),
                    key: "42".to_owned(),
                },
            }]
        );
    }
}
