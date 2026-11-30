//! The chrome around every screen: tabs (sidebar wide, bottom bar narrow), header, banners.

use dioxus::prelude::*;
use ot_app_core::{AppView, ConnectionView, Intent, ScreenView, Tab};

use crate::common::{Banner, Pill, send};
use crate::{detail, plans, run, search, settings, task};

#[component]
pub fn Shell(view: AppView) -> Element {
    let stale = match &view.screen {
        ScreenView::Plans { view } => view.stale,
        ScreenView::PlanDetail { view } => view.stale,
        ScreenView::TaskDetail { view } => view.stale,
        ScreenView::Run { view } => view.stale,
        ScreenView::Search { view } => view.stale,
        ScreenView::Settings { .. } => false,
    };
    rsx! {
        div { class: "app",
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
                div { class: "content",
                    match view.screen {
                        ScreenView::Plans { view } => rsx! { plans::PlansScreen { view } },
                        ScreenView::PlanDetail { view } => rsx! { detail::DetailScreen { view } },
                        ScreenView::TaskDetail { view } => rsx! { task::TaskScreen { view } },
                        ScreenView::Run { view } => rsx! { run::RunScreen { view } },
                        ScreenView::Search { view } => rsx! { search::SearchScreen { view } },
                        ScreenView::Settings { view } => rsx! { settings::SettingsScreen { view } },
                    }
                }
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
