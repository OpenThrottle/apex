//! The composer's target picker: a button showing `target_summary` and a popover over
//! `target_groups`: a search field, collapsible repository groups and checkout rows. What is
//! shown, selected, expanded and allowed comes from the view; the only local state is whether the
//! popover is open and which row the keyboard highlights.

use dioxus::prelude::*;
use ot_app_core::{ComposerView, Intent, TargetChoiceView, TargetGroupView};

use crate::common::{Icon, send};

const ICON_FOLDER: &str =
    "M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";

/// The targets button and its popover.
#[component]
pub fn Targets(composer: ComposerView, disabled: bool) -> Element {
    let mut open = use_signal(|| false);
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
                title: "Where the agent works",
                aria_expanded: "{open()}",
                onclick: move |_| {
                    highlight.set(None);
                    open.toggle();
                },
                Icon { d: ICON_FOLDER }
                span { class: "targets-title", "{composer.target_summary}" }
            }
            if open() && !disabled {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "popover target-picker",
                    role: "dialog",
                    aria_label: "Targets",
                    onkeydown: move |event| {
                        let step = match event.key() {
                            Key::Escape => {
                                event.prevent_default();
                                open.set(false);
                                return;
                            }
                            Key::ArrowDown => 1_isize,
                            Key::ArrowUp => -1,
                            Key::Character(ref c) if c == " " => {
                                if let Some(id) = highlight.peek().clone()
                                    && let Some(row) = rows.iter().find(|r| r.id == id)
                                {
                                    event.prevent_default();
                                    if row.can_toggle {
                                        send(Intent::ToggleChatTarget { checkout_id: id });
                                    }
                                }
                                return;
                            }
                            // Typing goes to the search field: drop the highlight so space types.
                            Key::Character(_) | Key::Backspace => {
                                highlight.set(None);
                                return;
                            }
                            _ => return,
                        };
                        event.prevent_default();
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
                    },
                    h3 { class: "h2", "Targets" }
                    div { class: "caption",
                        "Up to {composer.max_targets}. The first is where the agent starts."
                    }
                    input {
                        class: "field target-search",
                        r#type: "text",
                        placeholder: "Search folders and branches",
                        aria_label: "Search targets",
                        spellcheck: "false",
                        autocomplete: "off",
                        // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                        initial_value: "{composer.target_filter}",
                        onmounted: move |e| async move {
                            let _ = e.set_focus(true).await;
                        },
                        oninput: move |e| send(Intent::SetChatTargetFilter { text: e.value() }),
                    }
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
    let arrow = if group.expanded { "▾" } else { "▸" };
    rsx! {
        div { class: "target-group",
            button {
                class: "target-group-head",
                aria_expanded: "{group.expanded}",
                onclick: move |_| send(Intent::ToggleChatTargetGroup { repository_id: repository_id.clone() }),
                span { class: "target-chevron", "{arrow}" }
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
    let id = choice.id.clone();
    let make_first = choice.id.clone();
    let class = if highlighted {
        "target-row highlighted"
    } else {
        "target-row"
    };
    let starts_here = choice.selected && choice.position == Some(1);
    // Only a second or later target can be made first.
    let can_make_first = choice.selected && choice.position.is_some_and(|p| p > 1);
    rsx! {
        div { class: "{class}", title: "{choice.path}",
            label { class: "target-label",
                input {
                    r#type: "checkbox",
                    checked: choice.selected,
                    disabled: !choice.can_toggle,
                    onchange: move |_| send(Intent::ToggleChatTarget { checkout_id: id.clone() }),
                }
                span { class: "target-text",
                    span { class: "target-name",
                        span { class: "target-display", "{choice.label}" }
                        if let Some(branch) = &choice.branch {
                            span { class: "tag", "{branch}" }
                        }
                        if choice.is_primary_checkout {
                            span { class: "tag", "Main checkout" }
                        }
                    }
                    span { class: "caption", "{choice.path_label}" }
                    if !choice.can_toggle && let Some(reason) = &choice.disabled_reason {
                        span { class: "caption warn", "{reason}" }
                    }
                }
            }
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
        }
    }
}
