//! The chrome around every screen: tabs (sidebar wide, bottom bar narrow), header, banners.

use dioxus::prelude::*;
use ot_app_core::{AppView, ConnectionView, Intent, ScreenView, Tab};

use crate::chat::ChatScreen;
use crate::chat_list::{ChatListScreen, open_chat};
use crate::common::{Banner, Pill, Wide, send};
use crate::{commander, detail, plans, projects, run, search, settings, task};
use ot_app_core::{ChatListView, ChatView};

/// Tells the page's width class (the `700px` breakpoint of `app.css`) to Rust.
const WIDE_LISTENER: &str = r"
const query = window.matchMedia('(min-width: 701px)');
dioxus.send(query.matches);
query.addEventListener('change', (event) => dioxus.send(event.matches));
await new Promise(() => {});
";

/// Cmd/Ctrl+N and Esc, which the page reports and `Hotkeys` acts on.
const KEY_LISTENER: &str = r"
document.addEventListener('keydown', (event) => {
  if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'n') {
    event.preventDefault();
    dioxus.send('new');
  } else if (event.key === 'Escape' && !(event.target.closest && event.target.closest('.rename-input, .cmd-panel'))) {
    dioxus.send('stop');
  }
});
await new Promise(() => {});
";

#[derive(Clone, Copy, Default)]
struct HotkeyFlags {
    /// Cmd/Ctrl+N starts a chat.
    can_new: bool,
    /// Esc stops the running turn.
    can_stop: bool,
}

/// Keyboard shortcuts for the Chats tab. Draws nothing; the view says whether each applies.
#[component]
fn Hotkeys(can_new: bool, can_stop: bool) -> Element {
    let wide: Wide = use_context();
    let flags = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(HotkeyFlags::default())));
    flags.set(HotkeyFlags { can_new, can_stop });
    use_future(move || {
        let flags = flags.clone();
        async move {
            let mut listener = document::eval(KEY_LISTENER);
            while let Ok(key) = listener.recv::<String>().await {
                let flags = flags.get();
                match key.as_str() {
                    "new" if flags.can_new => open_chat(*wide.0.peek(), None),
                    "stop" if flags.can_stop => send(Intent::StopChat),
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
                    match chat {
                        Some(view) => rsx! { ChatScreen { view, online } },
                        None => rsx! { div { class: "empty", "Select a chat, or start a new one." } },
                    }
                }
            }
        }
    } else {
        rsx! {
            div { class: "chats",
                match chat {
                    Some(view) if open => rsx! { ChatScreen { view, online } },
                    _ => rsx! { ChatListScreen { view: list, wide: false } },
                }
            }
        }
    }
}

#[component]
pub fn Shell(view: AppView) -> Element {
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
        ScreenView::Settings { .. } => false,
        ScreenView::ChatList { view, .. } => view.stale,
        ScreenView::Chat { list, .. } => list.stale,
    };
    let mut wide = use_signal(|| true);
    use_context_provider(|| Wide(wide));
    use_future(move || async move {
        let mut listener = document::eval(WIDE_LISTENER);
        while let Ok(now) = listener.recv::<bool>().await {
            wide.set(now);
        }
    });
    let (can_new, can_stop) = match &view.screen {
        ScreenView::ChatList { view, selected } => (
            view.can_write,
            selected.as_ref().is_some_and(|chat| chat.can_stop),
        ),
        ScreenView::Chat { view, list } => (list.can_write, view.can_stop),
        _ => (false, false),
    };
    let on_chats = matches!(
        view.screen,
        ScreenView::ChatList { .. } | ScreenView::Chat { .. }
    );
    let content_class = if on_chats { "content fill" } else { "content" };
    let online = view.connection.online;
    let commander = view.commander.clone();
    rsx! {
        div { class: "app",
            commander::CommanderHotkey {}
            if on_chats {
                Hotkeys { can_new, can_stop }
            }
            TabBar { selected: view.tab }
            div { class: "main",
                Header { title: view.title.clone(), can_go_back: view.can_go_back, connection: view.connection.clone() }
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
                        ScreenView::Settings { view } => rsx! { settings::SettingsScreen { view } },
                        ScreenView::ChatList { view, selected } => rsx! {
                            ChatsLayout { list: view, chat: selected, open: false, online }
                        },
                        ScreenView::Chat { view, list } => rsx! {
                            ChatsLayout { list, chat: Some(view), open: true, online }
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
fn Header(title: String, can_go_back: bool, connection: ConnectionView) -> Element {
    rsx! {
        header { class: "header",
            if can_go_back {
                button { class: "back", aria_label: "Back", onclick: move |_| send(Intent::Back), "‹" }
            }
            h1 { class: "title", "{title}" }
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
fn TabBar(selected: Tab) -> Element {
    rsx! {
        nav { class: "tabs",
            div { class: "brand", "OpenThrottle" }
            TabButton { tab: Tab::Plans, selected, label: "Plans", icon: "M4 6h16M4 12h16M4 18h10" }
            TabButton { tab: Tab::Chats, selected, label: "Chats", icon: "M4 5h16v11H9l-5 4zM8 9h8M8 12h5" }
            TabButton { tab: Tab::Projects, selected, label: "Projects", icon: "M3 7h6l2 2h10v10H3zM3 7V5h6l2 2" }
            TabButton { tab: Tab::Repositories, selected, label: "Repositories", icon: "M6 3v12M18 9a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM6 21a3 3 0 1 0 0-6a3 3 0 0 0 0 6zM18 9a9 9 0 0 1-9 9" }
            TabButton { tab: Tab::Search, selected, label: "Search", icon: "M11 4a7 7 0 1 0 0 14a7 7 0 0 0 0-14zM20 20l-4-4" }
            TabButton {
                tab: Tab::Settings,
                selected,
                label: "Settings",
                icon: "M12 8a4 4 0 1 0 0 8a4 4 0 0 0 0-8zM12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M19 5l-2 2M7 17l-2 2",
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
