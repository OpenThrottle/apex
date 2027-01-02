//! The list screens' shared toolbar (Plans, Threads, Issues).
//!
//! Wide, it is the labelled one-row toolbar each screen draws (`wide`). When those controls no
//! longer fit on one row (a container query on `.ltb`, see app.css), it becomes the search field,
//! one View (sliders) button and the screen's primary action (`primary`). The button opens
//! [`ViewSheet`], a bottom sheet with one row per secondary setting: its label, its current value
//! (in the active tone when it is not the default) and a chevron. A row drills into the setting's
//! own choices inside the sheet, with a back button. A badge on the button counts the settings
//! that are not on their default.
//!
//! The sheet is drawn by the screen, outside any container-query box: a container clips and
//! re-anchors `position: fixed` children, which would break a bottom sheet.

use dioxus::prelude::*;

use crate::common::Icon;

const ICON_VIEW: &str = "M4 6h10M18 6h2M4 12h2M10 12h10M4 18h12M20 18h0M14 4v4M8 10v4M18 16v4";
const ICON_CHEVRON: &str = "M9 18l6-6-6-6";
const ICON_BACK: &str = "M15 18l-6-6 6-6";

/// What a setting row does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SettingKind {
    /// A drill-in: each choice's text and whether it is the chosen one. A pick reports
    /// `(setting index, choice index)` and returns to the list.
    Choices(Vec<(String, bool)>),
    /// A row with a value and a chevron that acts on a tap (opens Loops, a picker): it reports
    /// the setting index. `closes` shuts the sheet first; off, the sheet stays (a toggle).
    Action { closes: bool },
    /// A plain command row with no value (Clear filters, Refresh): reports the setting index
    /// and closes the sheet. It is not a setting, so it never counts toward the badge.
    Command,
}

/// One row of the sheet.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ViewSetting {
    pub label: String,
    /// The current value as text ("Status", "apex", "0 of 2").
    pub value: String,
    /// Not on its default: counted by the badge and drawn in the active tone.
    pub changed: bool,
    pub kind: SettingKind,
}

impl ViewSetting {
    /// A setting that drills into its choices; the value is the chosen one.
    pub(crate) fn choices(label: &str, options: Vec<(String, bool)>, changed: bool) -> Self {
        let value = options
            .iter()
            .find(|(_, selected)| *selected)
            .map_or_else(String::new, |(text, _)| text.clone());
        Self {
            label: label.to_owned(),
            value,
            changed,
            kind: SettingKind::Choices(options),
        }
    }

    pub(crate) fn action(label: &str, value: String, changed: bool, closes: bool) -> Self {
        Self {
            label: label.to_owned(),
            value,
            changed,
            kind: SettingKind::Action { closes },
        }
    }

    pub(crate) fn command(label: &str) -> Self {
        Self {
            label: label.to_owned(),
            value: String::new(),
            changed: false,
            kind: SettingKind::Command,
        }
    }
}

/// How many settings are off their default.
pub(crate) fn changed_count(settings: &[ViewSetting]) -> usize {
    settings
        .iter()
        .filter(|s| s.changed && !matches!(s.kind, SettingKind::Command))
        .count()
}

/// The View button's accessible name and tooltip: "View options" or "View options, 2 changed".
pub(crate) fn view_name(changed: usize) -> String {
    if changed == 0 {
        "View options".to_owned()
    } else {
        format!("View options, {changed} changed")
    }
}

/// The toolbar: `lead` (a scope picker), the `search` field, then the actions. The container
/// query in app.css shows `wide` or the View button; `primary` stays either way. `below` (the
/// status tabs) sits inside the same container so it can follow the collapse too.
#[component]
pub(crate) fn ListToolbar(
    /// The toolbar's own classes (`plans-toolbar`, `plans-toolbar chat-toolbar`, `issues-head`).
    class: &'static str,
    /// Wider breakpoint for the Issues head, whose wide row has more in it.
    #[props(default = false)]
    issues: bool,
    /// How many settings are off their default.
    changed: usize,
    /// Whether the sheet is open (the screen draws the sheet).
    open: Signal<bool>,
    lead: Option<Element>,
    search: Element,
    wide: Element,
    primary: Option<Element>,
    below: Option<Element>,
) -> Element {
    let name = view_name(changed);
    let button_class = if changed > 0 {
        "btn toolbar-btn icon ltb-view active"
    } else {
        "btn toolbar-btn icon ltb-view"
    };
    rsx! {
        div { class: if issues { "ltb ltb-issues" } else { "ltb" },
            div { class,
                {lead}
                {search}
                div { class: "plans-toolbar-actions",
                    div { class: "ltb-wide", {wide} }
                    button {
                        r#type: "button",
                        class: "{button_class}",
                        "data-slot": "button",
                        aria_haspopup: "dialog",
                        aria_expanded: "{open()}",
                        aria_label: "{name}",
                        "data-tip": "{name}",
                        onclick: move |_| open.toggle(),
                        Icon { d: ICON_VIEW }
                        if changed > 0 {
                            span { class: "ltb-badge", aria_hidden: "true", "{changed}" }
                        }
                    }
                    {primary}
                }
            }
            {below}
        }
    }
}

/// Traps Tab inside the sheet `SHEET`, and closes it on a swipe down from its top, which presses
/// `BACKDROP`. [`sheet_keys`] puts both selectors in.
const SHEET_KEYS: &str = r#"
const sheet = document.querySelector(SHEET);
if (sheet && !sheet.dataset.trapped) {
  sheet.dataset.trapped = '1';
  sheet.addEventListener('keydown', (event) => {
    if (event.key !== 'Tab') return;
    const items = [...sheet.querySelectorAll('button, input, select, [tabindex="0"]')]
      .filter((el) => !el.disabled && el.getClientRects().length);
    if (!items.length) { event.preventDefault(); return; }
    const first = items[0];
    const last = items[items.length - 1];
    const active = document.activeElement;
    const inside = sheet.contains(active) && active !== sheet;
    if (event.shiftKey && (!inside || active === first)) { event.preventDefault(); last.focus(); }
    else if (!event.shiftKey && (!inside || active === last)) { event.preventDefault(); first.focus(); }
  });
  let startY = null;
  sheet.addEventListener('touchstart', (event) => {
    // A list in the sheet that is scrolled down is being scrolled back up.
    let top = true;
    for (let el = event.target; el && top; el = el === sheet ? null : el.parentElement) top = el.scrollTop <= 0;
    startY = top ? event.touches[0].clientY : null;
  }, { passive: true });
  sheet.addEventListener('touchend', (event) => {
    if (startY !== null && event.changedTouches[0].clientY - startY > 60) {
      if (BACKDROP) document.querySelector(BACKDROP)?.click();
    }
    startY = null;
  }, { passive: true });
}
"#;

/// The script that keeps Tab inside the element `sheet` selects and, with a `backdrop` to press,
/// closes it on a swipe down.
pub(crate) fn sheet_keys(sheet: &str, backdrop: Option<&str>) -> String {
    let quote = |text: Option<&str>| serde_json::json!(text).to_string();
    format!(
        "const SHEET = {}, BACKDROP = {};\n{SHEET_KEYS}",
        quote(Some(sheet)),
        quote(backdrop)
    )
}

/// Focuses the sheet's first control (the back button on a drill-in, else the first row).
const FOCUS_FIRST: &str = "document.querySelector('.view-sheet [data-first]')?.focus();";

/// The sheet behind the View button. On a phone and in a narrow desktop window alike it is the
/// same bottom sheet: it closes on an outside tap, Escape and a swipe down, is a labelled modal
/// dialog, and keeps Tab inside.
#[component]
pub(crate) fn ViewSheet(
    open: Signal<bool>,
    settings: Vec<ViewSetting>,
    /// `(setting index, choice index)` of a drill-in pick.
    onpick: EventHandler<(usize, usize)>,
    /// A tap on an `Action` or `Command` row.
    onact: EventHandler<usize>,
    /// Put every setting back on its default.
    onreset: EventHandler<()>,
) -> Element {
    let mut page = use_signal(|| None::<usize>);
    let changed = changed_count(&settings);
    let mut close = move || {
        open.set(false);
        page.set(None);
        document::eval("document.querySelector('.ltb-view')?.focus();");
    };
    if !open() {
        return rsx! {};
    }
    let current = page().and_then(|index| settings.get(index).map(|s| (index, s.clone())));
    rsx! {
        div { class: "view-backdrop", onclick: move |_| close() }
        div {
            class: "view-sheet",
            role: "dialog",
            aria_modal: "true",
            aria_label: "View options",
            tabindex: "-1",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    close();
                }
            },
            onmounted: move |_| async move {
                document::eval(&sheet_keys(".view-sheet", Some(".view-backdrop")));
                document::eval(FOCUS_FIRST);
            },
            div { class: "more-grip", aria_hidden: "true" }
            if let Some((index, setting)) = current {
                {
                    let options = match &setting.kind {
                        SettingKind::Choices(options) => options.clone(),
                        _ => Vec::new(),
                    };
                    rsx! {
                        button {
                            r#type: "button",
                            class: "view-row view-back",
                            "data-first": "",
                            onclick: move |_| {
                                page.set(None);
                                document::eval(FOCUS_FIRST);
                            },
                            Icon { d: ICON_BACK }
                            span { class: "view-label", "{setting.label}" }
                        }
                        div { role: "radiogroup", aria_label: "{setting.label}", class: "view-choices",
                            for (choice , (text , selected)) in options.into_iter().enumerate() {
                                button {
                                    key: "{choice}-{text}",
                                    r#type: "button",
                                    class: if selected { "view-row selected" } else { "view-row" },
                                    role: "radio",
                                    aria_checked: "{selected}",
                                    onclick: move |_| {
                                        page.set(None);
                                        onpick.call((index, choice));
                                    },
                                    span { class: "view-label", "{text}" }
                                    if selected {
                                        span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                div { class: "view-title", "View options" }
                for (index , setting) in settings.iter().cloned().enumerate() {
                    {
                        let is_choices = matches!(setting.kind, SettingKind::Choices(_));
                        let (command, closes) = match setting.kind {
                            SettingKind::Command => (true, true),
                            SettingKind::Action { closes } => (false, closes),
                            SettingKind::Choices(_) => (false, false),
                        };
                        rsx! {
                            button {
                                key: "{setting.label}",
                                r#type: "button",
                                class: if setting.changed && !command { "view-row changed" } else { "view-row" },
                                "data-first": if index == 0 { "" } else { None },
                                aria_haspopup: if is_choices { "true" } else { None },
                                onclick: move |_| {
                                    if is_choices {
                                        page.set(Some(index));
                                        document::eval(FOCUS_FIRST);
                                    } else {
                                        if closes {
                                            close();
                                        }
                                        onact.call(index);
                                    }
                                },
                                span { class: "view-label", "{setting.label}" }
                                if !command {
                                    span { class: "view-value", "{setting.value}" }
                                    span { class: "view-chevron", aria_hidden: "true",
                                        Icon { d: ICON_CHEVRON }
                                    }
                                }
                            }
                        }
                    }
                }
                if changed > 0 {
                    button {
                        r#type: "button",
                        class: "view-row view-reset",
                        onclick: move |_| {
                            onreset.call(());
                            close();
                        },
                        span { class: "view-label", "Reset to defaults" }
                    }
                }
            }
        }
    }
}
