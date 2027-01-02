//! Settings' own sidebar, drawn in place of the app sidebar while Settings is on show (a wide
//! window; a narrow one keeps its bottom tab bar and the page picker). From the top: "Back to
//! app" (Esc too, see `shell::KEY_LISTENER`), the "Settings" heading, the "Search settings" field,
//! then the pages under their group headings with the one on show marked `aria-current`.
//!
//! Typing in the search field swaps the page links for the results (`ot_app_core::search_settings`):
//! each one its title over where it is ("Worktrees › Cleanup"). Picking a row opens its page,
//! scrolled to the row and highlighted; picking a page opens it. Return picks the first result.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, SettingsGroupEntry, SettingsPage, SettingsSearchHit, Tab, no_settings_match,
    search_settings,
};

use crate::common::send;
use crate::shell::tab_icon;

/// A left chevron, for "Back to app".
const ICON_BACK: &str = "m15 18-6-6 6-6";

/// One 24-unit stroke path per page, drawn like the app sidebar's: a page about one of its
/// screens (Source control, Issues, Automation runs) wears that screen's icon.
const fn page_icon(page: SettingsPage) -> &'static str {
    match page {
        // Three sliders, each with its knob.
        SettingsPage::General => {
            "M4 6h9M17 6h3M15 4v4M4 12h3M11 12h9M9 10v4M4 18h11M19 18h1M17 16v4"
        }
        // A circle split down the middle: light and dark.
        SettingsPage::Appearance => {
            "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 3v18M12 7h4M12 11h6M12 15h5"
        }
        // A speech bubble with a clock hand: threads that carry on by themselves.
        SettingsPage::Threads => "M4 5h16v11H9l-5 4zM12 8v3l2 1",
        SettingsPage::Terminal => crate::terminal::ICON_TERMINAL,
        // A microphone on its stand.
        SettingsPage::Dictation => {
            "M12 3a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3zM19 11a7 7 0 0 1-14 0M12 18v3"
        }
        // A window between the corners of a viewfinder.
        SettingsPage::SnapShots => "M3 7V4h3M18 4h3v3M21 17v3h-3M6 20H3v-3M7 8h10v8H7zM7 11h10",
        // A tray with an arrow into it: sessions brought in.
        SettingsPage::Import => "M12 3v12M7 10l5 5 5-5M4 17v3h16v-3",
        // A prompt: the CLIs are run from one.
        SettingsPage::AgentClis => "M4 7l5 5-5 5M12 17h8",
        // A chip.
        SettingsPage::Models => {
            "M7 7h10v10H7zM10 10h4v4h-4zM10 3v4M14 3v4M10 17v4M14 17v4M3 10h4M3 14h4M17 10h4M17 14h4"
        }
        // A plug: servers and skills plugged into the agents.
        SettingsPage::Mcp => "M9 3v5M15 3v5M7 8h10v3a5 5 0 0 1-10 0zM12 16v5",
        SettingsPage::Browser => crate::browser_pane::ICON_GLOBE,
        // A phone in front of a tablet.
        SettingsPage::Devices => "M4 4h12v3M4 4v14h6M12 9h8v12h-8zM15 18h2",
        // Two links of a chain.
        SettingsPage::ConnectedAgents => {
            "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"
        }
        // Stacked sheets: copies of one repository side by side.
        SettingsPage::Worktrees => "M12 3l9 5-9 5-9-5zM3 12l9 5 9-5M3 16l9 5 9-5",
        SettingsPage::SourceControl => tab_icon(Tab::Repositories),
        SettingsPage::Issues => tab_icon(Tab::Issues),
        // A shield, as the composer's access button.
        SettingsPage::Permissions => "M12 3l8 3v6c0 5-3.500 8-8 9c-4.500-1-8-4-8-9V6z",
        SettingsPage::Automations => tab_icon(Tab::Automations),
        // A phone.
        SettingsPage::PairedDevices => "M7 2h10v20H7zM11 18h2",
        // A laptop beside a screen: another computer.
        // A key.
        SettingsPage::Secrets => {
            "M8 11a4 4 0 1 0 0 8a4 4 0 0 0 0-8zM11 12l9-9M16 7l3 3M13.500 9.500l2 2"
        }
        SettingsPage::Machines => "M3 5h12v9H3zM1 18h16M17 9h4v10h-4z",
        // A disk: a stack of three plates.
        SettingsPage::Storage => {
            "M4 6c0-1.700 3.500-3 8-3s8 1.300 8 3-3.500 3-8 3-8-1.300-8-3zM4 6v6c0 1.700 3.500 3 8 3s8-1.300 8-3V6M4 12v6c0 1.700 3.500 3 8 3s8-1.300 8-3v-6"
        }
        // An arrow rising out of a tray: a download.
        SettingsPage::Updates => "M12 3v12M7 10l5 5 5-5M4 20h16",
        // Reached from Updates, so it is not listed and wears no icon of its own.
        SettingsPage::Licenses => page_icon(SettingsPage::Updates),
        // A pulse.
        SettingsPage::Diagnostics => "M3 12h4l3-8 4 16 3-8h4",
    }
}

#[component]
pub(crate) fn SettingsSidebar(
    groups: Vec<SettingsGroupEntry>,
    sidebar_width: Option<u32>,
    sidebar: crate::panels::Phase,
) -> Element {
    // The query is the field's own: it narrows the links and goes when Settings is left.
    let mut query = use_signal(String::new);
    let searching = !query.read().trim().is_empty();
    let mut hits = search_settings(&query.read());
    // A page that is not listed here (SnapShots with nothing to capture with) is not found either.
    hits.retain(|hit| {
        let mut listed = groups.iter().flat_map(|group| &group.pages);
        listed.any(|entry| entry.page == hit.page.listed_as())
    });
    let first = hits.first().cloned();
    rsx! {
        nav {
            class: "tabs settings-nav",
            "data-slot": "sidebar",
            aria_label: "Settings",
            "data-panel": "left",
            "data-panel-state": sidebar.name(),
            "inert": sidebar.inert(),
            crate::sidebar_resize::SidebarGrip { width: sidebar_width }
            button {
                class: "tab settings-back",
                "data-tip": "Back to app (Esc)",
                onclick: move |_| send(Intent::LeaveSettings),
                svg {
                    class: "tab-icon",
                    view_box: "0 0 24 24",
                    fill: "none",
                    stroke: "currentColor",
                    stroke_width: "2",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                    path { d: "{ICON_BACK}" }
                }
                span { class: "tab-label", "Back to app" }
                span { class: "tab-jump-key mono", "Esc" }
            }
            h2 { class: "settings-nav-title", "Settings" }
            input {
                class: "field settings-search",
                r#type: "search",
                placeholder: "Search settings",
                aria_label: "Search settings",
                value: "{query}",
                oninput: move |event| query.set(event.value()),
                // Return opens the first match; Esc clears the field, then leaves Settings.
                onkeydown: move |event| match event.key() {
                    Key::Enter => {
                        if let Some(hit) = first.clone() {
                            event.prevent_default();
                            open(hit);
                        }
                    }
                    Key::Escape => {
                        event.prevent_default();
                        if query.peek().is_empty() {
                            send(Intent::LeaveSettings);
                        } else {
                            query.set(String::new());
                        }
                    }
                    _ => {}
                },
            }
            div { class: "tab-scroll",
                if searching {
                    div { class: "tab-section", role: "group", aria_label: "Search results",
                        for (index, hit) in hits.into_iter().enumerate() {
                            {
                                let pick = hit.clone();
                                rsx! {
                                    button {
                                        key: "{index}-{hit.title}",
                                        class: "tab settings-hit",
                                        "data-tip": "{hit.description}",
                                        onclick: move |_| open(pick.clone()),
                                        span { class: "tab-label", "{hit.title}" }
                                        span { class: "settings-hit-where", "{hit.location}" }
                                    }
                                }
                            }
                        }
                    }
                    if first.is_none() {
                        div { class: "settings-nav-empty", role: "status", {no_settings_match(&query.read())} }
                    }
                } else {
                    for group in groups {
                        div {
                            key: "{group.label}",
                            class: "tab-section",
                            role: "group",
                            aria_label: "{group.label}",
                            div { class: "tab-heading", "{group.label}" }
                            for entry in group.pages {
                                {
                                    let page = entry.page;
                                    rsx! {
                                        button {
                                            key: "{entry.label}",
                                            class: if entry.selected { "tab selected" } else { "tab" },
                                            "data-tip": "{entry.description}",
                                            aria_current: if entry.selected { "page" } else { "false" },
                                            onclick: move |_| send(Intent::OpenSettingsPage { page }),
                                            svg {
                                                class: "tab-icon",
                                                view_box: "0 0 24 24",
                                                fill: "none",
                                                stroke: "currentColor",
                                                stroke_width: "2",
                                                stroke_linecap: "round",
                                                stroke_linejoin: "round",
                                                "aria-hidden": "true",
                                                path { d: "{page_icon(page)}" }
                                            }
                                            span { class: "tab-label", "{entry.label}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Go to a search result: a row on its page, highlighted, or a page at its top.
fn open(hit: SettingsSearchHit) {
    let page = hit.page;
    send(match hit.key {
        Some(key) => Intent::OpenSettingsRow { page, key },
        None => Intent::OpenSettingsPage { page },
    });
}
