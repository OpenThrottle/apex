//! The composer's target picker: a button showing `target_summary` and a popover over
//! `target_groups`: a search field, collapsible repository groups and checkout rows. What is
//! shown, selected, expanded and allowed comes from the view; the only local state is whether the
//! popover is open and which row the keyboard highlights. The popover and its rows are the shared
//! picker (`picker.rs`).

use std::sync::atomic::{AtomicU64, Ordering};

use dioxus::prelude::*;
use ot_app_core::{ComposerView, Intent, TargetChoiceView, TargetGroupView};

use crate::common::{Disclosure, Icon, send};
use crate::picker::{PickerRow, PickerShell};

const ICON_FOLDER: &str =
    "M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";

/// The last `ComposerView::targets_open` a picker answered: app-core opening the picker (a
/// prompt link's `repo` matched several) opens it once, whichever picker is mounted then, and
/// not again when one mounts later.
static TARGETS_OPENED: AtomicU64 = AtomicU64::new(0);

/// The targets button and its popover.
#[component]
pub fn Targets(
    composer: ComposerView,
    disabled: bool,
    /// The button's text when the page says it (the new thread's setup strip); else the
    /// composer's `target_summary`.
    #[props(default)]
    summary: Option<String>,
) -> Element {
    let shown = summary.unwrap_or_else(|| composer.target_summary.clone());
    let disabled = disabled || composer.target_fixed;
    let mut open = use_signal(|| false);
    let asked = composer.targets_open;
    use_effect(use_reactive!(|asked| {
        if TARGETS_OPENED.fetch_max(asked, Ordering::Relaxed) < asked {
            open.set(true);
        }
    }));
    // The highlighted row (a checkout id); none until an arrow key moves it, and typing clears it.
    let mut highlight = use_signal(|| None::<String>);
    let missing = composer.target_summary.is_empty() || composer.target_summary == "Choose folders";
    let class = if missing && composer.target_required {
        "select targets-btn missing"
    } else {
        "select targets-btn"
    };
    let rows: Vec<TargetChoiceView> = composer
        .target_groups
        .iter()
        .filter(|g| g.expanded)
        .flat_map(|g| g.choices.iter().cloned())
        .collect();
    rsx! {
        div { class: "targets",
            button {
                class: "{class}",
                disabled,
                "data-tip": if composer.target_fixed {
                    "The agent works in a folder of this thread's own"
                } else {
                    "Where the agent works"
                },
                aria_expanded: "{open()}",
                onclick: move |_| {
                    highlight.set(None);
                    open.toggle();
                },
                Icon { d: ICON_FOLDER }
                span { class: "targets-title", "{shown}" }
            }
            if open() && !disabled {
                PickerShell {
                    label: "Targets",
                    class: "target-picker",
                    heading: "Targets",
                    caption: format!("Up to {}. The first is where the agent starts.", composer.max_targets),
                    query: composer.target_filter.clone(),
                    placeholder: "Search folders and branches",
                    enter_toggles: false,
                    on_close: move |()| open.set(false),
                    on_query: move |text: String| send(Intent::SetChatTargetFilter { text }),
                    // Typing goes to the search field: drop the highlight so space types.
                    on_type: move |()| highlight.set(None),
                    on_toggle: {
                        let rows = rows.clone();
                        move |()| {
                            if let Some(id) = highlight.peek().clone()
                                && let Some(row) = rows.iter().find(|r| r.id == id)
                                && row.can_toggle
                            {
                                send(Intent::ToggleChatTarget { checkout_id: id });
                            }
                        }
                    },
                    on_move: {
                        let rows = rows.clone();
                        move |step: isize| {
                            if rows.is_empty() {
                                return;
                            }
                            let at = highlight
                                .peek()
                                .as_ref()
                                .and_then(|id| rows.iter().position(|r| r.id == *id));
                            let next = match at {
                                None if step > 0 => 0,
                                None => rows.len() - 1,
                                Some(at) => at.saturating_add_signed(step).min(rows.len() - 1),
                            };
                            highlight.set(Some(rows[next].id.clone()));
                        }
                    },
                    div { class: "target-groups",
                        for group in composer.target_groups.iter().cloned() {
                            Group { key: "{group.repository_id:?}", group, highlight: highlight() }
                        }
                        if composer.target_groups.is_empty() {
                            div { class: "caption", "No folders match." }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Group(group: TargetGroupView, highlight: Option<String>) -> Element {
    let total = group.choices.len();
    let repository_id = group.repository_id.clone();
    rsx! {
        div { class: "target-group",
            button {
                class: "target-group-head",
                aria_expanded: "{group.expanded}",
                onclick: move |_| send(Intent::ToggleChatTargetGroup { repository_id: repository_id.clone() }),
                span { class: "target-chevron", Disclosure { open: group.expanded } }
                span { class: "target-group-name", "{group.name}" }
                if let Some(remote) = &group.remote_label {
                    span { class: "caption target-remote", "{remote}" }
                }
                span { class: "caption target-count", "{group.selected_count}/{total}" }
            }
            if group.expanded {
                for choice in group.choices.iter().cloned() {
                    {
                        let highlighted = highlight.as_deref() == Some(choice.id.as_str());
                        rsx! { Row { key: "{choice.id}", choice, highlighted } }
                    }
                }
            }
        }
    }
}

#[component]
fn Row(choice: TargetChoiceView, highlighted: bool) -> Element {
    let make_first = choice.id.clone();
    let starts_here = choice.selected && choice.position == Some(1);
    // Only a second or later target can be made first.
    let can_make_first = choice.selected && choice.position.is_some_and(|p| p > 1);
    rsx! {
        PickerRow {
            id: choice.id.clone(),
            title: choice.label.clone(),
            title_highlights: Vec::new(),
            subtitle: Some(choice.path_label.clone()),
            subtitle_highlights: Vec::new(),
            avatar_url: None,
            swatch: None,
            checked: choice.selected,
            highlighted,
            disabled: !choice.can_toggle,
            disabled_reason: choice.disabled_reason.clone(),
            single: false,
            tooltip: Some(choice.path.clone()),
            ontoggle: move |id: String| send(Intent::ToggleChatTarget { checkout_id: id }),
            badges: rsx! {
                if let Some(branch) = &choice.branch {
                    span { class: "tag", "{branch}" }
                }
                if choice.is_primary_checkout {
                    span { class: "tag", "Main checkout" }
                }
            },
            trailing: rsx! {
                if starts_here {
                    span { class: "pill t-active", "Starts here" }
                }
                if can_make_first {
                    button {
                        class: "link",
                        onclick: move |_| send(Intent::SetChatPrimaryTarget { checkout_id: make_first.clone() }),
                        "Make first"
                    }
                }
            },
        }
    }
}
