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
    Intent, SettingsGroupEntry, SettingsSearchHit, no_settings_match, search_settings,
};

use crate::common::send;

/// A left chevron, for "Back to app".
const ICON_BACK: &str = "m15 18-6-6 6-6";

#[component]
pub(crate) fn SettingsSidebar(groups: Vec<SettingsGroupEntry>) -> Element {
    // The query is the field's own: it narrows the links and goes when Settings is left.
    let mut query = use_signal(String::new);
    let searching = !query.read().trim().is_empty();
    let hits = search_settings(&query.read());
    let first = hits.first().cloned();
    rsx! {
        nav { class: "tabs settings-nav", aria_label: "Settings",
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
