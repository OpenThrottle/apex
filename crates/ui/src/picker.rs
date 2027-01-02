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
use crate::common::Icon;
use crate::thread_find::ICON_SEARCH;

/// Where a placed picker opens when there is room on both sides of its button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickerPlace {
    Above,
    Below,
    /// Below, with the right edges lined up.
    BelowEnd,
}

/// The open picker that is a sheet on a phone.
const SHEET: &str = ".popover[data-sheet]";

/// Gives the open sheet picker's search the keyboard back, when what had it is gone (a ticked row
/// moves); on a touch screen the picker itself gets it.
pub(crate) fn refocus() {
    document::eval(&format!(
        "requestAnimationFrame(() => requestAnimationFrame(() => {{
           const panel = document.querySelector('{SHEET}');
           if (panel) (window.__otCoarse?.() ? panel : panel.querySelector('input[type=search]') || panel).focus({{ preventScroll: true }});
         }}));"
    ));
}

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
    heading: Option<String>,
    caption: Option<String>,
    query: String,
    placeholder: String,
    on_close: EventHandler<()>,
    on_move: EventHandler<isize>,
    on_toggle: EventHandler<()>,
    on_type: EventHandler<()>,
    on_query: EventHandler<String>,
    enter_toggles: bool,
    /// Open it from its button and keep it on screen (`popover_place.rs`).
    #[props(default)]
    place: Option<PickerPlace>,
    /// How many are picked ("2 of 4"), at the end of the search field, which then has an icon too.
    counter: Option<String>,
    /// On a phone it is a bottom sheet and a touch screen gets its larger rows (`data-sheet` in
    /// `popover_place.rs`), and there the search does not take the keyboard as it opens.
    #[props(default)]
    sheet: bool,
    children: Element,
) -> Element {
    // Space toggles only after an arrow key moved the highlight; until then it types.
    let mut armed = use_signal(|| false);
    let search = rsx! {
        input {
            class: if counter.is_some() { "picker-search-field" } else { "field target-search" },
            r#type: if sheet { "search" } else { "text" },
            placeholder: "{placeholder}",
            aria_label: "{placeholder}",
            spellcheck: "false",
            autocomplete: "off",
            // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
            initial_value: "{query}",
            onmounted: move |e| async move {
                if !sheet {
                    let _ = e.set_focus(true).await;
                }
            },
            oninput: move |e| on_query.call(e.value()),
        }
    };
    rsx! {
        div { class: "menu-backdrop", onclick: move |_| on_close.call(()) }
        div {
            class: "popover {class}",
            "data-place": place.map(|_| "anchor"),
            "data-prefer": place.filter(|p| *p != PickerPlace::Above).map(|_| "bottom"),
            "data-align": place.filter(|p| *p == PickerPlace::BelowEnd).map(|_| "end"),
            "data-sheet": sheet.then_some(""),
            tabindex: sheet.then_some("-1"),
            onmounted: move |_| {
                if sheet {
                    crate::popover_place::open_panel(SHEET);
                } else if place.is_some() {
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
            if sheet {
                div { class: "model-grip", aria_hidden: "true" }
            }
            if let Some(heading) = &heading {
                h3 { class: "h2", "{heading}" }
            }
            if let Some(caption) = &caption {
                div { class: "caption", "{caption}" }
            }
            if let Some(counter) = &counter {
                div { class: "picker-search",
                    Icon { d: ICON_SEARCH }
                    {search}
                    span { class: "picker-count", role: "status", "{counter}" }
                }
            } else {
                {search}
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
    /// Extra classes for the row.
    #[props(default)]
    class: String,
    /// What a screen reader calls the checkbox, when the drawn text is in pieces.
    input_label: Option<String>,
    /// Drawn in place of `title` and of `subtitle`.
    title_view: Option<Element>,
    subtitle_view: Option<Element>,
    trailing: Option<Element>,
    ontoggle: EventHandler<String>,
) -> Element {
    let highlighted = if highlighted { " highlighted" } else { "" };
    let kind = if single { "radio" } else { "checkbox" };
    rsx! {
        div { class: "target-row{highlighted} {class}", title: tooltip.clone().unwrap_or_default(),
            label { class: "target-label",
                input {
                    r#type: "{kind}",
                    checked,
                    disabled,
                    aria_label: input_label,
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
                            if let Some(view) = title_view {
                                {view}
                            } else {
                                Highlighted { text: title.clone(), ranges: title_highlights.clone() }
                            }
                        }
                        {badges}
                    }
                    if let Some(view) = subtitle_view {
                        span { class: "caption", {view} }
                    } else if let Some(subtitle) = &subtitle {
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
