//! The Project page's parts besides the plain fields: the plans grouped Running / Needs you /
//! Up next / Completed with their progress, and the setup state of a project with no repository.

use ot_client::domain::ProjectFolder;

use crate::common::Tone;
use crate::plan_state::PlanGroup;
use crate::plans::PlanRowView;
use crate::projects::RepositoryChoiceView;
use crate::stepper::StepDirection;

/// What the user can do on the Project page besides its existing intents. A UI sends these
/// through `Intent::ProjectDetail`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectDetailInput {
    /// Expand or collapse the completed plans.
    ToggleCompleted,
    /// Move to the previous or next project in the list's current order (wrapping).
    Step { direction: StepDirection },
    /// The overflow menu's Delete project: open the confirmation.
    AskDelete,
    /// Close the confirmation without deleting (confirming is `Intent::DeleteProject`).
    CancelDelete,
    /// Pin the project, or unpin it.
    TogglePin,
    /// The overflow menu's Archive project: open the dialog that says what stays.
    AskArchive,
    /// Close that dialog without archiving.
    CancelArchive,
    /// The dialog's Archive project.
    Archive,
    /// Bring an archived project back.
    Unarchive,
    /// Show the Plans, the Threads or the Context tab.
    SetTab { tab: ProjectTab },
    /// The Threads tab's "Show more": the next page of threads.
    ShowMoreThreads,
}

/// The Project page's tabs (plan 01a24fee). A project with no linked repository shows none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProjectTab {
    /// The project's plans, grouped Running / Needs you / Up next / Completed.
    #[default]
    Plans,
    /// The project's active threads (`ProjectDetailView::threads`).
    Threads,
    /// The Specs, Designs and Threads fed into its plans (`ProjectDetailView::context`).
    Context,
}

impl ProjectTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 3] = [Self::Plans, Self::Threads, Self::Context];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Plans => "Plans",
            Self::Threads => "Threads",
            Self::Context => "Context",
        }
    }
}

/// How far a plan is: tasks done of its total.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectPlanProgressView {
    pub done: u32,
    pub total: u32,
    /// 0.0 to 1.0.
    pub fraction: f32,
    /// "3 of 7 tasks done".
    pub label: String,
    /// Success when every task is done, warning when the plan needs you, active while it runs.
    pub tone: Tone,
}

/// One plan on the Project page.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectPlanRowView {
    pub row: PlanRowView,
    /// `None` for a plan without tasks.
    pub progress: Option<ProjectPlanProgressView>,
}

impl ProjectPlanRowView {
    pub(crate) fn of(row: &PlanRowView) -> Self {
        let progress = (row.total > 0).then(|| ProjectPlanProgressView {
            done: row.done,
            total: row.total,
            fraction: row.progress,
            label: row.progress_label.clone(),
            tone: if row.done == row.total {
                Tone::Success
            } else {
                match row.state.group {
                    PlanGroup::NeedsYou => Tone::Warning,
                    PlanGroup::Running | PlanGroup::Queued => Tone::Active,
                    PlanGroup::UpNext | PlanGroup::Completed => Tone::Neutral,
                }
            },
        });
        Self {
            row: row.clone(),
            progress,
        }
    }
}

/// One group of the project's plans.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectPlanGroupView {
    pub group: PlanGroup,
    /// "Running", "Needs you", "Queued", "Up next", "Completed".
    pub label: String,
    pub tone: Tone,
    /// How many plans the group holds, shown or not.
    pub count: u32,
    /// The completed tail is collapsed: `rows` is empty and `count` says what is hidden.
    pub collapsed: bool,
    /// Only the completed group can be expanded (`ProjectDetailInput::ToggleCompleted`).
    pub can_toggle: bool,
    pub rows: Vec<ProjectPlanRowView>,
}

/// The groups in the order the page draws them; one with no plans is left out.
pub(crate) fn plan_groups(rows: &[PlanRowView], completed_open: bool) -> Vec<ProjectPlanGroupView> {
    [
        (PlanGroup::Running, Tone::Active),
        (PlanGroup::NeedsYou, Tone::Warning),
        (PlanGroup::Queued, Tone::Active),
        (PlanGroup::UpNext, Tone::Neutral),
        (PlanGroup::Completed, Tone::Success),
    ]
    .into_iter()
    .filter_map(|(group, tone)| {
        let mut members: Vec<&PlanRowView> =
            rows.iter().filter(|r| r.state.group == group).collect();
        if group == PlanGroup::Queued {
            members.sort_by_key(|r| r.state.queue_sort_key());
        }
        if members.is_empty() {
            return None;
        }
        let is_tail = group == PlanGroup::Completed;
        let collapsed = is_tail && !completed_open;
        Some(ProjectPlanGroupView {
            group,
            label: group.label().to_owned(),
            tone,
            count: members.len() as u32,
            collapsed,
            can_toggle: is_tail,
            rows: if collapsed {
                Vec::new()
            } else {
                members.into_iter().map(ProjectPlanRowView::of).collect()
            },
        })
    })
    .collect()
}

/// One step of the setup checklist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectSetupStepKind {
    LinkRepository,
    AddFolder,
    WriteFirstPlan,
}

/// A step of the setup state: "Link a repository".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSetupStepView {
    pub kind: ProjectSetupStepKind,
    pub title: String,
    /// One line on what the step does.
    pub detail: String,
    /// The button's label: "Link", "Add folder", "New plan".
    pub action_label: String,
    pub done: bool,
    /// The step can be started now.
    pub available: bool,
    /// Why not, when it is not done and not available.
    pub disabled_reason: Option<String>,
}

/// A folder of the project that is gone from disk, with the way out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectMissingFolderView {
    /// The first missing folder.
    pub path: String,
    /// "The folder /a is no longer on disk."
    pub message: String,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
}

/// What a project with no linked repository shows in place of its plans.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectSetupView {
    /// The status chip beside the name ("Needs setup"), the list's tab label.
    pub label: String,
    /// The card's heading, "Set up this project".
    pub title: String,
    /// e.g. "1 of 3 done".
    pub progress_label: String,
    pub steps: Vec<ProjectSetupStepView>,
    /// A repository worth linking. Always `None` for now; the views have the shape.
    pub suggested_repository: Option<RepositoryChoiceView>,
    pub missing_folder: Option<ProjectMissingFolderView>,
}

/// The inputs of the setup state, gathered by the screen.
pub(crate) struct SetupInput<'a> {
    pub linked: bool,
    pub link_block: Option<&'a str>,
    pub folders: Option<&'a [ProjectFolder]>,
    pub add_block: Option<&'a str>,
    pub plan_count: u32,
    pub delete_block: Option<&'a str>,
}

pub(crate) fn setup_view(input: &SetupInput<'_>) -> ProjectSetupView {
    // A folder gone from disk does not count: the missing-folder notice asks for another.
    let has_folder = input
        .folders
        .is_some_and(|f| f.iter().any(|folder| !folder.missing));
    let step =
        |kind, title: &str, detail: &str, action: &str, done: bool, block: Option<String>| {
            ProjectSetupStepView {
                kind,
                title: title.to_owned(),
                detail: detail.to_owned(),
                action_label: action.to_owned(),
                done,
                available: !done && block.is_none(),
                disabled_reason: if done { None } else { block },
            }
        };
    let steps = vec![
        step(
            ProjectSetupStepKind::LinkRepository,
            "Link a repository",
            "Plans run in a repository the project is linked to.",
            "Link",
            input.linked,
            input.link_block.map(str::to_owned),
        ),
        step(
            ProjectSetupStepKind::AddFolder,
            "Add a folder",
            "A folder is scanned for the repositories to link.",
            "Add folder",
            has_folder,
            input.add_block.map(str::to_owned),
        ),
        step(
            ProjectSetupStepKind::WriteFirstPlan,
            "Write the first plan",
            "Plans are drafted with an agent: New plan opens a new thread to write one in.",
            "New plan",
            input.plan_count > 0,
            (!input.linked).then(|| "Link a repository first".to_owned()),
        ),
    ];
    let missing: Vec<&ProjectFolder> = input
        .folders
        .into_iter()
        .flatten()
        .filter(|f| f.missing)
        .collect();
    let missing_folder = missing.first().map(|first| ProjectMissingFolderView {
        path: first.path.clone(),
        message: match missing.len() {
            1 => format!("The folder {} is no longer on disk.", first.path),
            n => format!(
                "The folder {} and {} more are no longer on disk.",
                first.path,
                n - 1
            ),
        },
        can_delete: input.delete_block.is_none(),
        delete_disabled_reason: input.delete_block.map(str::to_owned),
    });
    let done = steps.iter().filter(|step| step.done).count();
    ProjectSetupView {
        label: super::ProjectsTab::NeedsSetup.label().to_owned(),
        title: "Set up this project".to_owned(),
        progress_label: format!("{done} of {} done", steps.len()),
        steps,
        suggested_repository: None,
        missing_folder,
    }
}
