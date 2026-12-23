//! The task screen's tabbed panel: Output, Changes, Summary and Messages for one task. The plan's detail
//! already knows the task and its summary; the output chunks and the plan messages delivered to the
//! task are read from the daemon when the task opens, and again when its status changes.
//!
//! `output.list` can filter by task, so the output arrives already scoped. `message.list` cannot,
//! so the plan's messages are fetched and the ones delivered to this task are picked client-side.
//!
//! The Summary tab also shows the screenshots recorded for the task (plan 01a26736): the load
//! lists them, and each image is fetched into the image cache (`Controller::attachment_image`)
//! under [`screenshot_key`].

use std::collections::HashMap;

use ot_client::domain::{
    ArtifactId, MessageKind, OutputChunk, PlanId, PlanMessage, TaskId, WorkArtifact, WorkStatus,
};

use crate::common::Tone;
use crate::effect::Effect;
use crate::route_toolbar::{ToolbarActionView, UnderlineTabView};
use crate::run_output::{OutputLineView, line_views};
use crate::task_changes::{self, TaskChangesInput, TaskChangesModel, TaskChangesView};

/// How many output lines the panel draws; earlier ones are counted, not drawn.
pub const OUTPUT_WINDOW: usize = 500;

/// How many chunks one load asks for.
pub(crate) const CHUNK_LIMIT: i64 = 1000;

/// A tab of the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskTab {
    #[default]
    Output,
    Changes,
    Summary,
    Messages,
}

impl TaskTab {
    pub const ALL: [Self; 4] = [Self::Output, Self::Changes, Self::Summary, Self::Messages];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Output => "Output",
            Self::Changes => "Changes",
            Self::Summary => "Summary",
            Self::Messages => "Messages",
        }
    }
}

/// What a load of the panel came back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Loaded {
        generation: u64,
        chunks: Vec<OutputChunk>,
        messages: Vec<PlanMessage>,
        /// The task's `screenshot` artifacts, oldest first.
        screenshots: Vec<WorkArtifact>,
    },
    /// A screenshot asked for with `Effect::LoadScreenshot` is in the image cache (`loaded`), or
    /// could not be fetched.
    ScreenshotLoaded {
        id: ArtifactId,
        loaded: bool,
    },
    LoadFailed {
        generation: u64,
        message: String,
    },
    /// The daemon moved the task to `status` on our request; the app tells the plan's detail.
    StatusSet {
        plan_id: PlanId,
        task_id: TaskId,
        status: WorkStatus,
    },
    /// Changing the task's status by hand failed.
    StatusFailed {
        message: String,
    },
}

/// One plan message delivered to the task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskMessageView {
    /// "Steer" or "Queue".
    pub kind_label: String,
    pub body: String,
    pub created_at_ms: i64,
    pub delivered_at_ms: Option<i64>,
}

/// The key a screenshot's image is kept under in the image cache.
#[must_use]
pub fn screenshot_key(id: ArtifactId) -> String {
    format!("screenshot:{id}")
}

/// One screenshot recorded for the task, for the Summary tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskScreenshotView {
    /// Its key in the image cache (`Controller::attachment_image`).
    pub image_key: String,
    /// The file's name as it was taken, e.g. `rail.png`.
    pub name: String,
    /// Where otd keeps it, for a tooltip.
    pub path: String,
    pub recorded_at_ms: i64,
    /// The image is in the cache: draw it (until then, a placeholder).
    pub loaded: bool,
    /// It could not be fetched (its file is gone): draw the name only.
    pub failed: bool,
}

/// Whether a screenshot's image has arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShotState {
    Loading,
    Loaded,
    Failed,
}

/// What the Output tab says when there is nothing to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelNoticeView {
    pub title: String,
    pub message: String,
    pub tone: Tone,
    /// A way out ("Set back to pending").
    pub action: Option<ToolbarActionView>,
}

/// The panel, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskPanelView {
    pub tab: TaskTab,
    pub tabs: Vec<UnderlineTabView>,
    pub loading: bool,
    /// The newest [`OUTPUT_WINDOW`] lines of the task's output, oldest first.
    pub output: Vec<OutputLineView>,
    /// How many earlier lines are not drawn.
    pub output_hidden: u32,
    /// Why the Output tab is empty, when it is.
    pub output_notice: Option<PanelNoticeView>,
    pub changes: TaskChangesView,
    pub summary: Option<String>,
    /// The screenshots recorded for the task, oldest first (the Summary tab).
    pub screenshots: Vec<TaskScreenshotView>,
    pub messages: Vec<TaskMessageView>,
    /// A load failed: the reason, shown over the tab.
    pub error: Option<String>,
}

/// The state behind [`TaskPanelView`]: which tab, what was loaded, and the rail's sheet.
#[derive(Clone, Debug, Default)]
pub struct TaskPanel {
    tab: TaskTab,
    rail_open: bool,
    chunks: Vec<OutputChunk>,
    messages: Vec<PlanMessage>,
    screenshots: Vec<WorkArtifact>,
    shots: HashMap<ArtifactId, ShotState>,
    task: Option<(PlanId, TaskId)>,
    loading: bool,
    error: Option<String>,
    status_error: Option<String>,
    generation: u64,
    changes: TaskChangesModel,
}

impl TaskPanel {
    /// The device's diff display options, for the review this panel shows.
    pub fn use_diff_options(&mut self, options: crate::diff_options::DiffOptions) {
        self.changes.use_options(options);
    }

    /// New diff display options while the panel is up: hiding whitespace reads the commit again.
    pub fn set_diff_options(&mut self, options: crate::diff_options::DiffOptions) -> Vec<Effect> {
        self.changes.set_options(options)
    }

    /// A task came on screen: forget what the last one loaded and read this one's.
    pub fn open(&mut self, plan_id: PlanId, task_id: TaskId) -> Vec<Effect> {
        if self.task != Some((plan_id, task_id)) {
            self.task = Some((plan_id, task_id));
            self.chunks.clear();
            self.messages.clear();
            self.screenshots.clear();
            self.shots.clear();
            self.error = None;
            self.changes.reset(task_id);
        }
        self.rail_open = false;
        self.status_error = None;
        self.load()
    }

    /// The task on screen changed under us (a status event, a reconnect): read it again, keeping
    /// what is drawn until the answer comes.
    pub fn refresh(&mut self) -> Vec<Effect> {
        if self.task.is_none() {
            return Vec::new();
        }
        self.load()
    }

    fn load(&mut self) -> Vec<Effect> {
        let Some((plan_id, task_id)) = self.task else {
            return Vec::new();
        };
        self.generation += 1;
        self.loading = true;
        let mut effects = vec![Effect::LoadTaskPanel {
            plan_id,
            task_id,
            generation: self.generation,
        }];
        effects.extend(self.load_changes());
        effects
    }

    /// Read the task's commits, while its Changes tab is the one on show: a diff is not worth
    /// reading for every task stepped past.
    fn load_changes(&mut self) -> Vec<Effect> {
        if self.tab == TaskTab::Changes {
            self.changes.load()
        } else {
            Vec::new()
        }
    }

    /// The daemon says a task's commits or comments changed.
    pub fn review_changed(&mut self, task_id: TaskId) -> Vec<Effect> {
        if self.task.is_some_and(|(_, on)| on == task_id) {
            self.load_changes()
        } else {
            Vec::new()
        }
    }

    pub fn changes_event(&mut self, event: task_changes::Event) -> Vec<Effect> {
        self.changes.update(event)
    }

    pub fn changes_input(&mut self, input: TaskChangesInput) -> Vec<Effect> {
        self.changes.input(input)
    }

    /// The task the panel is for.
    #[must_use]
    pub const fn task(&self) -> Option<(PlanId, TaskId)> {
        self.task
    }

    #[must_use]
    pub const fn rail_open(&self) -> bool {
        self.rail_open
    }

    pub const fn set_rail_open(&mut self, open: bool) {
        self.rail_open = open;
    }

    pub fn set_tab(&mut self, tab: TaskTab) -> Vec<Effect> {
        if self.tab == tab {
            return Vec::new();
        }
        self.tab = tab;
        self.load_changes()
    }

    /// The last status change's failure, shown as the screen's banner.
    #[must_use]
    pub fn status_error(&self) -> Option<&str> {
        self.status_error.as_deref()
    }

    pub fn clear_status_error(&mut self) {
        self.status_error = None;
    }

    /// Apply a load's answer; returns the fetches of the screenshots not yet asked for.
    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Loaded {
                generation,
                chunks,
                messages,
                screenshots,
            } if generation == self.generation => {
                self.loading = false;
                self.error = None;
                self.chunks = chunks;
                self.messages = messages;
                self.screenshots = screenshots;
                let mut effects = Vec::new();
                for shot in &self.screenshots {
                    let asked = self.shots.get(&shot.id).copied();
                    if matches!(asked, None | Some(ShotState::Failed)) {
                        self.shots.insert(shot.id, ShotState::Loading);
                        effects.push(Effect::LoadScreenshot { id: shot.id });
                    }
                }
                return effects;
            }
            Event::ScreenshotLoaded { id, loaded } => {
                if let Some(state) = self.shots.get_mut(&id) {
                    *state = if loaded {
                        ShotState::Loaded
                    } else {
                        ShotState::Failed
                    };
                }
            }
            Event::LoadFailed {
                generation,
                message,
            } if generation == self.generation => {
                self.loading = false;
                self.error = Some(message);
            }
            Event::StatusFailed { message } => self.status_error = Some(message),
            Event::StatusSet { .. } => self.status_error = None,
            // An answer to an earlier load.
            Event::Loaded { .. } | Event::LoadFailed { .. } => {}
        }
        Vec::new()
    }

    /// The screenshots as the Summary tab draws them.
    fn screenshot_views(&self) -> Vec<TaskScreenshotView> {
        self.screenshots
            .iter()
            .map(|shot| {
                let path = shot.path.clone().unwrap_or_default();
                let file = path.rsplit('/').next().unwrap_or_default();
                // otd names the copy `<task-id>-<file name>`.
                let name = shot
                    .task_id
                    .and_then(|task| file.strip_prefix(&format!("{task}-")))
                    .unwrap_or(file)
                    .to_owned();
                let state = self.shots.get(&shot.id).copied();
                TaskScreenshotView {
                    image_key: screenshot_key(shot.id),
                    name,
                    path,
                    recorded_at_ms: shot.created_at.0,
                    loaded: state == Some(ShotState::Loaded),
                    failed: state == Some(ShotState::Failed),
                }
            })
            .collect()
    }

    /// The messages delivered to the task on screen.
    fn delivered(&self) -> Vec<TaskMessageView> {
        let Some((_, task_id)) = self.task else {
            return Vec::new();
        };
        self.messages
            .iter()
            .filter(|m| m.delivered_to_task_id == Some(task_id))
            .map(|m| TaskMessageView {
                kind_label: match m.kind {
                    MessageKind::Steer => "Steer".to_owned(),
                    MessageKind::Queue => "Queue".to_owned(),
                },
                body: m.body.clone(),
                created_at_ms: m.created_at.0,
                delivered_at_ms: m.delivered_at.map(|t| t.0),
            })
            .collect()
    }

    /// The panel as drawn. `summary` is the task's; `notice` is what an empty Output says (the
    /// task knows whether it is waiting, running or stalled).
    #[must_use]
    pub fn view(&self, summary: Option<&str>, notice: Option<PanelNoticeView>) -> TaskPanelView {
        let texts: Vec<String> = self
            .chunks
            .iter()
            .flat_map(|c| c.content.lines().map(str::to_owned))
            .collect();
        let hidden = texts.len().saturating_sub(OUTPUT_WINDOW);
        let shown = texts.get(hidden..).unwrap_or_default();
        let messages = self.delivered();
        let summary = summary.map(str::trim).filter(|s| !s.is_empty());
        let count = |n: usize| u32::try_from(n).ok().filter(|n| *n > 0);
        let drafts = self.changes.drafts();
        let tabs = TaskTab::ALL
            .into_iter()
            .map(|tab| {
                let n = match tab {
                    TaskTab::Output => None,
                    TaskTab::Changes => (drafts > 0).then_some(drafts),
                    TaskTab::Summary => count(self.screenshots.len()),
                    TaskTab::Messages => count(messages.len()),
                };
                UnderlineTabView::new(tab.label(), n, tab == self.tab)
            })
            .collect();
        TaskPanelView {
            tab: self.tab,
            tabs,
            loading: self.loading,
            output: line_views(shown, ""),
            output_hidden: u32::try_from(hidden).unwrap_or(u32::MAX),
            output_notice: if texts.is_empty() && !self.loading {
                notice
            } else {
                None
            },
            changes: self.changes.view(),
            summary: summary.map(str::to_owned),
            screenshots: self.screenshot_views(),
            messages,
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{MessageId, MessageStatus, RunId, UnixMillis};

    use super::*;

    fn chunk(plan_id: PlanId, task_id: TaskId, id: i64, content: &str) -> OutputChunk {
        OutputChunk {
            id,
            plan_id,
            task_id: Some(task_id),
            iteration: None,
            content: content.to_owned(),
            created_at: UnixMillis(id),
        }
    }

    fn message(plan_id: PlanId, to: Option<TaskId>, body: &str) -> PlanMessage {
        PlanMessage {
            id: MessageId::new_v7(),
            plan_id,
            kind: MessageKind::Steer,
            body: body.to_owned(),
            task_id: None,
            status: if to.is_some() {
                MessageStatus::Delivered
            } else {
                MessageStatus::Pending
            },
            delivered_to_run_id: to.map(|_| RunId::new_v7()),
            delivered_to_task_id: to,
            created_at: UnixMillis(1),
            delivered_at: to.map(|_| UnixMillis(2)),
        }
    }

    fn loaded(panel: &mut TaskPanel, plan_id: PlanId, task_id: TaskId) {
        let [Effect::LoadTaskPanel { generation, .. }] = panel.open(plan_id, task_id)[..] else {
            panic!("opening asks for one load");
        };
        let _ = panel.update(Event::Loaded {
            generation,
            chunks: vec![
                chunk(plan_id, task_id, 1, "one\ntwo"),
                chunk(plan_id, task_id, 2, "three"),
            ],
            messages: vec![
                message(plan_id, Some(task_id), "use tokens"),
                message(plan_id, Some(TaskId::new_v7()), "someone else's"),
                message(plan_id, None, "still pending"),
            ],
            screenshots: Vec::new(),
        });
    }

    #[test]
    fn output_lines_summary_and_only_this_tasks_messages_arrive() {
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let mut panel = TaskPanel::default();
        loaded(&mut panel, plan_id, task_id);
        let view = panel.view(Some("Done well"), None);
        assert_eq!(view.output.len(), 3);
        assert_eq!(view.summary.as_deref(), Some("Done well"));
        assert_eq!(view.messages.len(), 1);
        assert_eq!(view.messages[0].body, "use tokens");
        assert_eq!(view.tabs[3].count, Some(1));
        assert!(view.output_notice.is_none());
    }

    #[test]
    fn an_answer_to_an_earlier_load_is_ignored_and_a_new_task_clears_the_old() {
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let mut panel = TaskPanel::default();
        loaded(&mut panel, plan_id, task_id);
        let other = TaskId::new_v7();
        let effects = panel.open(plan_id, other);
        assert_eq!(effects.len(), 1);
        assert!(panel.view(None, None).output.is_empty(), "cleared at once");
        let _ = panel.update(Event::Loaded {
            generation: 1,
            chunks: vec![chunk(plan_id, task_id, 9, "stale")],
            messages: Vec::new(),
            screenshots: Vec::new(),
        });
        assert!(panel.view(None, None).output.is_empty());
    }

    #[test]
    fn refreshing_keeps_what_is_drawn_and_an_empty_output_shows_its_notice() {
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let mut panel = TaskPanel::default();
        loaded(&mut panel, plan_id, task_id);
        assert_eq!(panel.refresh().len(), 1);
        assert_eq!(panel.view(None, None).output.len(), 3);

        let mut empty = TaskPanel::default();
        let [Effect::LoadTaskPanel { generation, .. }] = empty.open(plan_id, task_id)[..] else {
            panic!("one load");
        };
        let _ = empty.update(Event::Loaded {
            generation,
            chunks: Vec::new(),
            messages: Vec::new(),
            screenshots: Vec::new(),
        });
        let notice = PanelNoticeView {
            title: "No output yet".to_owned(),
            message: String::new(),
            tone: Tone::Neutral,
            action: None,
        };
        assert_eq!(
            empty.view(None, Some(notice.clone())).output_notice,
            Some(notice)
        );
    }

    #[test]
    fn a_long_output_keeps_the_newest_lines_and_counts_the_rest() {
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let mut panel = TaskPanel::default();
        let [Effect::LoadTaskPanel { generation, .. }] = panel.open(plan_id, task_id)[..] else {
            panic!("one load");
        };
        let body = (0..OUTPUT_WINDOW + 7)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let _ = panel.update(Event::Loaded {
            generation,
            chunks: vec![chunk(plan_id, task_id, 1, &body)],
            messages: Vec::new(),
            screenshots: Vec::new(),
        });
        let view = panel.view(None, None);
        assert_eq!((view.output.len(), view.output_hidden), (OUTPUT_WINDOW, 7));
    }

    #[test]
    fn a_tasks_screenshots_are_fetched_once_and_shown_on_the_summary_tab() {
        use ot_client::domain::{ArtifactKind, RepositoryId};
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let shot = WorkArtifact {
            id: ArtifactId::new_v7(),
            kind: ArtifactKind::Screenshot,
            repository_id: RepositoryId::new_v7(),
            external_key: format!("/data/runs/r/{task_id}-rail.png"),
            sha: None,
            pr_number: None,
            path: Some(format!("/data/runs/r/{task_id}-rail.png")),
            plan_id,
            task_id: Some(task_id),
            run_id: None,
            created_at: UnixMillis(5),
        };
        let mut panel = TaskPanel::default();
        let load = |panel: &mut TaskPanel| {
            let [Effect::LoadTaskPanel { generation, .. }] = panel.refresh()[..] else {
                panic!("one load");
            };
            panel.update(Event::Loaded {
                generation,
                chunks: Vec::new(),
                messages: Vec::new(),
                screenshots: vec![shot.clone()],
            })
        };
        let _ = panel.open(plan_id, task_id);
        assert_eq!(load(&mut panel), [Effect::LoadScreenshot { id: shot.id }]);
        let view = panel.view(None, None);
        assert_eq!(view.tabs[2].count, Some(1), "Summary counts them");
        let drawn = &view.screenshots[..];
        assert_eq!(drawn.len(), 1);
        assert_eq!(drawn[0].name, "rail.png");
        assert_eq!(drawn[0].image_key, screenshot_key(shot.id));
        assert!(!drawn[0].loaded && !drawn[0].failed);
        // A reload while it is on its way does not ask again.
        assert!(load(&mut panel).is_empty());
        let _ = panel.update(Event::ScreenshotLoaded {
            id: shot.id,
            loaded: true,
        });
        assert!(panel.view(None, None).screenshots[0].loaded);
        assert!(load(&mut panel).is_empty());
        // One that failed is asked for again on the next load.
        let _ = panel.update(Event::ScreenshotLoaded {
            id: shot.id,
            loaded: false,
        });
        assert!(panel.view(None, None).screenshots[0].failed);
        assert_eq!(load(&mut panel).len(), 1);
    }

    #[test]
    fn the_changes_are_read_only_while_their_tab_is_on_show() {
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let mut panel = TaskPanel::default();
        loaded(&mut panel, plan_id, task_id);
        assert!(panel.review_changed(task_id).is_empty(), "on Output");
        assert!(matches!(
            panel.set_tab(TaskTab::Changes)[..],
            [Effect::LoadTaskChanges { task_id: asked, .. }] if asked == task_id
        ));
        assert!(panel.set_tab(TaskTab::Changes).is_empty());
        assert_eq!(panel.review_changed(task_id).len(), 1);
        assert!(panel.review_changed(TaskId::new_v7()).is_empty());
        // The tab stays on the next task, whose changes are read with its output.
        assert_eq!(panel.open(plan_id, TaskId::new_v7()).len(), 2);
    }

    #[test]
    fn a_failed_load_and_a_failed_status_are_kept() {
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let mut panel = TaskPanel::default();
        let [Effect::LoadTaskPanel { generation, .. }] = panel.open(plan_id, task_id)[..] else {
            panic!("one load");
        };
        panel.update(Event::LoadFailed {
            generation,
            message: "offline".to_owned(),
        });
        assert_eq!(panel.view(None, None).error.as_deref(), Some("offline"));
        panel.update(Event::StatusFailed {
            message: "nope".to_owned(),
        });
        assert_eq!(panel.status_error(), Some("nope"));
        panel.open(plan_id, task_id);
        assert_eq!(panel.status_error(), None, "opening again clears it");
    }
}
