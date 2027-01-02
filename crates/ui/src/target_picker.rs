//! The composer's target picker: a button showing `target_summary` and a popover with a search field,
//! the picked folders (`picked_targets`) and, scrolling under them, the other ones in collapsible
//! repository groups (`target_groups`). What is shown, its order, what is selected, expanded and
//! allowed comes from the view; the only local state is whether the popover is open, which row the
//! keyboard highlights and which was just ticked. The popover and its rows are the shared picker
//! (`picker.rs`).

use std::sync::atomic::{AtomicU64, Ordering};

use dioxus::prelude::*;
use ot_app_core::{ComposerView, CutTextView, Intent, TargetChoiceView, TargetGroupView};

use crate::common::{Disclosure, Icon, send};
use crate::picker::{PickerPlace, PickerRow, PickerShell, refocus};

const ICON_FOLDER: &str =
    "M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";

/// The last `ComposerView::targets_open` a picker answered: app-core opening the picker (a
/// prompt link's `repo` matched several) opens it once, whichever picker is mounted then, and
/// not again when one mounts later.
static TARGETS_OPENED: AtomicU64 = AtomicU64::new(0);

/// Keeps the keyboard's row in view.
const SCROLL_HIGHLIGHTED: &str = r"
requestAnimationFrame(() => requestAnimationFrame(() => {
  document.querySelector('.folder-picker .target-row.highlighted')?.scrollIntoView({ block: 'nearest' });
}));
";

/// Where the highlight goes when the row `id` is ticked or unticked and so leaves its list: to the
/// next row of that list (the one before at its end), never after the row itself. Unticking the only
/// picked row goes on to the list under it.
fn after_toggle(picked: &[String], listed: &[String], id: &str) -> Option<String> {
    let (rows, rest) = if picked.iter().any(|row| row == id) {
        (picked, listed.first())
    } else {
        (listed, None)
    };
    let at = rows.iter().position(|row| row == id)?;
    rows.get(at + 1)
        .or_else(|| at.checked_sub(1).and_then(|before| rows.get(before)))
        .or(rest)
        .cloned()
}

/// What a row tells the picker.
#[derive(Clone, Copy, PartialEq)]
struct RowEvents {
    ontoggle: EventHandler<String>,
    /// "Start here" on a picked folder that is not the first.
    onstart: EventHandler<String>,
}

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
    let in_strip = summary.is_some();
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
    // The folder ticked last in this popover: its row is tinted for a moment.
    let mut ticked = use_signal(|| None::<String>);
    let missing = composer.target_summary.is_empty() || composer.target_summary == "Choose folders";
    let class = if missing && composer.target_required {
        "select targets-btn missing"
    } else {
        "select targets-btn"
    };
    let picked: Vec<String> = composer
        .picked_targets
        .iter()
        .map(|c| c.id.clone())
        .collect();
    let listed: Vec<String> = composer
        .target_groups
        .iter()
        .filter(|g| g.expanded)
        .flat_map(|g| g.choices.iter().map(|c| c.id.clone()))
        .collect();
    let rows: Vec<String> = picked.iter().chain(&listed).cloned().collect();
    let can_toggle: Vec<String> = composer
        .picked_targets
        .iter()
        .chain(composer.target_groups.iter().flat_map(|g| &g.choices))
        .filter(|c| c.can_toggle)
        .map(|c| c.id.clone())
        .collect();
    let toggle = use_callback(move |id: String| {
        if !can_toggle.contains(&id) {
            return;
        }
        if highlight.peek().as_ref() == Some(&id) {
            highlight.set(after_toggle(&picked, &listed, &id));
            document::eval(SCROLL_HIGHLIGHTED);
        }
        ticked.set((!picked.contains(&id)).then(|| id.clone()));
        send(Intent::ToggleChatTarget { checkout_id: id });
        refocus();
    });
    let events = RowEvents {
        ontoggle: toggle,
        onstart: use_callback(move |id: String| {
            ticked.set(None);
            send(Intent::SetChatPrimaryTarget { checkout_id: id });
            refocus();
        }),
    };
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
                    ticked.set(None);
                    open.toggle();
                },
                Icon { d: ICON_FOLDER }
                span { class: "targets-title", "{shown}" }
            }
            if open() && !disabled {
                PickerShell {
                    label: "Folders the agent works in",
                    class: "target-picker folder-picker",
                    counter: composer.target_count_label.clone(),
                    sheet: true,
                    query: composer.target_filter.clone(),
                    placeholder: "Search folders and branches",
                    enter_toggles: false,
                    place: if in_strip { PickerPlace::Below } else { PickerPlace::Above },
                    on_close: move |()| open.set(false),
                    on_query: move |text: String| send(Intent::SetChatTargetFilter { text }),
                    // Typing goes to the search field: drop the highlight so space types.
                    on_type: move |()| highlight.set(None),
                    on_toggle: move |()| {
                        let id = highlight.peek().clone();
                        if let Some(id) = id {
                            toggle.call(id);
                        }
                    },
                    on_move: move |step: isize| {
                        if rows.is_empty() {
                            return;
                        }
                        let at = highlight
                            .peek()
                            .as_ref()
                            .and_then(|id| rows.iter().position(|row| row == id));
                        let next = match at {
                            None if step > 0 => 0,
                            None => rows.len() - 1,
                            Some(at) => at.saturating_add_signed(step).min(rows.len() - 1),
                        };
                        highlight.set(Some(rows[next].clone()));
                        document::eval(SCROLL_HIGHLIGHTED);
                    },
                    if !composer.picked_targets.is_empty() || composer.target_note.is_some() {
                        div { class: "picked-targets", role: "group", aria_label: "Picked folders",
                            for choice in composer.picked_targets.iter().cloned() {
                                {
                                    let highlighted = highlight().as_deref() == Some(choice.id.as_str());
                                    let fresh = ticked().as_deref() == Some(choice.id.as_str());
                                    rsx! { Row { key: "{choice.id}", choice, highlighted, fresh, events } }
                                }
                            }
                            if let Some(note) = &composer.target_note {
                                div { class: "target-note", role: "status", "{note}" }
                            }
                        }
                    }
                    div { class: "target-groups", "data-fade": "",
                        for group in composer.target_groups.iter().cloned() {
                            Group { key: "{group.repository_id:?}", group, highlight: highlight(), events }
                        }
                        if let Some(empty) = &composer.target_empty {
                            div { class: "target-note", "{empty}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Group(group: TargetGroupView, highlight: Option<String>, events: RowEvents) -> Element {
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
                span { class: "caption target-count", "{total}" }
            }
            if group.expanded {
                for choice in group.choices.iter().cloned() {
                    {
                        let highlighted = highlight.as_deref() == Some(choice.id.as_str());
                        rsx! { Row { key: "{choice.id}", choice, highlighted, fresh: false, events } }
                    }
                }
            }
        }
    }
}

/// A text that gives way in the middle: its parts, of which `app.css` shrinks the ones that may.
#[component]
fn CutText(text: CutTextView) -> Element {
    rsx! {
        for (at , part) in text.parts.iter().enumerate() {
            if part.matched {
                mark { key: "{at}", class: if part.shrinks { "cut-part shrinks" } else { "cut-part" }, "{part.text}" }
            } else {
                span { key: "{at}", class: if part.shrinks { "cut-part shrinks" } else { "cut-part" }, "{part.text}" }
            }
        }
    }
}

#[component]
fn Row(
    choice: TargetChoiceView,
    highlighted: bool,
    /// Just ticked.
    fresh: bool,
    events: RowEvents,
) -> Element {
    let name = choice.name.text.clone();
    let starts_here = choice.position == Some(1);
    // Only a second or later folder can be made the first.
    let can_start = choice.position.is_some_and(|p| p > 1);
    let line = choice.line.clone();
    let mut class = String::new();
    for (on, name) in [
        (line.is_some(), "two"),
        (!choice.can_toggle, "off"),
        (choice.missing, "missing"),
        (fresh, "fresh"),
    ] {
        if on {
            class.push_str(name);
            class.push(' ');
        }
    }
    let spoken = match &line {
        Some(line) if starts_here => format!("{name}, Starts here, {}", line.text),
        Some(line) => format!("{name}, {}", line.text),
        None => name.clone(),
    };
    let id = choice.id.clone();
    rsx! {
        PickerRow {
            id: choice.id.clone(),
            class,
            title: name.clone(),
            title_highlights: Vec::new(),
            title_view: rsx! { CutText { text: choice.name.clone() } },
            subtitle_highlights: Vec::new(),
            subtitle_view: line.map(|line| rsx! {
                if starts_here {
                    span { class: "target-starts", "Starts here" }
                    span { class: "cut-part", " · " }
                }
                CutText { text: line }
                // Keeps the line clear of the button, which is over its end.
                if can_start {
                    span { class: "target-start-room", aria_hidden: "true", "Start here" }
                }
            }),
            input_label: spoken,
            checked: choice.selected,
            highlighted,
            disabled: !choice.can_toggle,
            single: false,
            tooltip: choice.path.clone(),
            ontoggle: events.ontoggle,
            trailing: can_start.then(|| rsx! {
                button {
                    r#type: "button",
                    class: "target-start",
                    aria_label: "Start here: {name}",
                    disabled: !choice.can_toggle,
                    // Its Return and Space press it, not the highlighted row.
                    onkeydown: move |event| {
                        if event.key() == Key::Enter || event.key() == Key::Character(" ".to_owned()) {
                            event.stop_propagation();
                        }
                    },
                    onclick: move |_| events.onstart.call(id.clone()),
                    "Start here"
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highlight_stays_in_the_list_a_row_leaves() {
        let ids = |ids: &[&str]| ids.iter().map(|&id| id.to_owned()).collect::<Vec<_>>();
        let (picked, listed) = (ids(&["p1", "p2"]), ids(&["a", "b", "c"]));
        for (id, next) in [
            ("a", Some("b")),
            ("b", Some("c")),
            ("c", Some("b")),
            ("p1", Some("p2")),
            ("p2", Some("p1")),
            ("gone", None),
        ] {
            assert_eq!(after_toggle(&picked, &listed, id).as_deref(), next, "{id}");
        }
        assert_eq!(after_toggle(&[], &ids(&["a"]), "a"), None);
        assert_eq!(
            after_toggle(&ids(&["p"]), &listed, "p").as_deref(),
            Some("a")
        );
    }
}
