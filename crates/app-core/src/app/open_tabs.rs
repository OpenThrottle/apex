//! What the tab strip draws for each open tab (plan 01a2785b): the kind of thing it is on, its
//! title and a state dot.
//!
//! Only the active tab has a loaded screen, so every tab's title and state come from what the app
//! tracks for everything: the live plans and threads, the Plans and Threads lists, the loops and
//! the automations. [`TabWatch`] remembers, per tab, the last title found and the state last seen,
//! so a background tab turns to "needs you" or "finished" when its thing changes while nobody
//! looks, and keeps its title when the lists no longer hold the item. Selecting the tab clears
//! both marks: the active tab never shows them.

use ot_client::domain::{
    AutomationId, AutomationRunStatus, ChatAttention, ChatId, ChatListItem, PlanId, TurnStatus,
};

use super::{App, Route, Tab, WindowTab};
use crate::commander::tab_title;
use crate::loops::{StackGroup, StackKey};
use crate::plan_state::{PlanGroup, PlanStateKind, plan_state};
use crate::plans::PlanSnapshot;

/// What a tab is on, for its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTabKind {
    Thread,
    /// A plan, one of its tasks or one of its runs.
    Plan,
    /// A loop or a chain (a stack of the Loops view).
    Loop,
    Automation,
    /// A standalone Browser page (plan 01a27bad).
    Browser,
    /// A list, or another page of a sidebar section (a project, a repository, Settings): drawn
    /// with the section's icon.
    Section {
        section: Tab,
    },
}

/// A tab's state dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTabState {
    /// Nothing new: no dot.
    None,
    /// Working: the active tone, with a halo.
    Running,
    /// Started waiting on the user while the tab was in the background: the warning tone.
    /// Cleared when the tab is selected.
    NeedsYou,
    /// Its run or turn ended while the tab was in the background: the success tone. Cleared when
    /// the tab is selected.
    Finished,
    /// Its last run or turn failed: the danger tone.
    Failed,
}

/// One tab of the strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenTabView {
    /// What `WindowTabInput::Select` and `Close` take.
    pub id: String,
    pub kind: OpenTabKind,
    pub title: String,
    pub state: OpenTabState,
    pub active: bool,
    /// Pinned tabs sit first in the strip, as an icon only.
    pub pinned: bool,
    /// One of two or more selected tabs (⌘- and ⇧-click, plan 01a29ab9): Close Selected Tabs and
    /// ⌘W close them.
    pub selected: bool,
}

/// The window's tabs, in order, for the strip and the narrow window's tabs button.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenTabsView {
    pub tabs: Vec<OpenTabView>,
    /// How many tabs are open: the narrow window's button shows it.
    pub count: u32,
    /// Some tab needs the user: the button's (and the overflow button's) dot.
    pub needs_you: bool,
    /// Two tabs shown side by side, when there is a split.
    pub split: Option<SplitView>,
}

/// A split: two of the window's tabs side by side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitView {
    /// The left pane's tab (the one earlier in the strip).
    pub first: String,
    /// The right pane's tab.
    pub second: String,
    /// The pane last clicked: `first` or `second`. The sidebar and the keys follow it.
    pub focused: String,
    /// ⌥⌘E shows the focused pane alone (plan 01a29ab9), the split kept: pressed again, both show.
    pub maximized: bool,
}

/// What a tab's page is about: what its title and state follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Subject {
    Plan(PlanId),
    /// A thread, or a new one (`None`).
    Thread(Option<ChatId>),
    Loop(StackKey),
    Automation(AutomationId),
    /// A Browser page, by its page id.
    Browser(ChatId),
    /// Any other page, by its route.
    Page(Route),
}

impl Subject {
    fn kind(&self) -> OpenTabKind {
        match self {
            Self::Plan(_) => OpenTabKind::Plan,
            Self::Thread(_) => OpenTabKind::Thread,
            Self::Loop(_) => OpenTabKind::Loop,
            Self::Automation(_) => OpenTabKind::Automation,
            Self::Browser(_) => OpenTabKind::Browser,
            Self::Page(route) => OpenTabKind::Section {
                section: route.tab(),
            },
        }
    }

    /// The title while nothing better is known.
    fn fallback_title(&self) -> String {
        match self {
            Self::Plan(_) => "Plan".to_owned(),
            Self::Thread(Some(_)) => "Thread".to_owned(),
            Self::Thread(None) => "New thread".to_owned(),
            Self::Loop(_) => "Loop".to_owned(),
            Self::Automation(_) => "Automation".to_owned(),
            Self::Browser(_) => super::BROWSER_PAGE_TITLE.to_owned(),
            Self::Page(Route::ProjectEditor) => "Project".to_owned(),
            Self::Page(Route::AutomationEditor) => "Automation".to_owned(),
            Self::Page(route) => tab_title(route.tab()).to_owned(),
        }
    }
}

/// What the app knows a tab's thing is doing now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Live {
    Running,
    NeedsYou,
    Failed,
    /// Nothing going on.
    Idle,
}

/// What a tab remembers between events to draw its title and state.
#[derive(Debug, Default)]
pub(super) struct TabWatch {
    /// What the marks below are about; a tab that moves elsewhere starts over.
    subject: Option<Subject>,
    /// The last title found for `subject`.
    title: Option<String>,
    /// The state last seen; `None` until anything was known.
    seen: Option<Live>,
    needs_you: bool,
    finished: bool,
}

impl TabWatch {
    /// Take in what the tab's thing is doing now; `active` is whether the tab is on screen.
    fn observe(
        &mut self,
        subject: Subject,
        title: Option<String>,
        live: Option<Live>,
        active: bool,
    ) {
        if self.subject.as_ref() != Some(&subject) {
            *self = Self {
                subject: Some(subject),
                ..Self::default()
            };
        }
        if title.is_some() {
            self.title = title;
        }
        let Some(now) = live else {
            // Nothing known now: keep what was seen, and the marks.
            if active {
                (self.needs_you, self.finished) = (false, false);
            }
            return;
        };
        if active {
            (self.needs_you, self.finished) = (false, false);
        } else {
            let before = self.seen;
            match now {
                Live::NeedsYou => self.needs_you |= before != Some(Live::NeedsYou),
                Live::Running => {
                    self.needs_you = false;
                    self.finished = false;
                }
                Live::Idle => {
                    self.needs_you = false;
                    self.finished |= before == Some(Live::Running);
                }
                Live::Failed => {
                    self.needs_you = false;
                    self.finished = false;
                }
            }
        }
        self.seen = Some(now);
    }

    fn state(&self, live: Option<Live>, active: bool) -> OpenTabState {
        let live = live.or(self.seen);
        match live {
            Some(Live::Failed) => OpenTabState::Failed,
            _ if !active && self.needs_you => OpenTabState::NeedsYou,
            Some(Live::Running) => OpenTabState::Running,
            _ if !active && self.finished => OpenTabState::Finished,
            _ => OpenTabState::None,
        }
    }
}

/// A thread's state from its list row.
fn thread_live(item: &ChatListItem) -> Live {
    if item.attention.is_waiting() {
        Live::NeedsYou
    } else if item.running || item.attention == ChatAttention::Working {
        Live::Running
    } else if matches!(
        item.detail.latest_turn,
        Some(TurnStatus::Failed | TurnStatus::Interrupted)
    ) {
        Live::Failed
    } else {
        Live::Idle
    }
}

/// A plan's state from its row. `live` is whether the row is fresh about the plan running: a
/// list row may be older than the live plans, which alone say what is in progress.
fn plan_live(row: &PlanSnapshot, live: bool) -> Live {
    let state = plan_state(row);
    match state.kind {
        PlanStateKind::Failed => Live::Failed,
        _ if state.group == PlanGroup::NeedsYou => Live::NeedsYou,
        PlanStateKind::Running if live => Live::Running,
        _ => Live::Idle,
    }
}

impl App {
    /// What `tab` is on; `active` is whether it is the tab on screen.
    fn tab_subject(&self, tab: &WindowTab, active: bool) -> Subject {
        let route = tab.stack.last().cloned().unwrap_or(Route::Plans);
        let thread = if active {
            self.thread_on_show()
        } else {
            tab.thread
        };
        match route {
            Route::Detail(plan_id) | Route::Task { plan_id, .. } | Route::Run { plan_id, .. } => {
                Subject::Plan(plan_id)
            }
            Route::Chat => Subject::Thread(thread.flatten()),
            Route::Chats => match thread {
                Some(Some(id)) => Subject::Thread(Some(id)),
                _ => Subject::Page(Route::Chats),
            },
            Route::LoopDetail(key) => Subject::Loop(key),
            Route::Automation(id)
            | Route::AutomationRun {
                automation_id: id, ..
            } => Subject::Automation(id),
            Route::Browser(id) => Subject::Browser(id),
            route => Subject::Page(route),
        }
    }

    /// The title the app knows for `subject` now; `active` lets the screen on show answer.
    fn subject_title(&self, subject: &Subject, active: bool) -> Option<String> {
        match subject {
            Subject::Plan(plan_id) => self.known_plan_title(*plan_id).or_else(|| {
                self.live_plans
                    .row(*plan_id)
                    .map(|row| row.plan.title.clone())
            }),
            Subject::Thread(None) => None,
            Subject::Thread(Some(id)) => self
                .chat_list
                .chat(*id)
                .or_else(|| self.live_threads.row(*id))
                .map(|item| item.chat.title.clone())
                .or_else(|| {
                    let conversation = self.conversation.as_ref()?;
                    let chat = conversation.chat().filter(|c| c.id == *id)?;
                    Some(chat.title.clone())
                })
                .filter(|title| !title.is_empty()),
            Subject::Loop(key) => self.loops.stack_title(*key),
            Subject::Automation(id) => self.automations.name_of(*id).map(str::to_owned),
            Subject::Browser(id) => self.known_browser_page_title(*id),
            Subject::Page(route) => match route {
                Route::Project(id) => self.catalog.project(*id).map(|p| p.project.name.clone()),
                Route::Repository(id)
                | Route::Skill {
                    repository_id: id, ..
                } => self.catalog.repository(*id).map(|r| r.name.clone()),
                Route::SkillPage(name) => Some(name.clone()),
                Route::Issue { key, .. } => Some(key.clone()),
                Route::PullRequest { number, .. } => Some(format!("PR #{number}")),
                Route::AutomationRuns(filter) => Some(filter.title()),
                Route::ProjectEditor if active => self.editor.as_ref().map(|e| e.title()),
                Route::AutomationEditor if active => {
                    self.automation_editor.as_ref().map(|e| e.title())
                }
                Route::ProjectEditor | Route::AutomationEditor => None,
                route => Some(tab_title(route.tab()).to_owned()),
            },
        }
    }

    /// What the app knows `subject` is doing now; `None` when it does not know.
    fn subject_live(&self, subject: &Subject) -> Option<Live> {
        match subject {
            Subject::Plan(plan_id) => {
                if let Some(row) = self.live_plans.row(*plan_id) {
                    return Some(plan_live(row, true));
                }
                let listed = self.plans.row(*plan_id).map(|row| plan_live(row, false));
                // The live plans hold every plan in progress: one they do not hold is not.
                listed.or_else(|| self.live_plans.loaded().then_some(Live::Idle))
            }
            Subject::Thread(None) => None,
            Subject::Thread(Some(id)) => self
                .chat_list
                .chat(*id)
                .or_else(|| self.live_threads.row(*id))
                .map(thread_live),
            Subject::Loop(key) => self
                .loops
                .stack_state(*key)
                .map(|(group, failed)| match group {
                    _ if failed => Live::Failed,
                    StackGroup::NeedsYou => Live::NeedsYou,
                    StackGroup::Running => Live::Running,
                    StackGroup::NotStarted | StackGroup::Recent => Live::Idle,
                }),
            Subject::Automation(id) => {
                let item = self.automations.item(*id)?;
                Some(match item.last_run.as_ref().map(|run| run.status) {
                    Some(AutomationRunStatus::Queued | AutomationRunStatus::Running) => {
                        Live::Running
                    }
                    Some(AutomationRunStatus::Waiting) => Live::NeedsYou,
                    Some(AutomationRunStatus::Failed | AutomationRunStatus::Interrupted) => {
                        Live::Failed
                    }
                    _ => Live::Idle,
                })
            }
            Subject::Browser(_) | Subject::Page(_) => Some(Live::Idle),
        }
    }

    /// After every event: each tab takes in what its thing is doing, so a background tab
    /// notices it start waiting or finish, and the active one clears its marks.
    pub(super) fn watch_open_tabs(&mut self) {
        let subject = self.tab_subject(&self.tab, true);
        let title = self.subject_title(&subject, true);
        let live = self.subject_live(&subject);
        self.tab.watch.observe(subject, title, live, true);
        let seen: Vec<_> = self
            .window_tabs
            .others()
            .map(|tab| {
                let subject = self.tab_subject(tab, false);
                let title = self.subject_title(&subject, false);
                let live = self.subject_live(&subject);
                (subject, title, live)
            })
            .collect();
        for (tab, (subject, title, live)) in self.window_tabs.others_mut().zip(seen) {
            tab.watch.observe(subject, title, live, false);
        }
    }

    fn open_tab_view(&self, tab: &WindowTab, active: bool) -> OpenTabView {
        let subject = self.tab_subject(tab, active);
        let watched = tab.watch.subject.as_ref() == Some(&subject);
        let title = self
            .subject_title(&subject, active)
            .or_else(|| watched.then(|| tab.watch.title.clone()).flatten())
            .unwrap_or_else(|| subject.fallback_title());
        let live = self.subject_live(&subject);
        let state = if watched {
            tab.watch.state(live, active)
        } else {
            TabWatch::default().state(live, active)
        };
        OpenTabView {
            id: tab.id.to_string(),
            kind: subject.kind(),
            title,
            state,
            active,
            pinned: tab.pinned,
            selected: self.window_tabs.is_selected(tab.id),
        }
    }

    /// The strip: every tab in order.
    pub(super) fn open_tabs_view(&self) -> OpenTabsView {
        let mut tabs: Vec<OpenTabView> = self
            .window_tabs
            .others()
            .map(|tab| self.open_tab_view(tab, false))
            .collect();
        let at = self.window_tabs.active_index().min(tabs.len());
        tabs.insert(at, self.open_tab_view(&self.tab, true));
        let split = self.window_tabs.split().and_then(|beside| {
            let active = self.tab.id;
            let beside = beside.to_string();
            let active_at = tabs.iter().position(|t| t.active)?;
            let beside_at = tabs.iter().position(|t| t.id == beside)?;
            let (first, second) = if beside_at < active_at {
                (beside, active.to_string())
            } else {
                (active.to_string(), beside)
            };
            Some(SplitView {
                first,
                second,
                focused: active.to_string(),
                maximized: self.window_tabs.maximized() == Some(active),
            })
        });
        OpenTabsView {
            split,
            count: u32::try_from(tabs.len()).unwrap_or(u32::MAX),
            needs_you: tabs.iter().any(|t| t.state == OpenTabState::NeedsYou),
            tabs,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatAttention, ChatListItem, TaskId, TurnStatus, WorkStatus};

    use super::{OpenTabKind, OpenTabState, OpenTabView};
    use crate::app::{App, AppConfig, Event, Intent, Tab, WindowTabInput as Input};
    use crate::chat_list;
    use crate::connection::ConnectionEvent;
    use crate::plans::PlanSnapshot;
    use crate::sidebar;
    use crate::testing::plan;

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn intent(app: &mut App, intent: Intent) {
        app.update(Event::Intent(intent));
    }

    fn tabs(app: &mut App, input: Input) {
        intent(app, Intent::WindowTab { input });
    }

    fn select(app: &mut App, id: u64) {
        tabs(app, Input::Select { id: id.to_string() });
    }

    fn open_section(app: &mut App, tab: Tab) {
        intent(app, Intent::OpenTab { tab });
    }

    /// The tab `id` as the strip draws it.
    fn tab(app: &App, id: u64) -> OpenTabView {
        let view = app.view().open_tabs;
        let found = view.tabs.into_iter().find(|t| t.id == id.to_string());
        found.unwrap_or_else(|| panic!("no tab {id}"))
    }

    /// The thread feed says `item` changed.
    fn thread_changed(app: &mut App, item: &ChatListItem) {
        let generation = app.chat_list.sub_generation();
        app.update(Event::ChatList(chat_list::Event::Changed {
            generation,
            item: item.clone(),
        }));
    }

    fn running_plan(title: &str) -> PlanSnapshot {
        PlanSnapshot {
            plan: plan(title, WorkStatus::InProgress, 1),
            tasks: vec![
                (TaskId::new_v7(), WorkStatus::InProgress),
                (TaskId::new_v7(), WorkStatus::Pending),
            ],
            task_titles: vec![String::new(); 2],
            in_review: Vec::new(),
            queued: None,
            latest_run: None,
        }
    }

    /// A read of the live plans answers with `items`.
    fn live_plans(app: &mut App, generation: u64, items: Vec<PlanSnapshot>) {
        app.update(Event::LivePlans(sidebar::Event::Loaded {
            generation,
            page: ot_client::PlanPage {
                page: ot_client::Page { items, next: None },
                counts: Vec::new(),
            },
        }));
    }

    /// Tab 1 on the thread `item`, in the background behind tab 2 on Usage.
    fn thread_behind(item: &ChatListItem) -> App {
        let mut app = app();
        thread_changed(&mut app, item);
        let chat_id = Some(item.chat.id.to_string());
        intent(&mut app, Intent::OpenChat { chat_id });
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Usage);
        app
    }

    #[test]
    fn a_tab_shows_its_plans_or_threads_title_and_a_list_its_name() {
        let app = app();
        assert_eq!(app.view().open_tabs.count, 1);
        let only = tab(&app, 1);
        assert_eq!(
            (only.kind, only.title.as_str(), only.active),
            (
                OpenTabKind::Section {
                    section: Tab::Plans
                },
                "Plans",
                true
            )
        );

        let item = chat_list::tests::item("Fix the flaky test", 1, false, false);
        let mut app = thread_behind(&item);
        let thread = tab(&app, 1);
        assert_eq!(
            (thread.kind, thread.title.as_str(), thread.active),
            (OpenTabKind::Thread, "Fix the flaky test", false)
        );
        let usage = tab(&app, 2);
        assert_eq!(usage.title, "Usage");
        assert!(usage.active);

        app.update(Event::StatusSubscribed);
        let row = running_plan("Tabs in one window");
        let plan_id = row.plan.id;
        live_plans(&mut app, 1, vec![row]);
        let plan_id = plan_id.to_string();
        intent(&mut app, Intent::OpenPlan { plan_id });
        tabs(&mut app, Input::New);
        let plan = tab(&app, 2);
        assert_eq!(
            (plan.kind, plan.title.as_str()),
            (OpenTabKind::Plan, "Tabs in one window")
        );
        assert_eq!(app.view().open_tabs.count, 3);
    }

    #[test]
    fn a_tab_keeps_its_last_title_when_no_list_has_its_item_any_more() {
        let mut app = app();
        app.update(Event::StatusSubscribed);
        let row = running_plan("Tabs in one window");
        let plan_id = row.plan.id.to_string();
        live_plans(&mut app, 1, vec![row]);
        intent(&mut app, Intent::OpenPlan { plan_id });
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Usage);
        app.update(Event::LivePlans(sidebar::Event::Refresh));
        live_plans(&mut app, 2, Vec::new());
        assert_eq!(tab(&app, 1).title, "Tabs in one window");
    }

    #[test]
    fn a_background_thread_that_starts_waiting_needs_you_until_its_tab_is_selected() {
        let mut item = chat_list::tests::item("Ask me", 1, false, true);
        let mut app = thread_behind(&item);
        assert_eq!(tab(&app, 1).state, OpenTabState::Running);
        assert!(!app.view().open_tabs.needs_you);

        item.running = false;
        item.attention = ChatAttention::NeedsApproval;
        thread_changed(&mut app, &item);
        assert_eq!(tab(&app, 1).state, OpenTabState::NeedsYou);
        assert!(app.view().open_tabs.needs_you, "the tabs button's dot");

        select(&mut app, 1);
        assert_eq!(
            tab(&app, 1).state,
            OpenTabState::None,
            "the page on screen shows it"
        );
        assert!(!app.view().open_tabs.needs_you);
        select(&mut app, 2);
        assert_eq!(tab(&app, 1).state, OpenTabState::None, "seen: cleared");
    }

    #[test]
    fn the_active_tab_never_shows_needs_you_or_finished_for_its_own_page() {
        let mut item = chat_list::tests::item("On screen", 1, false, true);
        let mut app = app();
        thread_changed(&mut app, &item);
        let chat_id = Some(item.chat.id.to_string());
        intent(&mut app, Intent::OpenChat { chat_id });
        assert_eq!(tab(&app, 1).state, OpenTabState::Running);

        item.running = false;
        item.attention = ChatAttention::NeedsInput;
        thread_changed(&mut app, &item);
        assert_eq!(tab(&app, 1).state, OpenTabState::None);
        item.attention = ChatAttention::Idle;
        thread_changed(&mut app, &item);
        assert_eq!(tab(&app, 1).state, OpenTabState::None);

        // Left after it was seen: nothing new.
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Usage);
        assert_eq!(tab(&app, 1).state, OpenTabState::None);
    }

    #[test]
    fn a_background_thread_whose_turn_ends_is_finished_until_its_tab_is_selected() {
        let mut item = chat_list::tests::item("Working", 1, false, true);
        let mut app = thread_behind(&item);
        item.running = false;
        item.attention = ChatAttention::Idle;
        item.detail.latest_turn = Some(TurnStatus::Completed);
        thread_changed(&mut app, &item);
        assert_eq!(tab(&app, 1).state, OpenTabState::Finished);
        assert!(!app.view().open_tabs.needs_you);

        select(&mut app, 1);
        assert_eq!(tab(&app, 1).state, OpenTabState::None);
        select(&mut app, 2);
        assert_eq!(tab(&app, 1).state, OpenTabState::None, "cleared once seen");

        item.running = true;
        item.attention = ChatAttention::Working;
        thread_changed(&mut app, &item);
        assert_eq!(tab(&app, 1).state, OpenTabState::Running, "working again");
    }

    #[test]
    fn a_background_thread_whose_turn_failed_shows_it() {
        let mut item = chat_list::tests::item("Breaks", 1, false, true);
        let mut app = thread_behind(&item);
        item.running = false;
        item.attention = ChatAttention::Idle;
        item.detail.latest_turn = Some(TurnStatus::Failed);
        thread_changed(&mut app, &item);
        assert_eq!(tab(&app, 1).state, OpenTabState::Failed);
        select(&mut app, 1);
        assert_eq!(
            tab(&app, 1).state,
            OpenTabState::Failed,
            "a failure stays until something else happens"
        );
    }

    #[test]
    fn a_background_plan_whose_run_ends_is_finished_until_its_tab_is_selected() {
        let mut app = app();
        app.update(Event::StatusSubscribed);
        let row = running_plan("Runs");
        let plan_id = row.plan.id.to_string();
        live_plans(&mut app, 1, vec![row]);
        intent(&mut app, Intent::OpenPlan { plan_id });
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Usage);
        assert_eq!(tab(&app, 1).state, OpenTabState::Running);

        // No longer in progress: the live plans read again without it.
        app.update(Event::LivePlans(sidebar::Event::Refresh));
        live_plans(&mut app, 2, Vec::new());
        assert_eq!(tab(&app, 1).state, OpenTabState::Finished);
        select(&mut app, 1);
        assert_eq!(tab(&app, 1).state, OpenTabState::None);
    }

    #[test]
    fn a_list_tab_has_no_state() {
        let mut app = app();
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Repositories);
        let list = tab(&app, 2);
        assert_eq!(
            (list.kind, list.title.as_str(), list.state),
            (
                OpenTabKind::Section {
                    section: Tab::Repositories
                },
                "Repositories",
                OpenTabState::None
            )
        );
        assert_eq!(tab(&app, 1).state, OpenTabState::None);
    }
}
