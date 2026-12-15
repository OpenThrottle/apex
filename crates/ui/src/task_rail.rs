//! The task rail: a left-hand list of rows under group headers (a plan's tasks under their waves,
//! or, for the Issues UI, issues under their status), the current row highlighted. It draws a
//! generic [`RailView`] and calls back with a row's id; the host screen decides what a click does.
//!
//! It is the inspector's sibling (`inspector.rs`): a column that scrolls on its own beside the
//! main pane on a wide window, and a sheet with a title and a close button on a narrow one, shown
//! while `open`.

use dioxus::prelude::*;
use ot_app_core::{RailGroupView, RailRowView, RailView};

use crate::common::{Dot, Icon, Wide};

const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";

/// The rail. Put it before the main pane in a flex row. `title` names it ("Tasks"); `open` and
/// `onclose` drive the narrow-window sheet and are ignored on a wide window, where it is always
/// shown. `onselect` gets the clicked row's id.
#[component]
pub fn TaskRail(
    view: RailView,
    title: String,
    open: bool,
    onclose: EventHandler<()>,
    onselect: EventHandler<String>,
    /// Drawn above the rows (a progress strip); it scrolls with them.
    head: Option<Element>,
    /// Whether the rail is a column beside the main pane; `None` follows the window's width class
    /// (a column when wide, a sheet when narrow). A screen short of room for its other columns
    /// passes `false` to keep the sheet on a wide window.
    inline: Option<bool>,
    /// A row's `data-tab` (see `crate::open_in_tab`) from its id, when its rows can open in a tab.
    tab_of: Option<Callback<String, String>>,
) -> Element {
    let wide: Wide = use_context();
    let wide = inline.unwrap_or_else(|| wide.0());
    // Keep the selected row on screen after a step, scrolling only when it is off screen ("nearest"
    // does nothing for a visible row), so the rail keeps the place the reader had in it.
    let selected: Option<String> = view
        .groups
        .iter()
        .flat_map(|g| &g.rows)
        .find(|r| r.selected)
        .map(|r| r.id.clone());
    use_effect(use_reactive!(|selected| {
        if selected.is_some() {
            document::eval(
                "requestAnimationFrame(() => { const row = document.querySelector('.rail-row.selected'); if (row) row.scrollIntoView({ block: 'nearest' }); });",
            );
        }
    }));
    let body = rsx! {
        if let Some(head) = &head {
            {head.clone()}
        }
        nav { class: "rail", aria_label: "{title}",
            for (index , group) in view.groups.iter().enumerate() {
                RailGroup { key: "{index}", group: group.clone(), onselect, tab_of }
            }
        }
    };
    if wide {
        return rsx! {
            aside { class: "drawer rail-pane", aria_label: "{title}",
                div { class: "drawer-body rail-body", {body} }
            }
        };
    }
    if !open {
        return rsx! {};
    }
    rsx! {
        div { class: "drawer-backdrop", onclick: move |_| onclose.call(()) }
        aside {
            class: "drawer sheet rail-sheet",
            role: "dialog",
            aria_label: "{title}",
            div { class: "drawer-body rail-body",
                div { class: "drawer-head",
                    h2 { class: "h2", "{title}" }
                    button {
                        class: "icon-btn",
                        aria_label: "Hide {title}",
                        "data-tip": "Hide {title}",
                        onclick: move |_| onclose.call(()),
                        Icon { d: ICON_CLOSE }
                    }
                }
                {body}
            }
        }
    }
}

#[component]
fn RailGroup(
    group: RailGroupView,
    onselect: EventHandler<String>,
    tab_of: Option<Callback<String, String>>,
) -> Element {
    rsx! {
        if group.header.is_some() || group.note.is_some() {
            div { class: "rail-head",
                span { "{group.header.clone().unwrap_or_default()}" }
                span { "{group.note.clone().unwrap_or_default()}" }
            }
        }
        for row in group.rows.iter() {
            RailRow { key: "{row.id}", row: row.clone(), onselect, tab_of }
        }
    }
}

#[component]
fn RailRow(
    row: RailRowView,
    onselect: EventHandler<String>,
    tab_of: Option<Callback<String, String>>,
) -> Element {
    let id = row.id.clone();
    let tab = tab_of
        .map(|tab_of| tab_of.call(id.clone()))
        .unwrap_or_default();
    rsx! {
        button {
            class: if row.selected { "rail-row selected" } else { "rail-row" },
            "data-tab": "{tab}",
            aria_current: if row.selected { "true" },
            onclick: move |_| onselect.call(id.clone()),
            if let Some(icon) = row.icon {
                crate::issues::StateIcon { icon, tone: row.tone }
            } else {
                Dot { tone: row.tone, active: false }
            }
            span { class: "rail-key", "{row.key}" }
            span { class: "rail-title", "{row.title}" }
            if let Some(status) = &row.status {
                span { class: "rail-status {crate::common::tone(row.tone)}", "{status}" }
            }
        }
    }
}
