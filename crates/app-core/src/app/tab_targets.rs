//! Opening something in a new tab (plan 01a2785b, board 02): ⌘-click (Ctrl-click off macOS) or
//! middle-click on a row, a breadcrumb, a sidebar row or a reference inside a thread, a row
//! menu's Open in New Tab, and ⌘↵ in the commander.
//!
//! A plain click sends the row's own intent and navigates in place. A UI asks that intent for
//! its [`TabTarget`] (`Intent::tab_target`) and, when it has one, sends
//! `WindowTabInput::Open` instead. The new tab gets the stack the target has when it is opened
//! from its sidebar list (a task over its plan over Plans), so its Back goes somewhere sensible,
//! and it starts with no history.

use ot_client::domain::{AutomationId, ChatId, PlanId, ProjectId, RepositoryId, RunId, TaskId};

use super::{App, Intent, Route, Tab, WindowTab, WindowTabInput};
use crate::chat_ref::parse_chat_link;
use crate::effect::Effect;
use crate::issues::IssuesInput;
use crate::loops::{LoopsInput, StackKey};
use crate::skill_library::SkillLibraryInput;
use crate::window_tabs_file::{SavedRoute, SavedTab};

/// Something a tab can be opened on. Ids are the strings the views carry; one that does not
/// parse, or names nothing the app can open, opens nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabTarget {
    /// A sidebar section's list (not Settings, which opens in the active tab).
    Section {
        tab: Tab,
    },
    Plan {
        plan_id: String,
    },
    Task {
        plan_id: String,
        task_id: String,
    },
    /// A plan's run: `run_id`, or by default its active run, else its newest.
    Run {
        plan_id: String,
        run_id: Option<String>,
    },
    /// A thread, or a new one (`None`).
    Thread {
        chat_id: Option<String>,
    },
    Automation {
        automation_id: String,
    },
    /// A command run of an automation.
    AutomationRun {
        automation_id: String,
        run_id: String,
    },
    /// A loop or a chain of the Loops view, by its stack id.
    Loop {
        stack_id: String,
    },
    Project {
        project_id: String,
    },
    Repository {
        repository_id: String,
    },
    /// A skill of the Skills list, by name.
    Skill {
        name: String,
    },
    /// A pull request's page, by its repository and number.
    PullRequest {
        repository_id: String,
        number: u64,
    },
    Issue {
        repository_id: String,
        key: String,
    },
    /// A row of the Issues list on screen: the issue `key` of the repository it lists.
    ListedIssue {
        key: String,
    },
    /// A resolved reference in the description on screen (`ReferenceView::id`): its plan or
    /// task.
    Reference {
        id: String,
    },
    /// A link inside a thread's message: a chat link (`openthrottle://chat/<id>`) opens that
    /// thread. Any other link opens nothing.
    Link {
        url: String,
    },
    /// A standalone Browser page (plan 01a27bad), by the id `browser.pages.create` gave it.
    Browser {
        page_id: String,
    },
}

impl Intent {
    /// What this intent navigates to, when it can open in a new tab instead: the rows, the
    /// breadcrumbs, the sidebar's sections, live plans and live threads, and the references a
    /// UI draws all send one of these. `None` for anything else, and for Settings, which is not
    /// a tab of its own.
    #[must_use]
    pub fn tab_target(&self) -> Option<TabTarget> {
        Some(match self {
            Self::OpenTab { tab: Tab::Settings } => return None,
            Self::OpenTab { tab } => TabTarget::Section { tab: *tab },
            Self::OpenPlan { plan_id } => TabTarget::Plan {
                plan_id: plan_id.clone(),
            },
            Self::OpenTask { plan_id, task_id } => TabTarget::Task {
                plan_id: plan_id.clone(),
                task_id: task_id.clone(),
            },
            Self::OpenRun { plan_id, run_id } => TabTarget::Run {
                plan_id: plan_id.clone(),
                run_id: run_id.clone(),
            },
            Self::OpenReference { id } => TabTarget::Reference { id: id.clone() },
            Self::OpenChat { chat_id } => TabTarget::Thread {
                chat_id: chat_id.clone(),
            },
            Self::OpenChatBeside { chat_id, .. } | Self::OpenParentChat { chat_id } => {
                TabTarget::Thread {
                    chat_id: Some(chat_id.clone()),
                }
            }
            Self::OpenAutomation { automation_id } => TabTarget::Automation {
                automation_id: automation_id.clone(),
            },
            Self::OpenAutomationRun {
                automation_id,
                run_id,
            } => TabTarget::AutomationRun {
                automation_id: automation_id.clone(),
                run_id: run_id.clone(),
            },
            Self::OpenProject { project_id } => TabTarget::Project {
                project_id: project_id.clone(),
            },
            Self::OpenRepository { repository_id } => TabTarget::Repository {
                repository_id: repository_id.clone(),
            },
            Self::OpenLinkedIssue { repository_id, key } => TabTarget::Issue {
                repository_id: repository_id.clone(),
                key: key.clone(),
            },
            Self::OpenPullRequest {
                repository_id,
                number,
            } => TabTarget::PullRequest {
                repository_id: repository_id.clone(),
                number: *number,
            },
            Self::Issues {
                input: IssuesInput::OpenIssue { key },
            } => TabTarget::ListedIssue { key: key.clone() },
            Self::Loops {
                input: LoopsInput::SelectStack { stack_id },
            } => TabTarget::Loop {
                stack_id: stack_id.clone(),
            },
            Self::SkillLibrary {
                input: SkillLibraryInput::Open { name },
            } => TabTarget::Skill { name: name.clone() },
            _ => return None,
        })
    }
}

/// Where a target puts a tab: its stack, and the thread it shows (see `WindowTab::thread`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) stack: Vec<Route>,
    pub(super) thread: Option<Option<ChatId>>,
}

impl Place {
    pub(super) fn on(stack: Vec<Route>) -> Self {
        Self {
            stack,
            thread: None,
        }
    }

    /// `tab` already shows this place: the same page on top, and the same thread on a thread.
    pub(super) fn shown_by(&self, tab: &WindowTab) -> bool {
        match (self.stack.last(), self.thread) {
            (Some(Route::Chat), Some(thread)) => {
                matches!(tab.stack.last(), Some(Route::Chats | Route::Chat))
                    && tab.thread == Some(thread)
                    && thread.is_some()
            }
            (top, _) => top.is_some() && tab.stack.last() == top,
        }
    }
}

fn parse<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.parse().ok()
}

impl App {
    /// Where `target` would put a tab, resolved against what the app knows now (the reference
    /// on screen, the Issues list's repository, the loops that exist).
    pub(super) fn place_of(&self, target: &TabTarget) -> Option<Place> {
        let plan = |plan_id: PlanId| vec![Route::Plans, Route::Detail(plan_id)];
        let task = |plan_id: PlanId, task_id: TaskId| {
            let mut stack = plan(plan_id);
            stack.push(Route::Task { plan_id, task_id });
            stack
        };
        let thread = |chat_id: Option<ChatId>| Place {
            stack: vec![Route::Chats, Route::Chat],
            thread: Some(chat_id),
        };
        Some(match target {
            TabTarget::Section { tab: Tab::Settings } => return None,
            TabTarget::Section { tab } => Place::on(vec![tab.root()]),
            TabTarget::Plan { plan_id } => Place::on(plan(parse(plan_id)?)),
            TabTarget::Task { plan_id, task_id } => {
                Place::on(task(parse(plan_id)?, parse(task_id)?))
            }
            TabTarget::Run { plan_id, run_id } => {
                let plan_id: PlanId = parse(plan_id)?;
                let run_id = match run_id {
                    Some(id) => Some(parse::<RunId>(id)?),
                    None => None,
                };
                let mut stack = plan(plan_id);
                stack.push(Route::Run { plan_id, run_id });
                Place::on(stack)
            }
            TabTarget::Thread { chat_id: None } => thread(None),
            TabTarget::Thread { chat_id: Some(id) } => thread(Some(parse(id)?)),
            TabTarget::Link { url } => thread(Some(parse_chat_link(url)?)),
            TabTarget::Browser { page_id } => Place::on(vec![Route::Browser(parse(page_id)?)]),
            TabTarget::Automation { automation_id } => {
                let id: AutomationId = parse(automation_id)?;
                Place::on(vec![Route::Automations, Route::Automation(id)])
            }
            TabTarget::AutomationRun {
                automation_id,
                run_id,
            } => {
                let automation_id: AutomationId = parse(automation_id)?;
                Place::on(vec![
                    Route::Automations,
                    Route::Automation(automation_id),
                    Route::AutomationRun {
                        automation_id,
                        run_id: parse(run_id)?,
                    },
                ])
            }
            TabTarget::Loop { stack_id } => {
                let key = StackKey::parse(stack_id).filter(|key| self.loops.stack_exists(*key))?;
                Place::on(vec![Route::Loops, Route::LoopDetail(key)])
            }
            TabTarget::Project { project_id } => {
                let id: ProjectId = parse(project_id)?;
                Place::on(vec![Route::Projects, Route::Project(id)])
            }
            TabTarget::Repository { repository_id } => {
                let id: RepositoryId = parse(repository_id)?;
                Place::on(vec![Route::Repositories, Route::Repository(id)])
            }
            TabTarget::Skill { name } => {
                Place::on(vec![Route::Skills, Route::SkillPage(name.clone())])
            }
            TabTarget::PullRequest {
                repository_id,
                number,
            } => Place::on(vec![
                Route::PullRequests,
                Route::PullRequest {
                    repository_id: parse(repository_id)?,
                    number: *number,
                },
            ]),
            TabTarget::Issue { repository_id, key } => Place::on(vec![
                Route::Issues,
                Route::Issue {
                    repository_id: parse(repository_id)?,
                    key: key.clone(),
                },
            ]),
            TabTarget::ListedIssue { key } => Place::on(vec![
                Route::Issues,
                Route::Issue {
                    repository_id: self.issues.repository_id()?,
                    key: key.clone(),
                },
            ]),
            TabTarget::Reference { id } => match self.detail.as_ref()?.reference_target(id)? {
                (plan_id, None) => Place::on(plan(plan_id)),
                (plan_id, Some(task_id)) => Place::on(task(plan_id, task_id)),
            },
        })
    }

    /// The position (1 is first) and id of a tab other than the active one that already shows
    /// `target`, the first one when several do.
    pub(super) fn tab_showing(&self, target: &TabTarget) -> Option<(usize, u64)> {
        let place = self.place_of(target)?;
        let active = self.window_tabs.active_index();
        self.window_tabs
            .others()
            .enumerate()
            .find(|(_, tab)| place.shown_by(tab))
            .map(|(at, tab)| {
                let at = if at >= active { at + 1 } else { at };
                (at + 1, tab.id)
            })
    }
}

/// Whether the saved tab `tab` shows the page `page` (a target as [`App::saved_tab_of`] saves
/// it): the same page on top, and the same thread on a thread, as [`Place::shown_by`] asks.
fn saved_shows(page: &SavedTab, tab: &SavedTab) -> bool {
    match (page.stack.last(), &page.thread) {
        (Some(SavedRoute::Thread), Some(thread)) => {
            matches!(
                tab.stack.last(),
                Some(SavedRoute::Threads | SavedRoute::Thread)
            ) && tab.thread.as_ref() == Some(thread)
                && thread.chat_id.is_some()
        }
        (top, _) => top.is_some() && tab.stack.last() == top,
    }
}

impl App {
    /// Another window of the group that shows `target`, and the position (1 is first) of its
    /// tab that does: its active tab when that one does, else the first.
    pub(super) fn window_showing(&self, target: &TabTarget) -> Option<(u64, usize)> {
        let page = self.saved_tab_of(target)?;
        self.other_windows.iter().find_map(|(window, saved)| {
            let active = saved
                .tabs
                .get(saved.active)
                .filter(|tab| saved_shows(&page, tab))
                .map(|_| saved.active);
            let at =
                active.or_else(|| saved.tabs.iter().position(|tab| saved_shows(&page, tab)))?;
            Some((*window, at + 1))
        })
    }

    /// Open `target` in a new window (`Intent::OpenInNewWindow`); alone, in a background tab.
    pub(super) fn open_in_new_window(&mut self, target: TabTarget) -> Vec<Effect> {
        if !self.window_group {
            return self.window_tab_intent(WindowTabInput::Open {
                target,
                background: true,
            });
        }
        self.saved_tab_of(&target)
            .map(Effect::OpenWindow)
            .into_iter()
            .collect()
    }

    /// Go to the tab that shows `target`: nothing to do when the active one does, else select
    /// the other. `None` when no tab shows it.
    pub(super) fn go_to_shown(&mut self, target: &TabTarget) -> Option<Vec<Effect>> {
        let place = self.place_of(target)?;
        self.leave_tab_thread();
        if place.shown_by(&self.tab) {
            return Some(Vec::new());
        }
        let (_, id) = self.tab_showing(target)?;
        Some(self.window_tab_intent(WindowTabInput::Select { id: id.to_string() }))
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{AutomationId, ChatId, PlanId, TaskId};

    use crate::app::{App, AppConfig, Event, Intent, Route, Tab, TabTarget, WindowTabInput};
    use crate::chat_ref::chat_link;
    use crate::connection::ConnectionEvent;
    use crate::effect::Effect;
    use crate::window_group::WindowEvent;
    use crate::window_tabs_file::{SavedRoute, SavedTab, SavedWindow};

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn intent(app: &mut App, intent: Intent) {
        app.update(Event::Intent(intent));
    }

    fn open(app: &mut App, target: TabTarget) {
        let input = WindowTabInput::Open {
            target,
            background: true,
        };
        intent(app, Intent::WindowTab { input });
    }

    fn order(app: &App) -> (Vec<u64>, usize) {
        (
            app.window_tabs.ids(app.tab.id),
            app.window_tabs.active_index(),
        )
    }

    /// The stack of the tab `id`, active or not.
    fn stack_of(app: &App, id: u64) -> Vec<Route> {
        if app.tab.id == id {
            return app.tab.stack.clone();
        }
        let tab = app.window_tabs.others().find(|t| t.id == id);
        tab.map(|t| t.stack.clone()).unwrap_or_default()
    }

    #[test]
    fn navigation_intents_name_their_target_and_others_none() {
        let plan_id = "p".to_owned();
        assert_eq!(
            Intent::OpenPlan {
                plan_id: plan_id.clone()
            }
            .tab_target(),
            Some(TabTarget::Plan { plan_id })
        );
        assert_eq!(
            Intent::OpenTab { tab: Tab::Loops }.tab_target(),
            Some(TabTarget::Section { tab: Tab::Loops })
        );
        assert_eq!(
            Intent::OpenTab { tab: Tab::Settings }.tab_target(),
            None,
            "Settings opens in the active tab"
        );
        assert_eq!(Intent::Refresh.tab_target(), None);
    }

    #[test]
    fn a_row_opens_in_a_background_tab_right_after_the_active_one() {
        let mut app = app();
        let (plan_id, other) = (PlanId::new_v7(), PlanId::new_v7());
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        intent(&mut app, Intent::SetPageScroll { offset: 240 });
        let stack = app.tab.stack.clone();
        let history = app.tab.history.back.len();
        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::New,
            },
        );
        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::Previous,
            },
        );
        assert_eq!(order(&app), (vec![1, 2], 0));
        let seq = app.view().page_scroll.seq;

        // A plans-list row, ⌘-clicked: the row's own intent names the target.
        let row = Intent::OpenPlan {
            plan_id: other.to_string(),
        };
        open(&mut app, row.tab_target().unwrap_or_else(|| unreachable!()));
        assert_eq!(order(&app), (vec![1, 3, 2], 0), "right after, behind it");
        assert_eq!(app.tab.stack, stack, "the active tab's stack is untouched");
        assert_eq!(app.tab.history.back.len(), history, "and its history");
        assert_eq!(app.tab.scroll_offset, 240, "and its scroll");
        assert_eq!(app.view().page_scroll.seq, seq, "the page is not moved");
        assert_eq!(stack_of(&app, 3), [Route::Plans, Route::Detail(other)]);

        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::Next,
            },
        );
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(other)]);
        assert!(!app.view().can_go_history_back, "it starts with no history");
        intent(&mut app, Intent::Back);
        assert_eq!(app.tab.stack, [Route::Plans], "Back goes to its list");
    }

    #[test]
    fn a_new_tab_opens_on_a_new_thread_with_the_composer_focused() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        intent(&mut app, Intent::SetPageScroll { offset: 240 });
        let focus = app.composer_focus;

        let effects = app.update(Event::Intent(Intent::WindowTab {
            input: WindowTabInput::New,
        }));
        assert_eq!(order(&app), (vec![1, 2], 1), "right after, selected");
        assert_eq!(app.tab.stack, [Route::Chats, Route::Chat]);
        assert_eq!(app.thread_on_show(), Some(None), "a new thread");
        assert!(app.composer_focus > focus, "the composer takes focus");
        assert_eq!(app.view().page_scroll.offset, 0);
        assert!(!app.view().can_go_history_back, "it starts with no history");
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChats { .. })),
            "the Threads list beside it loads: {effects:?}"
        );

        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::Previous,
            },
        );
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(plan_id)]);
        assert_eq!(app.tab.scroll_offset, 240);
        assert_eq!(app.thread_on_show(), None);
    }

    #[test]
    fn a_task_an_automation_and_a_section_open_over_their_lists() {
        let mut app = app();
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        let automation_id = AutomationId::new_v7();
        open(
            &mut app,
            TabTarget::Task {
                plan_id: plan_id.to_string(),
                task_id: task_id.to_string(),
            },
        );
        assert_eq!(
            stack_of(&app, 2),
            [
                Route::Plans,
                Route::Detail(plan_id),
                Route::Task { plan_id, task_id }
            ]
        );
        open(
            &mut app,
            TabTarget::Automation {
                automation_id: automation_id.to_string(),
            },
        );
        assert_eq!(
            stack_of(&app, 3),
            [Route::Automations, Route::Automation(automation_id)]
        );
        open(&mut app, TabTarget::Section { tab: Tab::Usage });
        assert_eq!(stack_of(&app, 4), [Route::Usage]);
        assert_eq!(order(&app), (vec![1, 4, 3, 2], 0));

        open(
            &mut app,
            TabTarget::Plan {
                plan_id: "not an id".to_owned(),
            },
        );
        open(&mut app, TabTarget::Section { tab: Tab::Settings });
        open(
            &mut app,
            TabTarget::Loop {
                stack_id: "loop:gone".to_owned(),
            },
        );
        assert_eq!(order(&app).0.len(), 4, "nothing to open: no tab");
    }

    #[test]
    fn a_chat_link_in_a_thread_opens_that_thread_in_a_new_tab() {
        let mut app = app();
        let (mine, linked) = (ChatId::new_v7(), ChatId::new_v7());
        intent(
            &mut app,
            Intent::OpenChat {
                chat_id: Some(mine.to_string()),
            },
        );
        let stack = app.tab.stack.clone();
        open(
            &mut app,
            TabTarget::Link {
                url: chat_link(&linked),
            },
        );
        assert_eq!(app.tab.stack, stack);
        assert_eq!(app.selected_chat(), Some(mine), "still this thread on show");
        assert_eq!(stack_of(&app, 2), [Route::Chats, Route::Chat]);

        open(
            &mut app,
            TabTarget::Link {
                url: "https://example.com".to_owned(),
            },
        );
        assert_eq!(order(&app).0.len(), 2, "a web link opens no tab");

        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::Next,
            },
        );
        assert_eq!(app.selected_chat(), Some(linked), "the linked thread");
        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::Previous,
            },
        );
        assert_eq!(app.selected_chat(), Some(mine));
    }

    #[test]
    fn opening_in_front_selects_the_new_tab() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        let input = WindowTabInput::Open {
            target: TabTarget::Plan {
                plan_id: plan_id.to_string(),
            },
            background: false,
        };
        intent(&mut app, Intent::WindowTab { input });
        assert_eq!(order(&app), (vec![1, 2], 1));
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(plan_id)]);
        assert!(!app.view().can_go_history_back);
    }

    #[test]
    fn a_tab_showing_a_target_is_found_by_its_position_but_not_the_active_one() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        let target = TabTarget::Plan {
            plan_id: plan_id.to_string(),
        };
        open(&mut app, target.clone());
        assert_eq!(app.tab_showing(&target), Some((2, 2)));
        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::Next,
            },
        );
        assert_eq!(
            app.tab_showing(&target),
            None,
            "the active tab is not named"
        );
        assert_eq!(
            app.tab_showing(&TabTarget::Section { tab: Tab::Plans }),
            Some((1, 1))
        );
    }

    /// The palette's row for the plan, from its recents.
    fn plan_row(app: &App) -> crate::commander::CommanderRowView {
        let view = app.view().commander.unwrap_or_else(|| unreachable!("open"));
        view.groups
            .into_iter()
            .flat_map(|g| g.rows)
            .find(|r| r.kind == crate::commander::CommanderRowKind::Plan)
            .unwrap_or_else(|| unreachable!("the plan is a recent"))
    }

    #[test]
    fn a_commander_result_open_in_another_tab_names_it_and_switches_to_it() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::New,
            },
        );
        assert_eq!(order(&app), (vec![1, 2], 1));
        intent(&mut app, Intent::OpenTab { tab: Tab::Search });

        intent(&mut app, Intent::OpenCommander);
        let view = app.view().commander.unwrap_or_else(|| unreachable!());
        let hints: Vec<_> = view
            .hints
            .iter()
            .map(|h| (h.keys.as_str(), h.label.as_str()))
            .collect();
        assert_eq!(hints, [("↵", "Open here"), ("⌘↵", "New tab")]);
        let row = plan_row(&app);
        let pill = row
            .open_tab
            .as_ref()
            .map(|t| (t.tab_id.as_str(), t.label.as_str()));
        assert_eq!(pill, Some(("1", "Tab 1 · switch")));

        intent(&mut app, Intent::ActivateCommanderRow { row_id: row.id });
        assert_eq!(order(&app), (vec![1, 2], 0), "that tab, no second copy");
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(plan_id)]);
        assert!(app.view().commander.is_none());
        assert_eq!(
            stack_of(&app, 2),
            [Route::Search],
            "the other tab as it was"
        );

        // With the new-tab modifier it opens another anyway, behind the active one.
        intent(
            &mut app,
            Intent::WindowTab {
                input: WindowTabInput::Next,
            },
        );
        intent(&mut app, Intent::OpenCommander);
        let row = plan_row(&app);
        intent(
            &mut app,
            Intent::ActivateCommanderRowInNewTab { row_id: row.id },
        );
        assert_eq!(order(&app), (vec![1, 2, 3], 1));
        assert_eq!(app.tab.stack, [Route::Search]);
        assert_eq!(stack_of(&app, 3), [Route::Plans, Route::Detail(plan_id)]);

        // Two other tabs show it now: the pill still names one.
        intent(&mut app, Intent::OpenCommander);
        assert!(
            plan_row(&app).open_tab.is_some(),
            "tab 1 and tab 3 both show it"
        );
    }

    #[test]
    fn a_result_open_nowhere_else_opens_in_place() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        intent(&mut app, Intent::OpenTab { tab: Tab::Usage });
        intent(&mut app, Intent::OpenCommander);
        let row = plan_row(&app);
        assert_eq!(row.open_tab, None);
        intent(&mut app, Intent::ActivateCommanderRow { row_id: row.id });
        assert_eq!(order(&app), (vec![1], 0));
        assert_eq!(app.tab.stack, [Route::Usage, Route::Detail(plan_id)]);
    }

    /// One window of a group (plan 01a2785b).
    fn grouped() -> App {
        let config = AppConfig {
            window_group: true,
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn saved_plan(plan_id: PlanId) -> SavedTab {
        SavedTab {
            stack: vec![
                SavedRoute::Plans,
                SavedRoute::Plan {
                    plan_id: plan_id.to_string(),
                },
            ],
            thread: None,
            settings_return: Vec::new(),
            pinned: false,
            plan_tab: None,
            history: None,
        }
    }

    #[test]
    fn open_in_new_window_asks_for_a_window_on_its_stack_and_leaves_this_one() {
        let mut app = grouped();
        let plan_id = PlanId::new_v7();
        let effects = app.update(Event::Intent(Intent::OpenInNewWindow {
            target: TabTarget::Plan {
                plan_id: plan_id.to_string(),
            },
        }));
        assert_eq!(effects, [Effect::OpenWindow(saved_plan(plan_id))]);
        assert_eq!(order(&app), (vec![1], 0), "no tab here");
        assert_eq!(app.tab.stack, [Route::Plans]);

        let chat = ChatId::new_v7();
        let effects = app.update(Event::Intent(Intent::OpenInNewWindow {
            target: TabTarget::Thread {
                chat_id: Some(chat.to_string()),
            },
        }));
        let Some(Effect::OpenWindow(tab)) = effects.first() else {
            panic!("a window: {effects:?}");
        };
        assert_eq!(tab.stack, [SavedRoute::Threads, SavedRoute::Thread]);
        assert_eq!(
            tab.thread.as_ref().and_then(|t| t.chat_id.clone()),
            Some(chat.to_string())
        );

        // Nothing to open: no window.
        let effects = app.update(Event::Intent(Intent::OpenInNewWindow {
            target: TabTarget::Section { tab: Tab::Settings },
        }));
        assert!(effects.is_empty());
    }

    #[test]
    fn open_in_new_window_alone_opens_a_background_tab() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        intent(
            &mut app,
            Intent::OpenInNewWindow {
                target: TabTarget::Plan {
                    plan_id: plan_id.to_string(),
                },
            },
        );
        assert_eq!(order(&app), (vec![1, 2], 0));
        assert_eq!(stack_of(&app, 2), [Route::Plans, Route::Detail(plan_id)]);
    }

    #[test]
    fn a_commander_result_open_in_another_window_names_it_and_brings_it_forward() {
        let mut app = grouped();
        let plan_id = PlanId::new_v7();
        intent(
            &mut app,
            Intent::OpenPlan {
                plan_id: plan_id.to_string(),
            },
        );
        intent(&mut app, Intent::OpenTab { tab: Tab::Usage });
        let on_plans = SavedTab {
            stack: vec![SavedRoute::Plans],
            ..SavedTab::default()
        };
        app.update(Event::Window(WindowEvent::OtherWindows(vec![(
            5,
            SavedWindow {
                tabs: vec![on_plans, saved_plan(plan_id)],
                active: 0,
                ..SavedWindow::default()
            },
        )])));

        intent(&mut app, Intent::OpenCommander);
        let view = app.view().commander.unwrap_or_else(|| unreachable!());
        let hints: Vec<_> = view.hints.iter().map(|h| h.keys.as_str()).collect();
        assert_eq!(hints, ["↵", "⌘↵", "⇧⌘↵"], "the footer names ⇧⌘↵");
        let row = plan_row(&app);
        let pill = row
            .open_tab
            .as_ref()
            .map(|t| (t.window, t.tab_id.as_str(), t.label.as_str()));
        assert_eq!(pill, Some((Some(5), "2", "Other window · switch")));

        let effects = app.update(Event::Intent(Intent::ActivateCommanderRow {
            row_id: row.id,
        }));
        let target = TabTarget::Plan {
            plan_id: plan_id.to_string(),
        };
        assert!(
            effects.contains(&Effect::ShowInWindow { window: 5, target }),
            "that window comes forward: {effects:?}"
        );
        assert_eq!(app.tab.stack, [Route::Usage], "no copy opens here");
        assert_eq!(order(&app), (vec![1], 0));
        assert!(app.view().commander.is_none());

        // ⇧⌘↵ opens a new window anyway.
        intent(&mut app, Intent::OpenCommander);
        let effects = app.update(Event::Intent(Intent::ActivateCommanderRowInNewWindow {
            row_id: plan_row(&app).id,
        }));
        assert!(effects.contains(&Effect::OpenWindow(saved_plan(plan_id))));
        assert_eq!(app.tab.stack, [Route::Usage]);

        // The other window closed: the result opens here again.
        app.update(Event::Window(WindowEvent::OtherWindows(Vec::new())));
        intent(&mut app, Intent::OpenCommander);
        assert_eq!(plan_row(&app).open_tab, None);
    }

    #[test]
    fn a_window_brought_forward_for_a_target_selects_its_tab_or_opens_one() {
        let mut app = grouped();
        let plan_id = PlanId::new_v7();
        let target = TabTarget::Plan {
            plan_id: plan_id.to_string(),
        };
        open(&mut app, target.clone());
        app.update(Event::Window(WindowEvent::ShowTarget(target)));
        assert_eq!(order(&app), (vec![1, 2], 1), "its tab is selected");

        let other = TabTarget::Plan {
            plan_id: PlanId::new_v7().to_string(),
        };
        app.update(Event::Window(WindowEvent::ShowTarget(other)));
        assert_eq!(
            order(&app),
            (vec![1, 2, 3], 2),
            "closed since: opened in front"
        );
    }
}
