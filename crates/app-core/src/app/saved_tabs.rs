//! The tabs kept between launches (plan 01a2785b): turning the window's tabs into the file's
//! shape ([`crate::window_tabs_file`]) and back, and sending a restored tab whose plan, thread,
//! automation, project or repository turns out gone back to the list it belonged to.

use std::str::FromStr;

use ot_client::domain::{ChatId, PlanId};

use super::window_tabs::{WindowTab, WindowTabs, stack_plan};
use super::{App, History, HistoryEntry, Route};
use crate::effect::Effect;
use crate::loops::StackKey;
use crate::plan_layout::PlanTab;
use crate::settings::SettingsPage;
use crate::window_tabs_file::{
    SavedHistory, SavedRoute, SavedStep, SavedTab, SavedThread, SavedWindow, SavedWindows, VERSION,
};

/// `route` as saved; `None` for a screen that is never gone back to (the editors).
fn save_route(route: &Route) -> Option<SavedRoute> {
    Some(match route {
        Route::Plans => SavedRoute::Plans,
        Route::Detail(plan_id) => SavedRoute::Plan {
            plan_id: plan_id.to_string(),
        },
        Route::Task { plan_id, task_id } => SavedRoute::Task {
            plan_id: plan_id.to_string(),
            task_id: task_id.to_string(),
        },
        Route::Run { plan_id, run_id } => SavedRoute::Run {
            plan_id: plan_id.to_string(),
            run_id: run_id.map(|id| id.to_string()),
        },
        Route::Projects => SavedRoute::Projects,
        Route::Project(id) => SavedRoute::Project {
            project_id: id.to_string(),
        },
        Route::Repositories => SavedRoute::Repositories,
        Route::Repository(id) => SavedRoute::Repository {
            repository_id: id.to_string(),
        },
        Route::Skill {
            repository_id,
            path,
        } => SavedRoute::Skill {
            repository_id: repository_id.to_string(),
            path: path.clone(),
        },
        Route::Skills => SavedRoute::Skills,
        Route::SkillPage(name) => SavedRoute::SkillPage { name: name.clone() },
        Route::Issues => SavedRoute::Issues,
        Route::PullRequests => SavedRoute::PullRequests,
        Route::PullRequest {
            repository_id,
            number,
        } => SavedRoute::PullRequest {
            repository_id: repository_id.to_string(),
            number: *number,
        },
        Route::Issue { repository_id, key } => SavedRoute::Issue {
            repository_id: repository_id.to_string(),
            key: key.clone(),
        },
        Route::Search => SavedRoute::Search,
        Route::Usage => SavedRoute::Usage,
        Route::Loops => SavedRoute::Loops,
        Route::LoopDetail(key) => SavedRoute::LoopDetail { stack_id: key.id() },
        Route::Settings(page) => SavedRoute::Settings {
            page: page.id().to_owned(),
        },
        Route::Chats => SavedRoute::Threads,
        Route::Chat => SavedRoute::Thread,
        Route::Automations => SavedRoute::Automations,
        Route::Automation(id) => SavedRoute::Automation {
            automation_id: id.to_string(),
        },
        Route::AutomationRun {
            automation_id,
            run_id,
        } => SavedRoute::AutomationRun {
            automation_id: automation_id.to_string(),
            run_id: run_id.to_string(),
        },
        Route::AutomationRuns(filter) => SavedRoute::AutomationRuns {
            filter: filter.clone(),
        },
        Route::Browser(id) => SavedRoute::Browser {
            page_id: id.to_string(),
        },
        Route::ProjectEditor | Route::AutomationEditor => return None,
    })
}

fn parse<T: FromStr>(text: &str) -> Option<T> {
    text.parse().ok()
}

/// The route `saved` names; `None` when an id in it does not parse.
fn load_route(saved: &SavedRoute) -> Option<Route> {
    Some(match saved {
        SavedRoute::Plans => Route::Plans,
        SavedRoute::Plan { plan_id } => Route::Detail(parse(plan_id)?),
        SavedRoute::Task { plan_id, task_id } => Route::Task {
            plan_id: parse(plan_id)?,
            task_id: parse(task_id)?,
        },
        SavedRoute::Run { plan_id, run_id } => Route::Run {
            plan_id: parse(plan_id)?,
            run_id: match run_id {
                Some(id) => Some(parse(id)?),
                None => None,
            },
        },
        SavedRoute::Projects => Route::Projects,
        SavedRoute::Project { project_id } => Route::Project(parse(project_id)?),
        SavedRoute::Repositories => Route::Repositories,
        SavedRoute::Repository { repository_id } => Route::Repository(parse(repository_id)?),
        SavedRoute::Skill {
            repository_id,
            path,
        } => Route::Skill {
            repository_id: parse(repository_id)?,
            path: path.clone(),
        },
        SavedRoute::Skills => Route::Skills,
        SavedRoute::SkillPage { name } => Route::SkillPage(name.clone()),
        SavedRoute::Issues => Route::Issues,
        SavedRoute::PullRequests => Route::PullRequests,
        SavedRoute::PullRequest {
            repository_id,
            number,
        } => Route::PullRequest {
            repository_id: parse(repository_id)?,
            number: *number,
        },
        SavedRoute::Issue { repository_id, key } => Route::Issue {
            repository_id: parse(repository_id)?,
            key: key.clone(),
        },
        SavedRoute::Search => Route::Search,
        SavedRoute::Usage => Route::Usage,
        SavedRoute::Loops => Route::Loops,
        SavedRoute::LoopDetail { stack_id } => Route::LoopDetail(StackKey::parse(stack_id)?),
        SavedRoute::Settings { page } => Route::Settings(
            SettingsPage::ALL
                .into_iter()
                .find(|p| p.id() == page)
                .unwrap_or_default(),
        ),
        SavedRoute::Threads => Route::Chats,
        SavedRoute::Thread => Route::Chat,
        SavedRoute::Automations => Route::Automations,
        SavedRoute::Automation { automation_id } => Route::Automation(parse(automation_id)?),
        SavedRoute::AutomationRun {
            automation_id,
            run_id,
        } => Route::AutomationRun {
            automation_id: parse(automation_id)?,
            run_id: parse(run_id)?,
        },
        SavedRoute::AutomationRuns { filter } => Route::AutomationRuns(filter.clone()),
        SavedRoute::Browser { page_id } => Route::Browser(parse(page_id)?),
    })
}

/// A stack as saved: the editors left out, so a tab on one is saved as the screen under it. A
/// stack of nothing but an editor is saved as its section's list.
fn save_stack(stack: &[Route]) -> Vec<SavedRoute> {
    let saved: Vec<SavedRoute> = stack.iter().filter_map(save_route).collect();
    if saved.is_empty()
        && let Some(root) = stack.first().and_then(|r| save_route(&r.tab().root()))
    {
        return vec![root];
    }
    saved
}

/// A saved stack, up to the first route that no longer parses. One left empty is Plans.
fn load_stack(saved: &[SavedRoute]) -> Vec<Route> {
    let mut stack: Vec<Route> = saved.iter().map_while(load_route).collect();
    if stack.is_empty() {
        stack.push(Route::Plans);
    }
    stack
}

const fn on_threads(stack: &[Route]) -> bool {
    matches!(stack.last(), Some(Route::Chats | Route::Chat))
}

fn save_tab(
    tab: &WindowTab,
    thread: Option<Option<ChatId>>,
    plan_tab: Option<(PlanId, PlanTab)>,
) -> SavedTab {
    let on_settings = matches!(tab.stack.last(), Some(Route::Settings(_)));
    SavedTab {
        stack: save_stack(&tab.stack),
        thread: thread
            .filter(|_| on_threads(&tab.stack))
            .map(|chat_id| SavedThread {
                chat_id: chat_id.map(|id| id.to_string()),
            }),
        settings_return: if on_settings {
            tab.settings_return.iter().filter_map(save_route).collect()
        } else {
            Vec::new()
        },
        pinned: tab.pinned,
        plan_tab: plan_tab
            .map(|(_, tab)| tab)
            .filter(|tab| *tab != PlanTab::default()),
        history: None,
    }
}

/// History steps as moved between windows. An editor's stack is never in the history.
fn save_steps(list: &[HistoryEntry]) -> Vec<SavedStep> {
    list.iter()
        .map(|entry| SavedStep {
            stack: save_stack(&entry.stack),
            scroll: entry.scroll,
            plan_tab: entry.plan_tab,
        })
        .collect()
}

/// Steps moved in from another window, each up to the first route that no longer parses.
fn load_steps(saved: &[SavedStep]) -> Vec<HistoryEntry> {
    saved
        .iter()
        .map(|step| HistoryEntry {
            stack: load_stack(&step.stack),
            scroll: step.scroll,
            plan_tab: step.plan_tab,
        })
        .collect()
}

/// `tab` as it moves to another window: as saved, with its back and forward.
/// Its thread and plan sub-tab are the ones noted on it when it was left.
pub(super) fn moving_tab(tab: &WindowTab, thread: Option<Option<ChatId>>) -> SavedTab {
    SavedTab {
        history: Some(SavedHistory {
            back: save_steps(&tab.history.back),
            forward: save_steps(&tab.history.forward),
        }),
        ..save_tab(tab, thread, tab.plan_tab)
    }
}

/// A tab from `saved`: brought back at launch, opened on in a new window, or moved in from
/// another window with its history.
pub(super) fn load_tab(id: u64, saved: &SavedTab) -> WindowTab {
    let mut tab = WindowTab::on(id, load_stack(&saved.stack));
    tab.restored = true;
    tab.pinned = saved.pinned;
    tab.plan_tab =
        stack_plan(&tab.stack).map(|plan_id| (plan_id, saved.plan_tab.unwrap_or_default()));
    if let Some(history) = &saved.history {
        tab.history = History {
            back: load_steps(&history.back),
            forward: load_steps(&history.forward),
            ..History::default()
        };
    }
    if on_threads(&tab.stack) {
        tab.thread = saved
            .thread
            .as_ref()
            .map(|t| t.chat_id.as_deref().and_then(parse::<ChatId>));
    }
    if matches!(tab.stack.last(), Some(Route::Settings(_))) {
        tab.settings_return = saved.settings_return.iter().map_while(load_route).collect();
    }
    tab
}

impl App {
    /// The window's tabs as the file keeps them.
    pub(super) fn saved_tabs(&self) -> SavedWindows {
        let mut tabs: Vec<SavedTab> = self
            .window_tabs
            .others()
            .map(|tab| save_tab(tab, tab.thread, tab.plan_tab))
            .collect();
        let active = self.window_tabs.active_index();
        tabs.insert(
            active,
            save_tab(&self.tab, self.thread_on_show(), self.plan_tab_on_show()),
        );
        let split = self.window_tabs.split().and_then(|beside| {
            self.window_tabs
                .ids(self.tab.id)
                .iter()
                .position(|id| *id == beside)
        });
        SavedWindows {
            version: VERSION,
            windows: vec![SavedWindow {
                tabs,
                active,
                sidebar_hidden: self.sidebar_hidden,
                sidebar_width: self.sidebar_width,
                split,
                ..SavedWindow::default()
            }],
            last_used: 0,
        }
    }

    /// The window's tabs as the file keeps them, for the other windows of a group to find the
    /// tab that shows a thread (plan 01a2785b).
    pub fn saved_window(&self) -> SavedWindow {
        self.saved_tabs()
            .windows
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    /// The active tab as the file keeps it: what a new window opened from this one starts on.
    pub fn active_saved_tab(&self) -> SavedTab {
        save_tab(&self.tab, self.thread_on_show(), self.plan_tab_on_show())
    }

    /// `target` as one saved tab, with the stack it would get in a new tab: what a new window
    /// opened on it starts with (Open in New Window), and what another window's tabs are
    /// compared with.
    pub(super) fn saved_tab_of(&self, target: &super::TabTarget) -> Option<SavedTab> {
        let place = self.place_of(target)?;
        let tab = WindowTab::on(0, place.stack);
        Some(save_tab(&tab, place.thread, tab.plan_tab))
    }

    /// The tabs changed since they were last handed out to be saved: keep the change for
    /// [`App::take_tabs_to_save`].
    pub(super) fn note_tabs_changed(&mut self) {
        let saved = self.saved_tabs();
        if saved != self.tabs_saved {
            self.tabs_saved = saved.clone();
            self.tabs_to_save = Some(saved);
        }
    }

    /// The tabs to write, when they changed since this was last asked. The driver saves them
    /// (debounced) in the cache folder.
    pub fn take_tabs_to_save(&mut self) -> Option<SavedWindows> {
        self.tabs_to_save.take()
    }

    /// Bring back a window's tabs and sidebar from the last launch (the one used last, when the
    /// file holds several), before anything is loaded: the active tab's screen is built from the
    /// cache, and loads once the daemon answers.
    pub(super) fn restore_tabs(&mut self, saved: SavedWindows) {
        let Some(window) = saved.last_used().cloned() else {
            return;
        };
        self.sidebar_hidden = window.sidebar_hidden;
        self.sidebar_width = window.sidebar_width.map(super::clamp_sidebar_width);
        let mut tabs: Vec<WindowTab> = (1..)
            .zip(&window.tabs)
            .map(|(id, saved)| load_tab(id, saved))
            .collect();
        if tabs.is_empty() {
            return;
        }
        let next_id = u64::try_from(tabs.len()).map_or(u64::MAX, |n| n + 1);
        let active = window.active.min(tabs.len() - 1);
        self.tab = tabs.remove(active);
        self.window_tabs = WindowTabs::restored(tabs, active, next_id);
        // Tab ids are positions from 1: a split whose tab is gone shows the one alone.
        let beside = window
            .split
            .filter(|at| *at != active && *at < window.tabs.len())
            .and_then(|at| u64::try_from(at + 1).ok());
        self.window_tabs.set_split(beside);
        if self.tab.stack == [Route::Plans] {
            // Where a launch starts anyway.
            return;
        }
        // Offline here: this only builds the screens, and the reload once connected loads them.
        if let Some(thread) = self.tab.thread.filter(|_| on_threads(&self.tab.stack)) {
            let _ = self.show_conversation(thread);
        }
        let _ = self.enter();
    }

    /// The active tab was restored and something on it turned out gone: drop that screen and
    /// those above it (a stack left empty is the section's list), or show a new thread in place
    /// of a deleted one. Returns whether the stack moved, and the effects of entering it.
    pub(super) fn leave_missing_restored(&mut self) -> (bool, Vec<Effect>) {
        if !self.tab.restored {
            return (false, Vec::new());
        }
        if let Some(at) = self.tab.stack.iter().position(|r| self.is_gone(r)) {
            let fallback = self.tab.stack[at].tab().root();
            self.tab.stack.truncate(at);
            if self.tab.stack.is_empty() {
                self.tab.stack.push(fallback);
            }
            // The gone screen is no step to go back to.
            self.tab.history.moved = true;
            return (true, self.enter());
        }
        let thread_gone = on_threads(&self.tab.stack)
            && self.conversation_plan.is_none()
            && self
                .conversation
                .as_ref()
                .is_some_and(|c| c.chat_id().is_some() && c.is_not_found());
        if thread_gone {
            self.tab.thread = Some(None);
            return (false, self.show_conversation(None));
        }
        (false, Vec::new())
    }

    /// The daemon said what `route` shows does not exist.
    fn is_gone(&self, route: &Route) -> bool {
        let catalog_says = !self.catalog.is_stale();
        match route {
            Route::Detail(id)
            | Route::Task { plan_id: id, .. }
            | Route::Run { plan_id: id, .. } => self
                .detail
                .as_ref()
                .is_some_and(|d| d.plan_id() == *id && d.is_not_found()),
            Route::Project(id) => catalog_says && self.catalog.project(*id).is_none(),
            Route::Repository(id)
            | Route::Skill {
                repository_id: id, ..
            }
            | Route::Issue {
                repository_id: id, ..
            }
            | Route::PullRequest {
                repository_id: id, ..
            } => catalog_says && self.catalog.repository(*id).is_none(),
            Route::Automation(id) => self
                .automation
                .as_ref()
                .is_some_and(|s| s.automation_id() == *id && s.is_not_found()),
            Route::AutomationRun { run_id, .. } => self
                .automation_run
                .as_ref()
                .is_some_and(|r| r.run_id() == *run_id && r.is_not_found()),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatId, PlanId, TaskId};

    use crate::PlanTab;

    use super::super::WindowTabInput as Input;
    use crate::app::{App, AppConfig, Event, Intent, OpenTabKind, Route, ScreenView, Tab};
    use crate::connection::ConnectionEvent;
    use crate::detail;
    use crate::effect::Effect;
    use crate::window_tabs_file::{SavedRoute, SavedTab, SavedWindow, SavedWindows, VERSION};

    fn launch(saved: Option<SavedWindows>) -> App {
        let config = AppConfig {
            window_tabs: saved,
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn intent(app: &mut App, intent: Intent) {
        app.update(Event::Intent(intent));
    }

    fn tabs(app: &mut App, input: Input) {
        intent(app, Intent::WindowTab { input });
    }

    /// Every tab's stack in order, and where the active one is.
    fn stacks(app: &App) -> (Vec<Vec<Route>>, usize) {
        let active = app.window_tabs.active_index();
        let mut all: Vec<Vec<Route>> = app.window_tabs.others().map(|t| t.stack.clone()).collect();
        all.insert(active, app.tab.stack.clone());
        (all, active)
    }

    fn one_tab(stack: Vec<SavedRoute>) -> SavedWindows {
        SavedWindows {
            version: VERSION,
            windows: vec![SavedWindow {
                tabs: vec![SavedTab {
                    stack,
                    ..SavedTab::default()
                }],
                active: 0,
                ..SavedWindow::default()
            }],
            last_used: 0,
        }
    }

    /// A new Browser page, as ⌘K's New browser tab makes one once otd answers.
    fn new_browser_page(app: &mut App) -> ChatId {
        let effects = app.update(Event::Intent(Intent::NewBrowserPage { url: None }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::CreateBrowserPage { url: None })),
            "otd is asked for a page: {effects:?}"
        );
        let page = ChatId::new_v7();
        app.update(Event::BrowserPageCreated {
            url: None,
            outcome: Ok(page),
        });
        page
    }

    #[test]
    fn a_browser_page_opens_in_a_tab_of_its_own_and_comes_back_at_launch() {
        let mut app = launch(None);
        let page = new_browser_page(&mut app);
        assert_eq!(
            stacks(&app),
            (vec![vec![Route::Plans], vec![Route::Browser(page)]], 1)
        );
        let view = app.view();
        let ScreenView::Browser {
            page_id,
            view: pane,
        } = &view.screen
        else {
            panic!("a Browser page on screen: {:?}", view.screen);
        };
        assert_eq!(*page_id, page.to_string());
        assert!(pane.focus_address > 0, "its address bar takes the keyboard");
        assert_eq!(
            pane.empty_message.as_deref(),
            Some("Type an address or search above to open a page."),
            "not beside a thread"
        );
        let tab = view.open_tabs.tabs.iter().find(|t| t.active);
        let tab = tab.expect("an active tab");
        assert_eq!(
            (tab.kind, tab.title.as_str()),
            (OpenTabKind::Browser, "Browser")
        );

        let saved = app.take_tabs_to_save().expect("the tabs changed");
        assert_eq!(
            saved.windows[0].tabs[1].stack,
            [SavedRoute::Browser {
                page_id: page.to_string()
            }]
        );
        let json = serde_json::to_vec(&saved).expect("serialises");
        let read: SavedWindows = serde_json::from_slice(&json).expect("reads back");
        let again = launch(Some(read));
        assert_eq!(stacks(&again), stacks(&app));
        assert!(matches!(again.view().screen, ScreenView::Browser { .. }));
    }

    #[test]
    fn a_page_otd_could_not_make_opens_no_tab_and_says_why() {
        let mut app = launch(None);
        let effects = app.update(Event::BrowserPageCreated {
            url: None,
            outcome: Err(crate::client::ClientFailure::new(
                crate::client::FailureKind::Other,
                "disk full",
            )),
        });
        assert_eq!(stacks(&app), (vec![vec![Route::Plans]], 0));
        assert!(
            app.view()
                .toasts
                .iter()
                .any(|t| t.title.contains("browser tab")),
            "{effects:?}"
        );
    }

    #[test]
    fn a_closed_browser_page_is_removed_only_once_it_cannot_be_reopened() {
        let mut app = launch(None);
        let page = new_browser_page(&mut app);
        let removes = |effects: &[Effect]| {
            effects
                .iter()
                .filter(|e| matches!(e, Effect::RemoveBrowserPage { page_id } if *page_id == page))
                .count()
        };
        let closed = app.update(Event::Intent(Intent::WindowTab {
            input: Input::Close { id: None },
        }));
        assert_eq!(removes(&closed), 0, "⇧⌘T can still bring it back");
        tabs(&mut app, Input::Reopen);
        assert_eq!(app.tab.stack, [Route::Browser(page)]);
        let closed = app.update(Event::Intent(Intent::WindowTab {
            input: Input::Close { id: None },
        }));
        assert_eq!(removes(&closed), 0);
        let mut removed = Vec::new();
        for _ in 0..super::super::window_tabs::CLOSED_CAP {
            tabs(&mut app, Input::New);
            let effects = app.update(Event::Intent(Intent::WindowTab {
                input: Input::Close { id: None },
            }));
            removed.push(removes(&effects));
        }
        let mut want = vec![0; super::super::window_tabs::CLOSED_CAP];
        if let Some(last) = want.last_mut() {
            *last = 1;
        }
        assert_eq!(removed, want, "removed once pushed out of the closed tabs");
    }

    #[test]
    fn three_tabs_come_back_in_order_with_the_same_one_active_and_no_history() {
        let mut app = launch(None);
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        intent(
            &mut app,
            Intent::OpenTask {
                plan_id: plan_id.to_string(),
                task_id: task_id.to_string(),
            },
        );
        tabs(&mut app, Input::New);
        intent(
            &mut app,
            Intent::OpenTab {
                tab: Tab::Repositories,
            },
        );
        tabs(&mut app, Input::New);
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });
        tabs(&mut app, Input::Select { id: "2".to_owned() });
        let before = stacks(&app);
        assert_eq!(before.0.len(), 3);
        assert_eq!(before.1, 1);

        let saved = app.take_tabs_to_save().expect("the tabs changed");
        assert_eq!(app.take_tabs_to_save(), None, "taken once");
        let json = serde_json::to_vec(&saved).expect("serialises");
        let read: SavedWindows = serde_json::from_slice(&json).expect("reads back");

        let mut again = launch(Some(read));
        assert_eq!(stacks(&again), before);
        assert_eq!(again.view().sidebar_tab, Tab::Repositories);
        assert!(!again.view().can_go_history_back, "history is not kept");
        assert_eq!(
            again.take_tabs_to_save(),
            None,
            "launching changes nothing to write"
        );
        tabs(&mut again, Input::New);
        let ids = again.window_tabs.ids(again.tab.id);
        assert_eq!(ids.len(), 4);
        assert!(
            ids.iter().collect::<std::collections::HashSet<_>>().len() == 4,
            "a new tab takes an id of its own: {ids:?}"
        );
    }

    fn shown(app: &App) -> PlanTab {
        match app.view().screen {
            ScreenView::PlanDetail { view } => view.tab,
            other => panic!("a plan on screen: {other:?}"),
        }
    }

    fn open_plan(app: &mut App, plan_id: PlanId) {
        intent(
            app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
    }

    fn select(app: &mut App, id: &str) {
        tabs(app, Input::Select { id: id.to_owned() });
    }

    /// Tab 1 on one plan's Tasks, tab 2 on another's (or the same one's) Loop.
    fn two_plan_tabs(first: PlanId, second: PlanId) -> App {
        let mut app = launch(None);
        open_plan(&mut app, first);
        intent(
            &mut app,
            Intent::SetPlanTab {
                tab: PlanTab::Tasks,
            },
        );
        tabs(&mut app, Input::New);
        open_plan(&mut app, second);
        intent(&mut app, Intent::SetPlanTab { tab: PlanTab::Runs });
        app
    }

    #[test]
    fn each_window_tab_keeps_its_plan_tab_across_switches_and_a_launch() {
        let first = PlanId::new_v7();
        for second in [PlanId::new_v7(), first] {
            let mut app = two_plan_tabs(first, second);
            for _ in 0..3 {
                select(&mut app, "1");
                assert_eq!(shown(&app), PlanTab::Tasks);
                select(&mut app, "2");
                assert_eq!(shown(&app), PlanTab::Runs);
            }

            let saved = app.take_tabs_to_save().expect("the tabs changed");
            let json = serde_json::to_vec(&saved).expect("serialises");
            let read: SavedWindows = serde_json::from_slice(&json).expect("reads back");
            let mut again = launch(Some(read));
            assert_eq!(shown(&again), PlanTab::Runs);
            assert_eq!(again.take_tabs_to_save(), None, "nothing to write");
            select(&mut again, "1");
            assert_eq!(shown(&again), PlanTab::Tasks);
            select(&mut again, "2");
            assert_eq!(shown(&again), PlanTab::Runs);
        }
    }

    #[test]
    fn a_plan_tab_picked_after_a_tab_change_is_not_undone_by_a_task_and_back() {
        let plan_id = PlanId::new_v7();
        let mut app = two_plan_tabs(PlanId::new_v7(), plan_id);
        tabs(&mut app, Input::Pin { id: "2".to_owned() });
        intent(
            &mut app,
            Intent::SetPlanTab {
                tab: PlanTab::Output,
            },
        );
        intent(
            &mut app,
            Intent::OpenTask {
                plan_id: plan_id.to_string(),
                task_id: TaskId::new_v7().to_string(),
            },
        );
        // Left on the task, with another plan loaded meanwhile.
        select(&mut app, "1");
        select(&mut app, "2");
        intent(&mut app, Intent::Back);
        assert_eq!(shown(&app), PlanTab::Output);
    }

    #[test]
    fn a_tab_left_on_a_run_keeps_its_plan_tab_for_the_way_back() {
        let plan_id = PlanId::new_v7();
        let mut app = two_plan_tabs(PlanId::new_v7(), plan_id);
        intent(
            &mut app,
            Intent::OpenRun {
                plan_id: plan_id.to_string(),
                run_id: None,
            },
        );
        select(&mut app, "1");
        select(&mut app, "2");
        select(&mut app, "1");
        select(&mut app, "2");
        intent(&mut app, Intent::Back);
        assert_eq!(shown(&app), PlanTab::Runs);
    }

    #[test]
    fn the_pane_beside_shows_its_own_plan_tab() {
        let first = PlanId::new_v7();
        for second in [PlanId::new_v7(), first] {
            let mut app = two_plan_tabs(first, second);
            tabs(&mut app, Input::ShowBeside { id: "1".to_owned() });
            assert_eq!(shown(&app), PlanTab::Tasks);
            let beside = app.view_split().beside.expect("a split");
            match beside.screen {
                ScreenView::PlanDetail { view } => assert_eq!(view.tab, PlanTab::Runs),
                other => panic!("a plan beside: {other:?}"),
            }
            assert_eq!(shown(&app), PlanTab::Tasks);
        }
    }

    #[test]
    fn a_file_from_before_plan_tabs_were_saved_opens_the_plan_on_its_first() {
        let plan_id = PlanId::new_v7();
        let json = format!(
            r#"{{"version":1,"windows":[{{"tabs":[{{"stack":[{{"route":"plan","plan_id":"{plan_id}"}}]}}],"active":0}}]}}"#
        );
        let read: SavedWindows = serde_json::from_str(&json).expect("reads");
        assert_eq!(shown(&launch(Some(read))), PlanTab::Brief);
    }

    #[test]
    fn a_tab_on_a_deleted_plan_opens_on_plans() {
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let mut app = launch(Some(one_tab(vec![
            SavedRoute::Plans,
            SavedRoute::Plan {
                plan_id: plan_id.to_string(),
            },
            SavedRoute::Task {
                plan_id: plan_id.to_string(),
                task_id: task_id.to_string(),
            },
        ])));
        assert_eq!(
            app.tab.stack,
            [
                Route::Plans,
                Route::Detail(plan_id),
                Route::Task { plan_id, task_id }
            ]
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id,
            plan: None,
            tasks: Vec::new(),
            runs: Vec::new(),
        }));
        assert_eq!(app.tab.stack, [Route::Plans]);
        assert!(
            !app.view().can_go_history_back,
            "the gone plan is no step back"
        );
    }

    #[test]
    fn a_tab_moved_on_from_where_it_was_restored_keeps_its_not_found_page() {
        let plan_id = PlanId::new_v7();
        let other = PlanId::new_v7();
        let mut app = launch(Some(one_tab(vec![SavedRoute::Plans])));
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: other.to_string(),
            },
        );
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        app.update(Event::Detail(detail::Event::Loaded {
            plan_id,
            plan: None,
            tasks: Vec::new(),
            runs: Vec::new(),
        }));
        assert_eq!(app.tab.stack.last(), Some(&Route::Detail(plan_id)));
    }

    #[test]
    fn an_editor_is_saved_as_the_screen_under_it_and_a_bad_id_cuts_the_stack() {
        let stack = [Route::Projects, Route::ProjectEditor];
        assert_eq!(super::save_stack(&stack), [SavedRoute::Projects]);
        assert_eq!(
            super::save_stack(&[Route::AutomationEditor]),
            [SavedRoute::Automations]
        );
        let loaded = super::load_stack(&[
            SavedRoute::Projects,
            SavedRoute::Project {
                project_id: "not an id".to_owned(),
            },
        ]);
        assert_eq!(loaded, [Route::Projects]);
        assert_eq!(
            super::load_stack(&[SavedRoute::Plan {
                plan_id: "x".to_owned()
            }]),
            [Route::Plans]
        );
    }

    #[test]
    fn no_saved_tabs_is_one_tab_on_plans() {
        let mut app = launch(None);
        assert_eq!(stacks(&app), (vec![vec![Route::Plans]], 0));
        assert_eq!(app.take_tabs_to_save(), None, "nothing changed yet");
        let empty = SavedWindows {
            version: VERSION,
            windows: Vec::new(),
            last_used: 0,
        };
        let app = launch(Some(empty));
        assert_eq!(stacks(&app), (vec![vec![Route::Plans]], 0));
    }

    #[test]
    fn the_sidebar_is_saved_with_the_tabs_and_comes_back_hidden() {
        let mut app = launch(None);
        intent(&mut app, Intent::ToggleSidebar);
        let saved = app
            .take_tabs_to_save()
            .expect("hiding the sidebar is a change to save");
        assert!(saved.windows[0].sidebar_hidden);
        let again = launch(Some(saved));
        assert!(again.view().sidebar_hidden);
        let shown = launch(Some(one_tab(vec![SavedRoute::Plans])));
        assert!(!shown.view().sidebar_hidden);
    }

    #[test]
    fn the_sidebar_width_is_saved_per_window_and_comes_back_within_its_limits() {
        let mut app = launch(None);
        intent(&mut app, Intent::SetSidebarWidth { width: Some(300) });
        let saved = app
            .take_tabs_to_save()
            .expect("a new width is a change to save");
        assert_eq!(saved.windows[0].sidebar_width, Some(300));
        assert_eq!(launch(Some(saved)).view().sidebar_width, Some(300));
        let mut wild = one_tab(vec![SavedRoute::Plans]);
        wild.windows[0].sidebar_width = Some(5000);
        assert_eq!(
            launch(Some(wild)).view().sidebar_width,
            Some(crate::app::SIDEBAR_MAX)
        );
        // A file from before the width existed has none.
        let old: crate::window_tabs_file::SavedWindow =
            serde_json::from_str(r#"{"tabs":[],"active":0}"#).unwrap();
        assert_eq!(old.sidebar_width, None);
    }
}
