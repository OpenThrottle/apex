//! The chrome around every screen: tabs (sidebar wide, bottom bar narrow), header, banners.

use dioxus::prelude::*;
use ot_app_core::{
    AppView, ConnectionView, Intent, ScreenView, SessionActionView, SettingsPageEntry, Tab,
    WidthClass,
};

use crate::chat::ChatScreen;
use crate::chat_list::{ChatListScreen, open_chat};
use crate::common::{Banner, Icon, Pill, Wide, send};
use crate::drawer::{Drawer, DrawerSheet};
use crate::scheduled::ScheduledLayout;
use crate::{commander, detail, plans, projects, run, search, settings, task, usage};
use ot_app_core::{ChatListView, ChatView, ScheduleDetailView, ScheduledView};

/// Tells the page's width class (the `700px` breakpoint of `app.css`) to Rust.
const WIDE_LISTENER: &str = r"
const query = window.matchMedia('(min-width: 701px)');
dioxus.send(query.matches);
query.addEventListener('change', (event) => dioxus.send(event.matches));
await new Promise(() => {});
";

/// Cmd/Ctrl+N, Cmd/Ctrl+Shift+M, Esc, the history keys (Cmd+Left/Right on macOS,
/// Alt+Left/Right elsewhere) and, on the task screen, the plain left and right arrows, which the
/// page reports and `Hotkeys` acts on. The history keys are left alone in text fields and the
/// palette, where they move the caret, and when the history has nowhere to go (`window.otHistory`,
/// which `Hotkeys` keeps current). The task screen's keys are plain presses outside any text field,
/// with the commander closed; the screen's `data-step-*` attributes say whether an arrow has
/// somewhere to go, so a key that does nothing keeps its default (scrolling).
const KEY_LISTENER: &str = r"
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
const editing = (target) => target && (target.isContentEditable ||
  (target.closest && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false]), .cmd-panel')));
const typing = (target) => target && target.closest
  && target.closest('input, textarea, select, [contenteditable]:not([contenteditable=false])');
document.addEventListener('keydown', (event) => {
  const plain = !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey;
  // The inspector's sheet is over the plan or task: Esc closes it before anything else.
  if (plain && event.key === 'Escape' && document.querySelector('.drawer.inspector.sheet')
      && !document.querySelector('.cmd-panel')) {
    event.preventDefault();
    dioxus.send('inspector');
    return;
  }
  const task = document.querySelector('[data-task-keys]');
  if (task && plain && !typing(event.target) && !document.querySelector('.cmd-panel')) {
    const step = { ArrowLeft: 'previous', ArrowRight: 'next' }[event.key];
    if (step && task.dataset['step' + step[0].toUpperCase() + step.slice(1)] === 'true') {
      event.preventDefault();
      dioxus.send(step);
      return;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      dioxus.send('back');
      return;
    }
  }
  const arrow = event.key === 'ArrowLeft' ? 'back' : event.key === 'ArrowRight' ? 'forward' : null;
  const history = mac
    ? event.metaKey && !event.ctrlKey && !event.altKey
    : event.altKey && !event.ctrlKey && !event.metaKey;
  if (arrow && history && !event.shiftKey) {
    const can = window.otHistory || {};
    if (can[arrow] && !editing(event.target)) {
      event.preventDefault();
      dioxus.send('history-' + arrow);
    }
  } else if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'n') {
    event.preventDefault();
    dioxus.send('new');
  } else if ((event.metaKey || event.ctrlKey) && !event.altKey && event.shiftKey && event.key.toLowerCase() === 'm') {
    event.preventDefault();
    dioxus.send('dictate');
  } else if (event.key === 'Escape' && !(event.target.closest && event.target.closest('.rename-input, .cmd-panel, .perm-card'))) {
    dioxus.send('stop');
  }
});
await new Promise(() => {});
";

const ICON_DRAWER: &str = "M3 5h18v14H3zM15 5v14";

/// Where the task screen's arrows lead: its plan and the tasks either side in run order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TaskKeys {
    pub plan_id: String,
    pub previous_task_id: Option<String>,
    pub next_task_id: Option<String>,
}

#[derive(Clone, Default)]
struct HotkeyFlags {
    /// The history keys go back and forward.
    can_history_back: bool,
    can_history_forward: bool,
    /// Cmd/Ctrl+N starts a chat.
    can_new: bool,
    /// Esc stops the running turn.
    can_stop: bool,
    /// The drawer is a sheet over the chat, so Esc closes it instead of stopping the turn.
    sheet_open: bool,
    /// The task screen is showing: ← / → step along its plan and Esc goes back to the plan.
    task: Option<TaskKeys>,
    /// Cmd/Ctrl+Shift+M starts or finishes dictation into the composer.
    can_dictate: bool,
}

/// Keyboard shortcuts, app-wide: the history keys everywhere, the chat keys on the Chats tab and
/// the arrows and Esc on the task screen. Draws nothing; the view says whether each applies.
#[component]
fn Hotkeys(
    can_history_back: bool,
    can_history_forward: bool,
    can_new: bool,
    can_stop: bool,
    sheet_open: bool,
    task: Option<TaskKeys>,
    can_dictate: bool,
) -> Element {
    let wide: Wide = use_context();
    let flags = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(HotkeyFlags::default())));
    flags.replace(HotkeyFlags {
        can_history_back,
        can_history_forward,
        can_new,
        can_stop,
        sheet_open,
        task,
        can_dictate,
    });
    // The page only takes the history keys from the caret when they would do something.
    use_effect(use_reactive!(|(can_history_back, can_history_forward)| {
        document::eval(&format!(
            "window.otHistory = {{ back: {can_history_back}, forward: {can_history_forward} }};"
        ));
    }));
    use_future(move || {
        let flags = flags.clone();
        async move {
            let mut listener = document::eval(KEY_LISTENER);
            while let Ok(key) = listener.recv::<String>().await {
                let flags = flags.borrow().clone();
                let step = |task_id: Option<String>| {
                    if let (Some(task), Some(task_id)) = (&flags.task, task_id) {
                        send(Intent::OpenTask {
                            plan_id: task.plan_id.clone(),
                            task_id,
                        });
                    }
                };
                match key.as_str() {
                    "history-back" if flags.can_history_back => send(Intent::HistoryBack),
                    "history-forward" if flags.can_history_forward => {
                        send(Intent::HistoryForward);
                    }
                    "new" if flags.can_new => open_chat(*wide.0.peek(), None),
                    "stop" if flags.sheet_open => send(Intent::ToggleChatDrawer),
                    "stop" if flags.can_stop => send(Intent::StopChat),
                    "previous" => {
                        step(flags.task.as_ref().and_then(|t| t.previous_task_id.clone()))
                    }
                    "next" => step(flags.task.as_ref().and_then(|t| t.next_task_id.clone())),
                    "back" if flags.task.is_some() => send(Intent::Back),
                    "inspector" => send(Intent::ToggleInspector),
                    "dictate" if flags.can_dictate => send(Intent::ToggleDictation),
                    _ => {}
                }
            }
        }
    });
    rsx! {}
}

/// The Chats tab: the list as a column of its own beside the conversation on a wide window; the
/// list, then the conversation over it, on a narrow one.
#[component]
fn ChatsLayout(list: ChatListView, chat: Option<ChatView>, open: bool, online: bool) -> Element {
    let wide: Wide = use_context();
    if wide.0() {
        rsx! {
            div { class: "chats wide",
                ChatListScreen { view: list, wide: true }
                div { class: "chat-pane",
                    match &chat {
                        Some(view) => rsx! { ChatScreen { view: view.clone(), online } },
                        None => rsx! { div { class: "empty", "Select a thread, or start a new one." } },
                    }
                }
                if let Some(chat) = &chat
                    && chat.drawer_open
                    && let Some(drawer) = &chat.drawer
                {
                    aside { class: "drawer", aria_label: "Session details",
                        Drawer { view: drawer.clone(), sheet: false, copy: chat.copy_actions.clone() }
                    }
                }
            }
        }
    } else {
        rsx! {
            div { class: "chats",
                match chat {
                    Some(view) if open => rsx! {
                        ChatScreen { view: view.clone(), online }
                        if view.drawer_open && let Some(drawer) = view.drawer {
                            DrawerSheet { view: drawer, copy: view.copy_actions.clone() }
                        }
                    },
                    _ => rsx! { ChatListScreen { view: list, wide: false } },
                }
            }
        }
    }
}

/// The schedule list and detail last seen: the screen is only the top of the navigation stack, but
/// the editor opens over them and a wide window shows both.
#[derive(Default)]
struct ScheduleCache {
    list: Option<ScheduledView>,
    detail: Option<ScheduleDetailView>,
}

#[component]
pub fn Shell(view: AppView) -> Element {
    let schedules =
        use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(ScheduleCache::default())));
    match &view.screen {
        ScreenView::Scheduled { view } => {
            let mut cache = schedules.borrow_mut();
            cache.list = Some(view.clone());
            cache.detail = None;
        }
        ScreenView::ScheduleDetail { view } => schedules.borrow_mut().detail = Some(view.clone()),
        _ => {}
    }
    let on_schedules = matches!(
        view.screen,
        ScreenView::Scheduled { .. }
            | ScreenView::ScheduleDetail { .. }
            | ScreenView::ScheduleEditor { .. }
    );
    let stale = match &view.screen {
        ScreenView::Plans { view } => view.stale,
        ScreenView::PlanDetail { view } => view.stale,
        ScreenView::TaskDetail { view } => view.stale,
        ScreenView::Run { view } => view.stale,
        ScreenView::Projects { view } => view.stale,
        ScreenView::ProjectDetail { view } => view.stale,
        ScreenView::ProjectEditor { view } => view.stale,
        ScreenView::Repositories { view } => view.stale,
        ScreenView::RepositoryDetail { view } => view.stale,
        ScreenView::Search { view } => view.stale,
        ScreenView::Usage { view } => view.stale,
        ScreenView::Settings { .. } => false,
        ScreenView::ChatList { view, .. } => view.stale,
        ScreenView::Chat { list, .. } => list.stale,
        ScreenView::Scheduled { view } => view.stale,
        ScreenView::ScheduleDetail { view } => view.stale,
        ScreenView::ScheduleEditor { view } => view.stale,
    };
    let mut wide = use_signal(|| true);
    use_context_provider(|| Wide(wide));
    use_future(move || async move {
        let mut listener = document::eval(WIDE_LISTENER);
        while let Ok(now) = listener.recv::<bool>().await {
            wide.set(now);
            send(Intent::SetWidthClass {
                width: if now {
                    WidthClass::Wide
                } else {
                    WidthClass::Narrow
                },
            });
        }
    });
    // The chat on screen, if any: a narrow window shows it only once opened.
    let shown = match &view.screen {
        ScreenView::ChatList { selected, .. } if wide() => selected.as_ref(),
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    };
    let (can_new, can_stop) = match &view.screen {
        ScreenView::ChatList { view, selected } => (
            view.can_write,
            selected.as_ref().is_some_and(|chat| chat.can_stop),
        ),
        ScreenView::Chat { view, list } => (list.can_write, view.can_stop),
        _ => (false, false),
    };
    let can_drawer = shown.is_some();
    let can_dictate = shown.is_some_and(|chat| {
        let dictation = &chat.composer.dictation;
        dictation.can_start || dictation.can_stop
    });
    let drawer_open = shown.is_some_and(|chat| chat.drawer_open);
    let session_actions = shown
        .filter(|_| view.connection.online)
        .map(|chat| chat.session_actions.clone())
        .filter(|actions| !actions.is_empty());
    let sheet_open = !wide() && shown.is_some_and(|chat| chat.drawer_open && chat.drawer.is_some());
    let on_chats = matches!(
        view.screen,
        ScreenView::ChatList { .. } | ScreenView::Chat { .. }
    );
    let task_keys = match &view.screen {
        ScreenView::TaskDetail { view } => Some(TaskKeys {
            plan_id: view.plan_id.clone(),
            previous_task_id: view.previous_task_id.clone(),
            next_task_id: view.next_task_id.clone(),
        }),
        _ => None,
    };
    // A plan or task detail has an inspector: its own scroll column, so the content does not scroll.
    let inspector = match &view.screen {
        ScreenView::PlanDetail { view } => Some(view.inspector_open),
        ScreenView::TaskDetail { view } => Some(view.inspector_open),
        _ => None,
    };
    let content_class = if on_chats || on_schedules || inspector.is_some() {
        "content fill"
    } else {
        "content"
    };
    let online = view.connection.online;
    let commander = view.commander.clone();
    let app_class = if view.sidebar_hidden {
        "app sidebar-hidden"
    } else {
        "app"
    };
    rsx! {
        div { class: "{app_class}",
            commander::CommanderHotkey {}
            crate::shortcuts::ShortcutKeys {}
            Hotkeys {
                can_history_back: view.can_go_history_back,
                can_history_forward: view.can_go_forward,
                can_new,
                can_stop,
                sheet_open,
                task: task_keys,
                can_dictate,
            }
            TabBar { selected: view.tab, settings_pages: view.settings_pages.clone() }
            div { class: "main",
                Header {
                    title: view.title.clone(),
                    can_go_back: view.can_go_back,
                    connection: view.connection.clone(),
                    drawer: can_drawer.then_some(drawer_open),
                    inspector,
                    session_actions,
                }
                if stale {
                    div { class: "stale",
                        if view.connection.online {
                            "Showing saved data: it has not been refreshed yet."
                        } else {
                            "Showing saved data: the daemon is unreachable."
                        }
                    }
                }
                div { class: "{content_class}",
                    match view.screen {
                        ScreenView::Plans { view } => rsx! { plans::PlansScreen { view } },
                        ScreenView::PlanDetail { view } => rsx! { detail::DetailScreen { view } },
                        ScreenView::TaskDetail { view } => rsx! { task::TaskScreen { view } },
                        ScreenView::Run { view } => rsx! { run::RunScreen { view } },
                        ScreenView::Projects { view } => rsx! { projects::ProjectsScreen { view } },
                        ScreenView::ProjectDetail { view } => rsx! { projects::ProjectDetailScreen { view } },
                        ScreenView::ProjectEditor { view } => rsx! { projects::ProjectEditorScreen { view } },
                        ScreenView::Repositories { view } => rsx! { projects::RepositoriesScreen { view } },
                        ScreenView::RepositoryDetail { view } => rsx! { projects::RepositoryDetailScreen { view } },
                        ScreenView::Search { view } => rsx! { search::SearchScreen { view } },
                        ScreenView::Usage { view } => rsx! { usage::UsageScreen { view } },
                        ScreenView::Settings { view } => rsx! { settings::SettingsScreen { view } },
                        ScreenView::ChatList { view, selected } => rsx! {
                            ChatsLayout { list: view, chat: selected, open: false, online }
                        },
                        ScreenView::Chat { view, list } => rsx! {
                            ChatsLayout { list, chat: Some(view), open: true, online }
                        },
                        ScreenView::Scheduled { .. }
                        | ScreenView::ScheduleDetail { .. } => rsx! {
                            ScheduledLayout {
                                list: schedules.borrow().list.clone(),
                                detail: schedules.borrow().detail.clone(),
                                editor: None,
                                online,
                            }
                        },
                        ScreenView::ScheduleEditor { view } => rsx! {
                            ScheduledLayout {
                                list: schedules.borrow().list.clone(),
                                detail: schedules.borrow().detail.clone(),
                                editor: Some(view),
                                online,
                            }
                        },
                    }
                }
            }
            if let Some(view) = commander {
                commander::Commander { view }
            }
        }
    }
}

#[component]
fn Header(
    title: String,
    can_go_back: bool,
    connection: ConnectionView,
    drawer: Option<bool>,
    inspector: Option<bool>,
    session_actions: Option<Vec<SessionActionView>>,
) -> Element {
    rsx! {
        header { class: "header",
            if can_go_back {
                button { class: "back", aria_label: "Back", onclick: move |_| send(Intent::Back), "‹" }
            }
            h1 { class: "title", "{title}" }
            if let Some(actions) = session_actions {
                crate::chat::SessionMenu { actions }
            }
            if let Some(open) = drawer {
                button {
                    class: if open { "icon-btn pressed" } else { "icon-btn" },
                    aria_label: if open { "Hide session details" } else { "Show session details" },
                    aria_pressed: "{open}",
                    title: if open { "Hide session details (Cmd+I)" } else { "Show session details (Cmd+I)" },
                    onclick: move |_| send(Intent::ToggleChatDrawer),
                    Icon { d: ICON_DRAWER }
                }
            }
            if let Some(open) = inspector {
                button {
                    class: if open { "icon-btn pressed" } else { "icon-btn" },
                    aria_label: if open { "Hide details" } else { "Show details" },
                    aria_pressed: "{open}",
                    title: if open { "Hide details" } else { "Show details" },
                    onclick: move |_| send(Intent::ToggleInspector),
                    Icon { d: ICON_DRAWER }
                }
            }
            button {
                class: "icon-btn",
                aria_label: "Refresh",
                title: "Refresh",
                onclick: move |_| send(Intent::Refresh),
                "↻"
            }
            div { title: connection.detail.clone().unwrap_or_default(),
                Pill { label: connection.label.clone(), tone: connection.tone }
            }
        }
    }
}

#[component]
fn TabBar(selected: Tab, settings_pages: Vec<SettingsPageEntry>) -> Element {
    rsx! {
        nav { class: "tabs",
            div { class: "brand", "OpenThrottle" }
            TabButton { tab: Tab::Plans, selected, label: "Plans", icon: "M4 6h16M4 12h16M4 18h10" }
            TabButton { tab: Tab::Chats, selected, label: "Threads", icon: "M4 5h16v11H9l-5 4zM8 9h8M8 12h5" }
            TabButton { tab: Tab::Scheduled, selected, label: "Scheduled", icon: "M12 7v5l3 2M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18z" }
            TabButton { tab: Tab::Projects, selected, label: "Projects", icon: "M3 7h6l2 2h10v10H3zM3 7V5h6l2 2" }
            TabButton { tab: Tab::Repositories, selected, label: "Repositories", icon: "M6 3v12M18 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9" }
            TabButton { tab: Tab::Search, selected, label: "Search", icon: "M11 4a7 7 0 1 0 0 14a7 7 0 0 0 0-14zM20 20l-4-4" }
            TabButton { tab: Tab::Usage, selected, label: "Usage", icon: "M4 20V10M10 20V4M16 20v-8M22 20H2" }
            TabButton {
                tab: Tab::Settings,
                selected,
                label: "Settings",
                icon: "M12 8a4 4 0 1 0 0 8a4 4 0 0 0 0-8zM12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2",
            }
            // Settings' pages, only while it is selected (empty otherwise).
            if !settings_pages.is_empty() {
                div { class: "tab-subitems", role: "group", aria_label: "Settings pages",
                    for entry in settings_pages {
                        {
                            let page = entry.page;
                            rsx! {
                                button {
                                    key: "{entry.label}",
                                    class: if entry.selected { "tab-sub selected" } else { "tab-sub" },
                                    aria_current: if entry.selected { "page" } else { "false" },
                                    onclick: move |_| send(Intent::OpenSettingsPage { page }),
                                    "{entry.label}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn TabButton(tab: Tab, selected: Tab, label: String, icon: String) -> Element {
    let class = if tab == selected {
        "tab selected"
    } else {
        "tab"
    };
    rsx! {
        button { class: "{class}", onclick: move |_| send(Intent::OpenTab { tab }),
            svg {
                class: "tab-icon",
                view_box: "0 0 24 24",
                fill: "none",
                stroke: "currentColor",
                stroke_width: "2",
                stroke_linecap: "round",
                stroke_linejoin: "round",
                path { d: "{icon}" }
            }
            span { class: "tab-label", "{label}" }
        }
    }
}

/// A banner for a screen's optional message.
#[component]
pub fn ScreenBanner(banner: Option<String>, tone: ot_app_core::Tone) -> Element {
    match banner {
        Some(text) => rsx! { Banner { text, tone } },
        None => rsx! {},
    }
}
