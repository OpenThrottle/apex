//! The searchable popover list and the underline tabs, the route toolbar's companions (plan on
//! the plans UX round). [`SearchPopover`] is a [`PickerShell`] holding the grouped rows of an
//! app-core [`PopoverList`]: a search field, labelled groups, a check on the selected row, a
//! footer slot, and the keys (Up and Down move, Return chooses, Escape and a click outside
//! close). The query and the keyboard's place are the only state it keeps; what is chosen is the
//! owner's. [`UnderlineTabs`] is a tab row whose tabs can carry a count.

use dioxus::prelude::*;
use ot_app_core::{PopoverItem, PopoverList, PopoverRowView, UnderlineTabView, step_tab};

use crate::commander::{Highlighted, platform_keys};
use crate::common::{Icon, tone};
use crate::composer::ICON_TRASH;
use crate::picker::{PickerPlace, PickerShell};

/// Scrolls the highlighted row into view once the new highlight is painted.
pub(crate) const SCROLL_HIGHLIGHTED: &str = r"
requestAnimationFrame(() => requestAnimationFrame(() => {
  const row = document.querySelector('.popover-row.highlighted');
  if (row) row.scrollIntoView({ block: 'nearest' });
}));
";

/// A searchable, grouped, single-choice popover. Draw it beside its button (`popover_place.rs`),
/// which it opens from, below it.
#[component]
pub(crate) fn SearchPopover(
    /// The dialog's accessible name.
    label: String,
    heading: String,
    placeholder: String,
    items: Vec<PopoverItem>,
    /// The id that carries the check.
    selected: Option<String>,
    on_select: EventHandler<String>,
    on_close: EventHandler<()>,
    /// Drawn under the rows (a "New project" link, a count).
    footer: Option<Element>,
    /// Given, each row has a delete button that calls it with the row's id.
    on_delete: Option<EventHandler<String>>,
    /// Given, the rows are projects that ⇧⌘P pins (`shortcuts.rs`): a row's id is this prefix and the
    /// project's id. A row without the prefix, or with nothing after it, is not a project.
    pin_prefix: Option<&'static str>,
    /// Open it above its anchor.
    #[props(default)]
    above: bool,
) -> Element {
    let mut list = use_signal(PopoverList::new);
    // Pinning a project moves its row while the popover is open; the highlight goes with it.
    let mut drawn = use_signal(|| items.clone());
    use_effect(use_reactive!(|items| {
        if *drawn.peek() != items {
            list.write().follow(&drawn.peek(), &items);
            drawn.set(items);
            document::eval(SCROLL_HIGHLIGHTED);
        }
    }));
    let view = list.read().view(&items, selected.as_deref());
    let move_items = items.clone();
    let choose_items = items.clone();
    rsx! {
        PickerShell {
            label,
            class: "popover-list",
            heading,
            caption: pin_prefix.map(|_| {
                format!("{} pins the highlighted project", platform_keys("\u{21e7}\u{2318}P"))
            }),
            query: view.query.clone(),
            placeholder,
            on_close,
            on_move: move |delta: isize| {
                let delta = i32::try_from(delta).unwrap_or(0);
                list.write().move_highlight(&move_items, delta);
                document::eval(SCROLL_HIGHLIGHTED);
            },
            on_toggle: move |()| {
                let chosen = list.read().choose(&choose_items);
                if let Some(id) = chosen {
                    on_select.call(id);
                }
            },
            on_type: move |()| {},
            on_query: move |query: String| list.write().set_query(query),
            enter_toggles: true,
            place: if above { PickerPlace::Above } else { PickerPlace::BelowEnd },
            div { class: "popover-groups", role: "listbox", aria_label: "{view.query}",
                for (at , group) in view.groups.iter().enumerate() {
                    div {
                        key: "{at}",
                        class: "popover-group",
                        role: "group",
                        aria_label: group.label.clone().unwrap_or_default(),
                        if let Some(label) = &group.label {
                            div { class: "popover-group-label", "{label}" }
                        }
                        for row in group.rows.iter() {
                            if let Some(on_delete) = on_delete {
                                div { key: "{row.id}", class: "popover-row-line",
                                    PopoverRow { row: row.clone(), on_select, pin_prefix }
                                    button {
                                        class: "icon-btn popover-delete",
                                        aria_label: "Delete {row.title}",
                                        "data-tip": "Delete",
                                        // Its Return and Space press it, not the highlighted row.
                                        onkeydown: move |event| {
                                            if event.key() != Key::Escape {
                                                event.stop_propagation();
                                            }
                                        },
                                        onclick: {
                                            let id = row.id.clone();
                                            move |_| on_delete.call(id.clone())
                                        },
                                        Icon { d: ICON_TRASH }
                                    }
                                }
                            } else {
                                PopoverRow { row: row.clone(), on_select, pin_prefix }
                            }
                        }
                    }
                }
                if let Some(message) = &view.empty_message {
                    div { class: "empty", "{message}" }
                }
            }
            if let Some(footer) = footer {
                div { class: "popover-footer", {footer} }
            }
        }
    }
}

/// One row: the check column, the title, the detail beside it.
#[component]
pub(crate) fn PopoverRow(
    row: PopoverRowView,
    on_select: EventHandler<String>,
    pin_prefix: Option<&'static str>,
    /// Open it above its anchor.
    #[props(default)]
    above: bool,
) -> Element {
    let project = pin_prefix
        .and_then(|prefix| row.id.strip_prefix(prefix))
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let disabled = row.disabled_reason.is_some();
    let class = match (row.highlighted, row.selected) {
        (true, true) => "popover-row highlighted selected",
        (true, false) => "popover-row highlighted",
        (false, true) => "popover-row selected",
        (false, false) => "popover-row",
    };
    let id = row.id.clone();
    rsx! {
        button {
            class: "{class}",
            role: "option",
            // Focus stays in the search field; the arrows move the highlight, not the focus.
            tabindex: "-1",
            aria_selected: "{row.selected}",
            "data-project": project,
            disabled,
            "data-tip": row.disabled_reason.clone().unwrap_or_default(),
            onclick: move |_| on_select.call(id.clone()),
            span { class: "popover-check", aria_hidden: "true", "\u{2713}" }
            span { class: "popover-title",
                Highlighted { text: row.title.clone(), ranges: row.title_highlights.clone() }
            }
            if let Some(detail) = &row.detail {
                span { class: "popover-detail",
                    Highlighted { text: detail.clone(), ranges: row.detail_highlights.clone() }
                }
            }
        }
    }
}

/// A row of underline tabs, each with an optional count. Left and Right move to the neighbouring
/// tab (wrapping) and pick it; only the selected tab is in the Tab order. With `icons` (one SVG
/// path per tab), each tab leads with its icon, and in a narrow column only the selected tab keeps
/// its label: the others say theirs in a tooltip (`.utabs.iconic` in the stylesheet).
#[component]
pub(crate) fn UnderlineTabs(
    label: String,
    tabs: Vec<UnderlineTabView>,
    onpick: EventHandler<usize>,
    #[props(default)] icons: Vec<&'static str>,
) -> Element {
    let len = tabs.len();
    let current = tabs.iter().position(|t| t.selected).unwrap_or(0);
    let iconic = !icons.is_empty();
    rsx! {
        div {
            class: if iconic { "utabs iconic" } else { "utabs" },
            role: "tablist",
            aria_label: "{label}",
            onkeydown: move |event| {
                let delta = match event.key() {
                    Key::ArrowRight => 1,
                    Key::ArrowLeft => -1,
                    _ => return,
                };
                event.prevent_default();
                if let Some(next) = step_tab(current, len, delta) {
                    onpick.call(next);
                    document::eval(
                        &format!(
                            "requestAnimationFrame(() => document.activeElement?.parentElement?.children[{next}]?.focus());",
                        ),
                    );
                }
            },
            for (index , tab) in tabs.iter().enumerate() {
                button {
                    key: "{index}",
                    class: if tab.selected { "utab selected" } else { "utab" },
                    role: "tab",
                    aria_selected: "{tab.selected}",
                    aria_label: tab.accessible_label(),
                    // Only a narrow column hides the label; then the tip names the tab.
                    "data-tip": if iconic { tab.accessible_label() } else { String::new() },
                    "data-tip-unless": if iconic { ".utab-label" } else { "" },
                    tabindex: if tab.selected { "0" } else { "-1" },
                    onclick: move |_| onpick.call(index),
                    if let Some(d) = icons.get(index).copied() {
                        Icon { d }
                    }
                    if let Some(dot) = tab.dot {
                        span { class: "utab-dot {tone(dot)}", aria_hidden: "true" }
                    }
                    if iconic {
                        span { class: "utab-label", "{tab.label}" }
                    } else {
                        "{tab.label}"
                    }
                    if let Some(count) = tab.count_label.clone() {
                        span { class: "utab-count", aria_hidden: "true", "{count}" }
                    }
                }
            }
        }
    }
}
