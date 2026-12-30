//! The shared multi-select picker (OT plan 389a511d, decision g), lifted from the composer's
//! target picker: a popover with a title, a search field, and rows of a checkbox, an optional
//! avatar or colour swatch, a title and subtitle with the query's highlight spans, and an optional
//! trailing control. [`PickerShell`] owns the popover and its keys (arrows, Space, Return,
//! Escape); [`PickerRow`] draws one row. The target picker and the issue pickers fill them with
//! their own rows; neither keeps state of its own beyond what the keyboard needs.

use dioxus::prelude::*;
use ot_app_core::commander::HighlightRange;
use ot_app_core::picker::{ChipColorView, PickerRowView};

use crate::commander::Highlighted;

/// The backdrop and popover of a picker. `children` are the body under the search field.
///
/// - Arrow keys call `on_move` with +1 or -1 and arm Space; typing or Backspace calls `on_type` and
///   disarms it, so a space in a query types a space.
/// - Space (armed) and, with `enter_toggles`, Return call `on_toggle`.
/// - Escape and a click outside call `on_close`.
#[component]
pub(crate) fn PickerShell(
    label: String,
    /// Extra classes for the popover (`target-picker`, `issue-picker down`).
    class: String,
    heading: String,
    caption: Option<String>,
    query: String,
    placeholder: String,
    on_close: EventHandler<()>,
    on_move: EventHandler<isize>,
    on_toggle: EventHandler<()>,
    on_type: EventHandler<()>,
    on_query: EventHandler<String>,
    enter_toggles: bool,
    /// Keep the popover on screen: it flips to the side with room and shrinks to fit.
    #[props(default)]
    place: bool,
    children: Element,
) -> Element {
    // Space toggles only after an arrow key moved the highlight; until then it types.
    let mut armed = use_signal(|| false);
    rsx! {
        div { class: "menu-backdrop", onclick: move |_| on_close.call(()) }
        div {
            class: "popover {class}",
            "data-place": place.then_some("anchor"),
            onmounted: move |_| {
                if place {
                    crate::popover_place::place_anchored();
                }
            },
            role: "dialog",
            aria_label: "{label}",
            onkeydown: move |event| {
                let step = match event.key() {
                    Key::Escape => {
                        event.prevent_default();
                        on_close.call(());
                        return;
                    }
                    Key::ArrowDown => 1_isize,
                    Key::ArrowUp => -1,
                    Key::Enter if enter_toggles => {
                        event.prevent_default();
                        on_toggle.call(());
                        return;
                    }
                    Key::Character(ref c) if c == " " => {
                        if *armed.peek() {
                            event.prevent_default();
                            on_toggle.call(());
                        }
                        return;
                    }
                    Key::Character(_) | Key::Backspace => {
                        armed.set(false);
                        on_type.call(());
                        return;
                    }
                    _ => return,
                };
                event.prevent_default();
                armed.set(true);
                on_move.call(step);
            },
            h3 { class: "h2", "{heading}" }
            if let Some(caption) = &caption {
                div { class: "caption", "{caption}" }
            }
            input {
                class: "field target-search",
                r#type: "text",
                placeholder: "{placeholder}",
                aria_label: "{placeholder}",
                spellcheck: "false",
                autocomplete: "off",
                // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                initial_value: "{query}",
                onmounted: move |e| async move {
                    let _ = e.set_focus(true).await;
                },
                oninput: move |e| on_query.call(e.value()),
            }
            {children}
        }
    }
}

/// One row: a checkbox (a radio in a single-select picker), the avatar or swatch, the title with
/// its highlights, the subtitle, why it is off, `badges` after the title and `trailing` at the end.
#[component]
pub(crate) fn PickerRow(
    id: String,
    title: String,
    title_highlights: Vec<HighlightRange>,
    subtitle: Option<String>,
    subtitle_highlights: Vec<HighlightRange>,
    avatar_url: Option<String>,
    swatch: Option<ChipColorView>,
    checked: bool,
    highlighted: bool,
    disabled: bool,
    disabled_reason: Option<String>,
    single: bool,
    /// Hover text for the whole row.
    tooltip: Option<String>,
    badges: Option<Element>,
    trailing: Option<Element>,
    ontoggle: EventHandler<String>,
) -> Element {
    let class = if highlighted {
        "target-row highlighted"
    } else {
        "target-row"
    };
    let kind = if single { "radio" } else { "checkbox" };
    rsx! {
        div { class: "{class}", title: tooltip.clone().unwrap_or_default(),
            label { class: "target-label",
                input {
                    r#type: "{kind}",
                    checked,
                    disabled,
                    onchange: move |_| ontoggle.call(id.clone()),
                }
                if let Some(url) = &avatar_url {
                    crate::remote_picture::RemotePicture { url: url.clone(), class: "picker-avatar",
                        // Its place, so the titles line up while it loads.
                        span { class: "picker-avatar initial" }
                    }
                } else if let Some(swatch) = &swatch {
                    span {
                        class: "picker-swatch",
                        style: "background: {swatch.background}; border-color: {swatch.foreground};",
                    }
                }
                span { class: "target-text",
                    span { class: "target-name",
                        span { class: "target-display",
                            Highlighted { text: title.clone(), ranges: title_highlights.clone() }
                        }
                        {badges}
                    }
                    if let Some(subtitle) = &subtitle {
                        span { class: "caption",
                            Highlighted { text: subtitle.clone(), ranges: subtitle_highlights.clone() }
                        }
                    }
                    if disabled && let Some(reason) = &disabled_reason {
                        span { class: "caption warn", "{reason}" }
                    }
                }
            }
            {trailing}
        }
    }
}

/// A [`PickerRowView`] as a [`PickerRow`].
#[component]
pub(crate) fn ViewRow(row: PickerRowView, single: bool, ontoggle: EventHandler<String>) -> Element {
    rsx! {
        PickerRow {
            id: row.id.clone(),
            title: row.title.clone(),
            title_highlights: row.title_highlights.clone(),
            subtitle: row.subtitle.clone(),
            subtitle_highlights: row.subtitle_highlights.clone(),
            avatar_url: row.avatar_url.clone(),
            swatch: row.swatch.clone(),
            checked: row.checked,
            highlighted: row.highlighted,
            disabled: row.disabled_reason.is_some(),
            disabled_reason: row.disabled_reason.clone(),
            single,
            tooltip: row.subtitle.clone(),
            ontoggle,
        }
    }
}
