//! The plan detail's layout decisions (plan on the plans UX round): its tabs, the toolbar's
//! primary action ("Start loop", or "Resume from task N" after a run that stopped), the banner over
//! the tasks, the progress segments and the run configuration's one-line summary. Pure functions
//! of the plan's tasks and runs, so the detail screen only gathers the inputs and both UIs draw
//! the result.

use ot_client::domain::{RunStatus, WorkStatus};

use crate::common::Tone;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    UnderlineTabView,
};
use crate::{Intent, Tab};

/// The tabs under the plan's header.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum PlanTab {
    /// The tasks grouped by wave.
    Tasks,
    /// The plan's description: the tab a plan opens on.
    #[default]
    Brief,
    /// The plan's loop and every attempt (its runs), labelled "Loop".
    Runs,
    Output,
    /// The plan's chat at the page's full height, with the full composer. Every other tab docks
    /// the compact composer under it instead.
    Chat,
}

impl PlanTab {
    /// Brief first, and the tab a plan opens on: what the plan is for, then its tasks.
    pub const ALL: [Self; 5] = [
        Self::Brief,
        Self::Tasks,
        Self::Runs,
        Self::Output,
        Self::Chat,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tasks => "Tasks",
            Self::Brief => "Brief",
            Self::Runs => "Loop",
            Self::Output => "Output",
            Self::Chat => "Chat",
        }
    }

    /// The tab at `index` in [`Self::ALL`].
    #[must_use]
    pub fn at(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
}

/// The tab row: Tasks and Runs carry their counts (a zero count is not drawn) and a status dot,
/// Tasks in the plan's tone (`plan`, the header pill's) and Runs in the newest run's. A plan not
/// loaded yet, or one that has not run, draws no dot on that tab. Chat's count is the chat's
/// messages, which the app knows: [`set_chat_count`].
#[must_use]
pub fn tab_views(
    selected: PlanTab,
    tasks: usize,
    runs: usize,
    plan: Option<Tone>,
    latest_run: Option<RunStatus>,
) -> Vec<UnderlineTabView> {
    let count = |n: usize| u32::try_from(n).ok().filter(|n| *n > 0);
    PlanTab::ALL
        .into_iter()
        .map(|tab| {
            let (n, dot) = match tab {
                PlanTab::Tasks => (count(tasks), plan),
                PlanTab::Runs => (count(runs), latest_run.map(Tone::of_run)),
                PlanTab::Brief | PlanTab::Output | PlanTab::Chat => (None, None),
            };
            UnderlineTabView {
                dot,
                ..UnderlineTabView::new(tab.label(), n, tab == selected)
            }
        })
        .collect()
}

/// Give the Chat tab its count: the plan chat's messages (a zero count is not drawn).
pub fn set_chat_count(tabs: &mut [UnderlineTabView], messages: u32) {
    let label = PlanTab::Chat.label();
    if let Some(tab) = tabs.iter_mut().find(|t| t.label == label) {
        let count = Some(messages).filter(|n| *n > 0);
        tab.count = count;
        tab.count_label = count.map(|n| n.to_string());
    }
}

/// The 1-based position of the first task that is not finished, when the newest run stopped short
/// (stale, failed or cancelled); `None` for a plan that has not run, is running, finished its
/// last run, or has no task left.
#[must_use]
pub fn resume_position(statuses: &[WorkStatus], latest: Option<RunStatus>) -> Option<usize> {
    if !matches!(
        latest?,
        RunStatus::Stale | RunStatus::Failed | RunStatus::Cancelled
    ) {
        return None;
    }
    statuses
        .iter()
        .position(|s| !s.is_resolved())
        .map(|i| i + 1)
}

/// The primary button's label.
#[must_use]
pub fn primary_label(resume_from: Option<usize>) -> String {
    resume_from.map_or_else(
        || "Start loop".to_owned(),
        |n| format!("Resume from task {n}"),
    )
}

/// The banner over the tasks: a run is going, or the newest one stopped responding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunBannerView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    /// The button: "View run" or "Open live run".
    pub action_label: String,
    /// The run to open; `None` opens the live one.
    pub run_id: Option<String>,
}

/// The banner for the newest run, in plain language. `position` is the task it concerns (1-based):
/// the stalled one, else the first unfinished.
#[must_use]
pub fn run_banner(
    latest: Option<(&str, RunStatus)>,
    position: Option<usize>,
    total: usize,
) -> Option<RunBannerView> {
    let (id, status) = latest?;
    match status {
        RunStatus::Stale => Some(RunBannerView {
            title: position.map_or_else(
                || "The last run stopped responding".to_owned(),
                |n| format!("The last run stopped responding during task {n}"),
            ),
            message: "Tasks that finished are kept. Resume to continue from there.".to_owned(),
            tone: Tone::Warning,
            action_label: "View run".to_owned(),
            run_id: Some(id.to_owned()),
        }),
        RunStatus::Queued | RunStatus::InProgress => Some(RunBannerView {
            title: "A run is in progress".to_owned(),
            message: match position {
                Some(n) if total > 0 => format!("Working on task {n} of {total}."),
                _ => "Waiting for the run to start.".to_owned(),
            },
            tone: Tone::Active,
            action_label: "Open live run".to_owned(),
            run_id: None,
        }),
        RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled => None,
    }
}

/// One segment of the progress bar: a task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentView {
    pub tone: Tone,
    /// Drawn in its tone; a task that has not started is an empty track.
    pub filled: bool,
    /// "Task 3: Stalled", for the tooltip and a screen reader.
    pub label: String,
}

/// The segment of task `number` with `status_label`; `stalled` marks an in-progress task of a
/// run that lost contact.
#[must_use]
pub fn segment(
    number: usize,
    status: WorkStatus,
    stalled: bool,
    status_label: &str,
) -> SegmentView {
    let (tone, filled) = if stalled {
        (Tone::Warning, true)
    } else {
        let tone = Tone::of_work(status);
        (tone, tone != Tone::Neutral)
    };
    SegmentView {
        tone,
        filled,
        label: format!("Task {number}: {status_label}"),
    }
}

/// "2 of 9 tasks · wave 3 of 5": `waves` is the wave of the first unfinished task (1-based among
/// the plan's distinct waves) and how many there are.
#[must_use]
pub fn progress_label(done: usize, total: usize, waves: Option<(usize, usize)>) -> String {
    if total == 0 {
        return String::new();
    }
    match waves {
        Some((at, of)) if of > 1 => format!("{done} of {total} tasks · wave {at} of {of}"),
        _ => format!("{done} of {total} tasks"),
    }
}

/// The agent, model and effort as one line: "Claude Code · Opus · medium". An automatic model
/// reads "Auto model"; an automatic effort is left out.
#[must_use]
pub fn run_summary(driver: &str, model: Option<&str>, effort: Option<&str>) -> String {
    let mut parts = vec![driver.to_owned(), model.unwrap_or("Auto model").to_owned()];
    parts.extend(effort.map(str::to_owned));
    parts.join(" · ")
}

/// What the toolbar needs from the screen.
#[derive(Clone, Copy, Debug)]
pub struct ToolbarInput<'a> {
    pub plan_id: &'a str,
    pub title: &'a str,
    /// Set after a run that stopped short: [`resume_position`].
    pub resume_from: Option<usize>,
    /// Why Run plan cannot be pressed now.
    pub start_block: Option<&'a str>,
    /// A run is live (Cancel run is offered).
    pub live_run: bool,
    pub cancel_block: Option<&'a str>,
    pub project_block: Option<&'a str>,
    pub run_summary: &'a str,
}

/// The plan detail's toolbar: the breadcrumb, Copy id, a "more" menu (Cancel run while a run is
/// live, Change project) and the split primary action whose menu edits the run configuration.
/// "Add task" is not here: the app has no task-creation path yet.
#[must_use]
pub fn plan_toolbar(input: &ToolbarInput<'_>) -> RouteToolbarView {
    let mut primary = ToolbarActionView::new(primary_label(input.resume_from), Intent::StartRun);
    if let Some(reason) = input.start_block {
        primary = primary.disabled(reason);
    }
    let edit = ToolbarActionView::new(
        format!("Edit run configuration: {}", input.run_summary),
        Intent::SetInspectorOpen { open: true },
    );
    let mut more = Vec::new();
    if input.live_run {
        let mut cancel = ToolbarActionView::new("Cancel run", Intent::CancelRun);
        if let Some(reason) = input.cancel_block {
            cancel = cancel.disabled(reason);
        }
        more.push(cancel);
    }
    let mut change = ToolbarActionView::new("Change project", Intent::ChangePlanProject);
    if let Some(reason) = input.project_block {
        change = change.disabled(reason);
    }
    more.push(change);
    RouteToolbarView {
        breadcrumb: Some(BreadcrumbView::new(
            vec![CrumbView::new("Plans", Intent::OpenTab { tab: Tab::Plans })],
            input.title,
        )),
        secondary: vec![ToolbarActionView::new(
            "Copy id",
            Intent::CopyText {
                text: input.plan_id.to_owned(),
                label: "plan id".to_owned(),
            },
        )],
        more,
        primary: Some(PrimaryActionView::new(primary).with_menu(vec![edit])),
        ..RouteToolbarView::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkStatus::{Completed, InProgress, Pending};

    #[test]
    fn tabs_default_to_the_brief_and_carry_counts() {
        assert_eq!(PlanTab::default(), PlanTab::Brief);
        let tabs = tab_views(PlanTab::Tasks, 9, 0, None, None);
        assert_eq!(
            tabs.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(),
            ["Brief", "Tasks", "Loop", "Output", "Chat"]
        );
        assert_eq!(tabs[1].count, Some(9));
        assert_eq!(tabs[2].count, None);
        assert!(tabs[1].selected && !tabs[0].selected);
        assert_eq!(PlanTab::at(2), Some(PlanTab::Runs));
        assert_eq!(PlanTab::at(4), Some(PlanTab::Chat));
        assert_eq!(PlanTab::at(5), None);
    }

    #[test]
    fn the_chat_tab_counts_the_chats_messages() {
        let mut tabs = tab_views(PlanTab::Chat, 0, 0, None, None);
        assert!(tabs[4].selected && tabs[4].count.is_none());
        set_chat_count(&mut tabs, 12);
        assert_eq!(tabs[4].count, Some(12));
        assert_eq!(tabs[4].accessible_label(), "Chat, 12");
        set_chat_count(&mut tabs, 0);
        assert_eq!(tabs[4].count_label, None, "a zero count is not drawn");
    }

    #[test]
    fn tasks_carry_the_plans_dot_and_runs_the_newest_runs() {
        let tabs = tab_views(
            PlanTab::Runs,
            3,
            2,
            Some(Tone::Warning),
            Some(RunStatus::InProgress),
        );
        let dots: Vec<_> = tabs.iter().map(|t| t.dot).collect();
        assert_eq!(
            dots,
            [None, Some(Tone::Warning), Some(Tone::Active), None, None]
        );
        let unrun = tab_views(PlanTab::Tasks, 3, 0, Some(Tone::Neutral), None);
        assert_eq!(unrun[2].dot, None, "no run, no dot");
    }

    #[test]
    fn resume_names_the_first_unfinished_task_after_a_stopped_run() {
        let tasks = [Completed, Completed, InProgress, Pending];
        for stopped in [RunStatus::Stale, RunStatus::Failed, RunStatus::Cancelled] {
            assert_eq!(resume_position(&tasks, Some(stopped)), Some(3));
        }
        assert_eq!(resume_position(&tasks, Some(RunStatus::Completed)), None);
        assert_eq!(resume_position(&tasks, Some(RunStatus::InProgress)), None);
        assert_eq!(resume_position(&tasks, None), None);
        assert_eq!(resume_position(&[Completed], Some(RunStatus::Stale)), None);
        assert_eq!(primary_label(Some(3)), "Resume from task 3");
        assert_eq!(primary_label(None), "Start loop");
    }

    #[test]
    fn a_stale_run_gets_a_plain_banner_with_view_run() {
        let banner = run_banner(Some(("r1", RunStatus::Stale)), Some(3), 9);
        let banner = banner.expect("banner");
        assert_eq!(
            banner.title,
            "The last run stopped responding during task 3"
        );
        assert_eq!(banner.action_label, "View run");
        assert_eq!(banner.run_id.as_deref(), Some("r1"));
        assert_eq!(banner.tone, Tone::Warning);
        let no_task = run_banner(Some(("r1", RunStatus::Stale)), None, 0).expect("banner");
        assert_eq!(no_task.title, "The last run stopped responding");
    }

    #[test]
    fn a_live_run_opens_the_live_run_and_a_settled_one_says_nothing() {
        let live = run_banner(Some(("r1", RunStatus::InProgress)), Some(2), 5).expect("banner");
        assert_eq!(live.run_id, None);
        assert_eq!(live.message, "Working on task 2 of 5.");
        assert!(run_banner(Some(("r1", RunStatus::Failed)), Some(2), 5).is_none());
        assert!(run_banner(None, None, 0).is_none());
    }

    #[test]
    fn segments_follow_status_and_stall() {
        assert_eq!(segment(1, Completed, false, "Done").tone, Tone::Success);
        let stalled = segment(3, InProgress, true, "Stalled");
        assert_eq!((stalled.tone, stalled.filled), (Tone::Warning, true));
        assert_eq!(stalled.label, "Task 3: Stalled");
        let waiting = segment(4, Pending, false, "Pending");
        assert!(!waiting.filled);
    }

    #[test]
    fn progress_names_the_wave_only_with_several() {
        assert_eq!(
            progress_label(2, 9, Some((3, 5))),
            "2 of 9 tasks · wave 3 of 5"
        );
        assert_eq!(progress_label(2, 9, Some((1, 1))), "2 of 9 tasks");
        assert_eq!(progress_label(0, 0, None), "");
    }

    #[test]
    fn the_run_summary_drops_an_automatic_effort() {
        assert_eq!(
            run_summary("Claude Code", Some("Opus"), Some("medium")),
            "Claude Code · Opus · medium"
        );
        assert_eq!(
            run_summary("Claude Code", None, None),
            "Claude Code · Auto model"
        );
    }

    fn input<'a>() -> ToolbarInput<'a> {
        ToolbarInput {
            plan_id: "p1",
            title: "Plan",
            resume_from: None,
            start_block: None,
            live_run: false,
            cancel_block: Some("No run is active"),
            project_block: None,
            run_summary: "Claude Code · Auto model",
        }
    }

    #[test]
    fn the_toolbar_carries_every_action_and_its_reason() {
        let toolbar = plan_toolbar(&input());
        assert_eq!(
            toolbar
                .breadcrumb
                .as_ref()
                .map(BreadcrumbView::text)
                .as_deref(),
            Some("Plans / Plan")
        );
        assert_eq!(toolbar.secondary.len(), 1);
        assert_eq!(toolbar.secondary[0].label, "Copy id");
        // No live run: Cancel run is not offered, Change project is.
        assert_eq!(
            toolbar
                .more
                .iter()
                .map(|a| a.label.as_str())
                .collect::<Vec<_>>(),
            ["Change project"]
        );
        let primary = toolbar.primary.expect("primary");
        assert!(primary.is_split() && primary.action.enabled());
        assert_eq!(primary.action.label, "Start loop");
        assert!(primary.menu[0].label.contains("Claude Code · Auto model"));

        let blocked = plan_toolbar(&ToolbarInput {
            resume_from: Some(3),
            start_block: Some("A run is already in progress"),
            live_run: true,
            cancel_block: None,
            project_block: Some("Offline"),
            ..input()
        });
        let primary = blocked.primary.expect("primary");
        assert_eq!(primary.action.label, "Resume from task 3");
        assert_eq!(
            primary.action.disabled_reason.as_deref(),
            Some("A run is already in progress")
        );
        assert_eq!(blocked.more[0].label, "Cancel run");
        assert!(blocked.more[0].enabled());
        assert_eq!(blocked.more[1].disabled_reason.as_deref(), Some("Offline"));
    }
}
