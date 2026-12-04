//! The chrome around every screen: tabs (sidebar wide, bottom bar narrow), header, banners.

use dioxus::prelude::*;
use ot_app_core::{
    AppView, ConnectionAction, ConnectionView, Control, Intent, ScreenView, SessionActionView,
    SettingsPageEntry, StepDirection, Tab, TabEntry, Tone, WidthClass,
};

use crate::chat::ChatScreen;
use crate::chat_list::{ChatListScreen, open_chat};
use crate::common::{Banner, Dot, Icon, Wide, control_tooltip, send};
use crate::drawer::{Drawer, DrawerSheet};
use crate::scheduled::ScheduledLayout;
use crate::{commander, detail, issues, plans, projects, run, search, settings, task, usage};
use ot_app_core::{ChatListView, ChatView};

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
  // Keys typed into a terminal are the terminal's (Esc, the arrows, Cmd/Alt chords included).
  if (event.target.closest && event.target.closest('.xterm')) return;
  // Esc on a toast's button dismisses that toast (the toast's own handler), nothing else.
  if (event.key === 'Escape' && event.target.closest && event.target.closest('.toasts')) return;
  const plain = !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey;
  // The inspector's sheet is over the plan or task: Esc closes it before anything else.
  if (plain && event.key === 'Escape' && document.querySelector('.drawer.inspector.sheet')
      && !document.querySelector('.cmd-panel')) {
    event.preventDefault();
    dioxus.send('inspector');
    return;
  }
  // Esc in the plan chat dock (or with its sheet open) folds the dock, never leaves the screen.
  if (plain && event.key === 'Escape' && !document.querySelector('.cmd-panel')
      && ((event.target.closest && event.target.closest('.dock')) || document.querySelector('.dock.sheet'))) {
    event.preventDefault();
    dioxus.send('dock');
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

const ICON_SIDEBAR: &str = "M3 5h18v14H3zM9 5v14";
const ICON_DRAWER: &str = "M3 5h18v14H3zM15 5v14";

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
    /// The task screen is showing: ← / → step along its plan (app-core resolves where to, from the
    /// task on screen) and Esc goes back to the plan.
    on_task: bool,
    /// Cmd/Ctrl+Shift+M starts or finishes dictation into the composer.
    can_dictate: bool,
    /// The plan chat dock is expanded: Esc in it collapses it.
    dock_expanded: bool,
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
    on_task: bool,
    can_dictate: bool,
    dock_expanded: bool,
) -> Element {
    let wide: Wide = use_context();
    let flags = use_hook(|| std::rc::Rc::new(std::cell::RefCell::new(HotkeyFlags::default())));
    flags.replace(HotkeyFlags {
        can_history_back,
        can_history_forward,
        can_new,
        can_stop,
        sheet_open,
        on_task,
        can_dictate,
        dock_expanded,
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
                match key.as_str() {
                    "history-back" if flags.can_history_back => send(Intent::HistoryBack),
                    "history-forward" if flags.can_history_forward => {
                        send(Intent::HistoryForward);
                    }
                    "new" if flags.can_new => open_chat(*wide.0.peek(), None),
                    "stop" if flags.sheet_open => send(Intent::ToggleChatDrawer),
                    "stop" if flags.can_stop => send(Intent::StopChat),
                    "previous" if flags.on_task => send(Intent::StepTask {
                        direction: StepDirection::Previous,
                    }),
                    "next" if flags.on_task => send(Intent::StepTask {
                        direction: StepDirection::Next,
                    }),
                    "back" if flags.on_task => send(Intent::Back),
                    "inspector" => send(Intent::ToggleInspector),
                    "dock" if flags.dock_expanded => {
                        send(Intent::SetChatDockExpanded { expanded: false });
                    }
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

#[component]
pub fn Shell(view: AppView) -> Element {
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
        ScreenView::Issues { view } => view.stale,
        ScreenView::Search { view } => view.stale,
        ScreenView::Usage { view } => view.stale,
        ScreenView::Settings { .. } => false,
        ScreenView::ChatList { view, .. } => view.stale,
        ScreenView::Chat { list, .. } => list.stale,
        ScreenView::Scheduled { view } => view.stale,
        ScreenView::ScheduleDetail { view, .. } => view.stale,
        ScreenView::ScheduleEditor { view, .. } => view.stale,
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
    let on_task = matches!(view.screen, ScreenView::TaskDetail { .. });
    let dock_expanded = match &view.screen {
        ScreenView::PlanDetail { view } => view.dock.expanded,
        ScreenView::TaskDetail { view } => view.dock.expanded,
        _ => false,
    };
    // A plan or task detail has an inspector: its own scroll column, so the content does not scroll.
    let inspector = match &view.screen {
        ScreenView::PlanDetail { view } => Some(view.inspector_open),
        ScreenView::TaskDetail { view } => Some(view.inspector_open),
        _ => None,
    };
    let on_issues = matches!(view.screen, ScreenView::Issues { .. });
    let content_class = if on_chats || on_schedules || on_issues || inspector.is_some() {
        "content fill"
    } else {
        "content"
    };
    let online = view.connection.online;
    let commander = view.commander.clone();
    let toasts = view.toasts.clone();
    let toast_overflow = view.toast_overflow;
    // Which dock the page shows (and how tall it is by mode), so the toast inset is re-measured
    // when it changes and not on every push.
    let dock_key = match &view.screen {
        ScreenView::PlanDetail { view } => format!("plan:{}", view.dock.expanded),
        ScreenView::TaskDetail { view } => format!("task:{}", view.dock.expanded),
        _ => String::new(),
    };
    let terminal_panel = view.terminal_panel.clone();
    let app_class = if view.sidebar_hidden {
        "app sidebar-hidden"
    } else {
        "app"
    };
    rsx! {
        div { class: "{app_class}",
            commander::CommanderHotkey {}
            crate::shortcuts::ShortcutKeys { chords: view.action_chords.clone() }
            Hotkeys {
                can_history_back: view.can_go_history_back,
                can_history_forward: view.can_go_forward,
                can_new,
                can_stop,
                sheet_open,
                on_task,
                can_dictate,
                dock_expanded,
            }
            TabBar { selected: view.tab, tabs: view.tabs.clone(), settings_pages: view.settings_pages.clone() }
            div { class: "main",
                Header {
                    sidebar_hidden: view.sidebar_hidden,
                    title: view.title.clone(),
                    can_go_back: view.can_go_back,
                    connection: view.connection.clone(),
                    drawer: can_drawer.then_some(drawer_open),
                    inspector,
                    session_actions,
                    terminal_open: view.terminal_panel.open,
                    terminal_running: view.terminal_panel.running_count,
                }
                ConnectionRow { stale, connection: view.connection.clone() }
                div { class: "{content_class}",
                    match view.screen {
                        ScreenView::Plans { view } => rsx! { plans::PlansScreen { view } },
                        ScreenView::PlanDetail { view } => rsx! { detail::DetailScreen { view, online } },
                        ScreenView::TaskDetail { view } => rsx! { task::TaskScreen { view, online } },
                        ScreenView::Run { view } => rsx! { run::RunScreen { view } },
                        ScreenView::Projects { view } => rsx! { projects::ProjectsScreen { view } },
                        ScreenView::ProjectDetail { view } => rsx! { projects::ProjectDetailScreen { view } },
                        ScreenView::ProjectEditor { view } => rsx! { projects::ProjectEditorScreen { view } },
                        ScreenView::Repositories { view } => rsx! { projects::RepositoriesScreen { view } },
                        ScreenView::RepositoryDetail { view } => rsx! { projects::RepositoryDetailScreen { view } },
                        ScreenView::Issues { view } => rsx! { issues::IssuesScreen { view } },
                        ScreenView::Search { view } => rsx! { search::SearchScreen { view } },
                        ScreenView::Usage { view } => rsx! { usage::UsageScreen { view } },
                        ScreenView::Settings { view } => rsx! { settings::SettingsScreen { view } },
                        ScreenView::ChatList { view, selected } => rsx! {
                            ChatsLayout { list: view, chat: selected, open: false, online }
                        },
                        ScreenView::Chat { view, list } => rsx! {
                            ChatsLayout { list, chat: Some(view), open: true, online }
                        },
                        ScreenView::Scheduled { view } => rsx! {
                            ScheduledLayout {
                                list: view,
                                detail: None,
                                editor: None,
                                online,
                            }
                        },
                        ScreenView::ScheduleDetail { view, list } => rsx! {
                            ScheduledLayout {
                                list,
                                detail: Some(view),
                                editor: None,
                                online,
                            }
                        },
                        ScreenView::ScheduleEditor { view, list, detail } => rsx! {
                            ScheduledLayout { list, detail, editor: Some(view), online }
                        },
                    }
                }
                crate::terminal::TerminalPanel { panel: terminal_panel }
            }
            if let Some(view) = commander {
                commander::Commander { view }
            }
            crate::toasts::Toasts { toasts: toasts, overflow: toast_overflow, dock_key }
        }
    }
}

#[component]
fn Header(
    sidebar_hidden: bool,
    title: String,
    can_go_back: bool,
    connection: ConnectionView,
    drawer: Option<bool>,
    inspector: Option<bool>,
    session_actions: Option<Vec<SessionActionView>>,
    terminal_open: bool,
    terminal_running: u32,
) -> Element {
    let sidebar = if sidebar_hidden {
        Control::ShowSidebar
    } else {
        Control::HideSidebar
    };
    let details = if drawer == Some(true) {
        Control::HideSessionDetails
    } else {
        Control::ShowSessionDetails
    };
    rsx! {
        header { class: "header",
            button {
                class: "icon-btn sidebar-toggle",
                aria_label: sidebar.label(),
                aria_pressed: "{!sidebar_hidden}",
                title: control_tooltip(sidebar),
                onclick: move |_| crate::shortcuts::toggle_sidebar(),
                Icon { d: ICON_SIDEBAR }
            }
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
                    aria_label: details.label(),
                    aria_pressed: "{open}",
                    title: control_tooltip(details),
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
                class: if terminal_open { "icon-btn pressed" } else { "icon-btn" },
                aria_label: if terminal_open { "Hide terminal" } else { "Show terminal" },
                aria_pressed: "{terminal_open}",
                title: if terminal_open { "Hide terminal (Cmd+J)" } else { "Show terminal (Cmd+J)" },
                onclick: move |_| send(Intent::ToggleTerminalPanel),
                Icon { d: crate::terminal::ICON_TERMINAL }
                if terminal_running > 0 {
                    span { class: "term-badge", "{terminal_running}" }
                }
            }
            button {
                class: "icon-btn",
                aria_label: "Refresh",
                title: "Refresh",
                onclick: move |_| send(Intent::Refresh),
                "↻"
            }
            // The tone's dot alone; the label shows beside it on hover, the tooltip carries the
            // detail, and a screen reader hears the whole status.
            span {
                class: "conn",
                role: "status",
                title: connection.detail.clone().unwrap_or_else(|| connection.label.clone()),
                aria_label: [Some(connection.label.clone()), connection.detail.clone()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(", "),
                span { class: "conn-label", aria_hidden: "true", "{connection.label}" }
                Dot { tone: connection.tone, active: false }
            }
        }
    }
}

#[component]
fn TabBar(selected: Tab, tabs: Vec<TabEntry>, settings_pages: Vec<SettingsPageEntry>) -> Element {
    rsx! {
        nav { class: "tabs",
            div { class: "brand", "OpenThrottle" }
            for entry in tabs {
                TabButton {
                    key: "{tab_label(entry.tab)}",
                    tab: entry.tab,
                    selected,
                    label: tab_label(entry.tab),
                    icon: tab_icon(entry.tab),
                    count: entry.count,
                }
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

const fn tab_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Plans => "Plans",
        Tab::Chats => "Threads",
        Tab::Scheduled => "Scheduled",
        Tab::Projects => "Projects",
        Tab::Repositories => "Repositories",
        Tab::Issues => "Issues",
        Tab::Search => "Search",
        Tab::Usage => "Usage",
        Tab::Settings => "Settings",
    }
}

/// One 24-unit stroke path per tab. The Threads bubble spans x 4..20, as Plans does.
const fn tab_icon(tab: Tab) -> &'static str {
    match tab {
        Tab::Plans => "M4 6h16M4 12h16M4 18h10",
        Tab::Chats => {
            "M12 4.5c4.1 0 7.5 2.8 7.5 6.3s-3.4 6.3-7.5 6.3c-1 0-1.9-.2-2.8-.5L5 18.5l1.2-3.4C5.1 14 4.5 12.5 4.5 10.8c0-3.5 3.4-6.3 7.5-6.3z"
        }
        Tab::Scheduled => "M12 7v5l3 2M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18z",
        Tab::Projects => "M3 7h6l2 2h10v10H3zM3 7V5h6l2 2",
        Tab::Repositories => {
            "M6 3v12M18 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9"
        }
        // A circle holding an exclamation mark: an issue.
        Tab::Issues => "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 8v5M12 16h.01",
        Tab::Search => "M11 4a7 7 0 1 0 0 14a7 7 0 0 0 0-14zM20 20l-4-4",
        Tab::Usage => "M4 20V10M10 20V4M16 20v-8M22 20H2",
        Tab::Settings => {
            "M12 8a4 4 0 1 0 0 8a4 4 0 0 0 0-8zM12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2"
        }
    }
}

#[component]
fn TabButton(tab: Tab, selected: Tab, label: String, icon: String, count: Option<u32>) -> Element {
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
            if let Some(count) = count {
                span { class: "tab-count", "{count}" }
            }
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

/// The banner over a screen that shows saved data (OT plan 1859ca43), the same one the SwiftUI app
/// draws (`ConnectionBanner.swift`). app-core decides the words, the tone, the spinner and the
/// buttons: a daemon that is starting gets a quiet line with a spinner, one that is down a warning
/// with a way out.
#[component]
fn ConnectionRow(stale: bool, connection: ConnectionView) -> Element {
    let Some(banner) = connection.banner.clone() else {
        return rsx! {
            if stale && connection.online {
                div { class: "stale", "Showing saved data. It has not been refreshed yet." }
            }
        };
    };
    // Starting is news, not a problem: no warning colour until there is something to do.
    let quiet = !matches!(banner.tone, Tone::Warning | Tone::Danger);
    let class = if quiet {
        "conn-banner quiet".to_owned()
    } else {
        format!("conn-banner {}", crate::common::tone(banner.tone))
    };
    let diagnostics = connection.diagnostics.clone();
    rsx! {
        div { class: "{class}", role: "status",
            if banner.busy {
                span { class: "conn-spinner", aria_hidden: "true" }
            }
            span { class: "conn-banner-text", "{banner.text}" }
            for action in banner.actions.iter().copied() {
                // Only a host that runs the daemon can open its Login Items: the Mac app.
                if action != ConnectionAction::OpenLoginItems {
                    button {
                        key: "{action:?}",
                        class: "btn conn-banner-action",
                        onclick: {
                            let diagnostics = diagnostics.clone();
                            move |_| match action {
                                ConnectionAction::TryAgain => send(Intent::RetryConnection),
                                ConnectionAction::CopyDiagnostics => {
                                    crate::common::copy(&diagnostics, "Diagnostics");
                                }
                                ConnectionAction::OpenLoginItems => {}
                            }
                        },
                        {action_label(action)}
                    }
                }
            }
        }
    }
}

fn action_label(action: ConnectionAction) -> &'static str {
    match action {
        ConnectionAction::TryAgain => "Try Again",
        ConnectionAction::OpenLoginItems => "Open Login Items…",
        ConnectionAction::CopyDiagnostics => "Copy Diagnostics",
    }
}
