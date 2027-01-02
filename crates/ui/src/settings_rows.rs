//! The shared settings building blocks (OT plans 4ae66d2c and 01a253e4), drawn from app-core's views.
//!
//! Every page sits in a [`SettingsPageColumn`]: a centred column, 680px at most, under a page title
//! (h1) and a one-line description. A [`SettingsSection`] is a titled card; a card holds rows, one
//! per setting: title and description on the left, the control on the right. Selects and text
//! boxes are a fixed 240px and right-aligned, so they line up down the page; switches, pills,
//! values and buttons sit at the same right edge.
//!
//! The row kinds: pill ([`PillRow`]), value ([`ValueRow`]), text ([`TextRow`]), select
//! ([`ChoiceRow`], [`SelectRow`]), segmented ([`SegmentedRow`]), buttons ([`RowButton`] in a
//! [`PlainRow`]: plain, primary or danger), toggle ([`ToggleRow`]), the indented sub-row
//! (`sub: true` on [`PlainRow`]) and the "more" chevron row ([`MoreRow`]). The worktree rows take
//! their `Worktree*View` whole and hand the screen plain `EventHandler`s to map onto
//! `Intent::Worktrees`. Nothing here decides anything: copy, enabled state, errors and "Reset" all
//! come from the view.
//!
//! Text and number boxes keep a local draft and commit on blur or Enter, never per keystroke. A
//! refused value (`rejected_value`) stays in the box.
//!
//! Every card and row carries its title's `setting_key` as `data-setting`: a Search settings hit
//! scrolls to it and highlights it (`SettingsScreen`).

use dioxus::prelude::*;
use ot_app_core::setting_inspector::worktree_setting_key;
use ot_app_core::{
    Tone, WorktreeAdvancedView, WorktreeChoiceView, WorktreeField, WorktreeFieldInfo,
    WorktreeGroup, WorktreeInactiveView, WorktreeScopeGroupView, WorktreeTextView,
    WorktreeToggleView, setting_key,
};

use crate::common::{Pill, Segmented};
use crate::scope_bar::{is_everywhere, mixed};
use crate::setting_layers::LayersButton;

/// A settings page: the centred 680px column, its title (h1) and one-line description, then the
/// page's sections.
#[component]
pub fn SettingsPageColumn(title: String, description: String, children: Element) -> Element {
    rsx! {
        div { class: "settings-page",
            header { class: "settings-page-head",
                h1 { class: "settings-page-title", "{title}" }
                if !description.is_empty() {
                    p { class: "settings-page-desc", "{description}" }
                }
            }
            {children}
        }
    }
}

/// A titled card of rows.
///
/// The settings pages share one heading scale, set here and in `app.css`: the page title
/// (`h1.settings-page-title`), a section heading (`h3.ws-heading`) over each card, with an
/// optional caption under it, and a sub-heading (`h4.ws-subheading`) over a group inside a
/// section.
///
/// `padded` gives a card of free-form content (fields, a status line, actions) its padding in
/// place of hairline-separated rows. `action` sits at the right of the heading, for a button that
/// acts on the whole card ("Refresh").
#[component]
pub fn SettingsSection(
    title: String,
    #[props(default)] description: Option<String>,
    #[props(default)] padded: bool,
    #[props(default)] action: Option<Element>,
    children: Element,
) -> Element {
    let key = setting_key(&title);
    rsx! {
        section { class: "ws-section", "data-setting": "{key}",
            div { class: "ws-section-head",
                div { class: "ws-section-title",
                    h3 { class: "ws-heading", "{title}" }
                    if let Some(action) = action {
                        div { class: "ws-section-action", {action} }
                    }
                }
                if let Some(description) = &description {
                    p { class: "ws-section-desc", "{description}" }
                }
            }
            div { class: if padded { "card pad" } else { "ws-card" }, {children} }
        }
    }
}

/// A small chevron that follows the text colour. `down` false points right.
#[component]
pub(crate) fn Chevron(down: bool) -> Element {
    let d = if down { "M3 5l4 4 4-4" } else { "M5 3l4 4-4 4" };
    rsx! {
        svg {
            class: "ws-chevron",
            width: "14",
            height: "14",
            view_box: "0 0 14 14",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.6",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            path { d }
        }
    }
}

/// The option a select shows while the machines disagree; picking any other sets them all.
pub(crate) const MIXED_OPTION: &str = "__mixed";

/// Keep a select on "Mixed" after a pick, until every machine has answered: the browser has already
/// moved it, and a refusal leaves the machines apart. `id` is the select's.
pub(crate) fn hold_mixed(id: &str) {
    let id = serde_json::to_string(id).unwrap_or_default();
    document::eval(&format!(
        "const e = document.getElementById({id}); if (e) e.value = '{MIXED_OPTION}';"
    ));
}

/// A click on a switch: one whose machines disagree turns them all on, and shows that only once
/// they have answered. `true` when the click was that.
pub(crate) fn click_mixed(event: &MouseEvent, mixed: bool) -> bool {
    if mixed {
        event.prevent_default();
    }
    mixed
}

/// The key a worktree row's layers button opens with. The repositories folder has one only where
/// machines are compared: it has no layers.
fn row_setting_key(field: WorktreeField) -> Option<String> {
    let repositories = field == WorktreeField::RepositoriesLocation && is_everywhere();
    worktree_setting_key(field).or_else(|| repositories.then(|| "repositories.location".to_owned()))
}

/// "Mixed", when the machines disagree on the row's setting.
fn row_mixed(field: WorktreeField) -> Option<String> {
    mixed(&row_setting_key(field)?)
}

fn dom_id(field: WorktreeField, part: &str) -> String {
    format!("ws-{field:?}-{part}")
}

/// The shared row frame: title, description, source label, Reset, error, and the control slot.
#[component]
fn RowFrame(
    info: WorktreeFieldInfo,
    onreset: EventHandler<WorktreeField>,
    /// The control goes under the text, as wide as the row.
    #[props(default)]
    stack: bool,
    children: Element,
) -> Element {
    let title_id = dom_id(info.field, "title");
    let desc_id = dom_id(info.field, "desc");
    let error_id = dom_id(info.field, "error");
    let class = match (info.enabled, stack) {
        (true, false) => "ws-row",
        (false, false) => "ws-row disabled",
        (true, true) => "ws-row ws-row-stack",
        (false, true) => "ws-row ws-row-stack disabled",
    };
    let field = info.field;
    let key = setting_key(&info.label);
    rsx! {
        div { class: "{class}", "data-field": "{field:?}", "data-setting": "{key}",
            div { class: "ws-row-text",
                div { class: "ws-title-line",
                    div { id: "{title_id}", class: "ws-row-title", "{info.label}" }
                    if let Some(setting) = row_setting_key(field) {
                        LayersButton { setting, label: info.label.clone() }
                    }
                }
                div { id: "{desc_id}", class: "ws-row-desc", "{info.description}" }
                if !info.source_label.is_empty() || info.can_reset {
                div { class: "ws-row-meta",
                    if !info.source_label.is_empty() {
                        span { class: "ws-source", "{info.source_label}" }
                    }
                    if info.can_reset {
                        button {
                            r#type: "button",
                            class: "ws-reset",
                            disabled: !info.enabled,
                            aria_describedby: "{title_id}",
                            onclick: move |_| onreset.call(field),
                            "{info.reset_label}"
                        }
                    }
                }
                }
                if let Some(error) = &info.error {
                    div { id: "{error_id}", class: "ws-error", role: "alert", "{error}" }
                }
            }
            div { class: "ws-row-control", {children} }
        }
    }
}

/// The ids a control points at: `aria-describedby` covers the description and any error.
fn described_by(info: &WorktreeFieldInfo) -> String {
    let desc = dom_id(info.field, "desc");
    if info.error.is_some() {
        format!("{desc} {}", dom_id(info.field, "error"))
    } else {
        desc
    }
}

/// The pill switch itself, shared by the toggle and day-count rows.
#[component]
fn Switch(info: WorktreeFieldInfo, on: bool, onchange: EventHandler<bool>) -> Element {
    let title_id = dom_id(info.field, "title");
    let described = described_by(&info);
    let mixed = row_mixed(info.field).is_some();
    rsx! {
        input {
            r#type: "checkbox",
            role: "switch",
            class: if mixed { "ws-switch mixed" } else { "ws-switch" },
            checked: on && !mixed,
            aria_checked: if mixed { "mixed" } else if on { "true" } else { "false" },
            aria_labelledby: "{title_id}",
            aria_describedby: "{described}",
            aria_invalid: info.error.is_some(),
            disabled: !info.enabled,
            onclick: move |event| {
                if click_mixed(&event, mixed) {
                    onchange.call(true);
                }
            },
            onchange: move |event| onchange.call(event.checked()),
        }
    }
}

/// A row whose control the caller draws, for settings that are not worktree fields. `id` keeps its
/// title and description ids unique; the title and description carry the same classes as every
/// other row, "Reset" shows only when `onreset` is given, and an empty description is left out.
/// `error` is drawn under the description, with the id `{id}-error`.
/// `sub` indents it under the row above, for a setting that only matters when that one is on.
#[component]
pub fn PlainRow(
    id: String,
    label: String,
    description: String,
    #[props(default)] reset_label: Option<String>,
    #[props(default)] onreset: Option<EventHandler<()>>,
    #[props(default)] error: Option<String>,
    #[props(default)] sub: bool,
    children: Element,
) -> Element {
    let title_id = format!("{id}-title");
    let desc_id = format!("{id}-desc");
    let key = setting_key(&label);
    rsx! {
        div { class: if sub { "ws-row sub" } else { "ws-row" }, "data-row": "{id}", "data-setting": "{key}",
            div { class: "ws-row-text",
                div { id: "{title_id}", class: "ws-row-title", "{label}" }
                if !description.is_empty() {
                    div { id: "{desc_id}", class: "ws-row-desc", "{description}" }
                }
                if let (Some(reset_label), Some(onreset)) = (reset_label, onreset) {
                    div { class: "ws-row-meta",
                        button {
                            r#type: "button",
                            class: "ws-reset",
                            aria_describedby: "{title_id}",
                            onclick: move |_| onreset.call(()),
                            "{reset_label}"
                        }
                    }
                }
                if let Some(error) = &error {
                    div { id: "{id}-error", class: "ws-error", role: "alert", "{error}" }
                }
            }
            div { class: "ws-row-control", {children} }
        }
    }
}

/// A row that shows a read-only value on the right: a path, a mode, a count.
#[component]
pub fn ValueRow(
    id: String,
    label: String,
    #[props(default)] description: String,
    value: String,
    #[props(default)] sub: bool,
) -> Element {
    rsx! {
        PlainRow { id, label, description, sub,
            span { class: "ws-value", title: "{value}", "{value}" }
        }
    }
}

/// A row that shows a status pill on the right, with an optional muted note beside it.
#[component]
pub fn PillRow(
    id: String,
    label: String,
    #[props(default)] description: String,
    pill: String,
    tone: Tone,
    #[props(default)] note: Option<String>,
) -> Element {
    rsx! {
        PlainRow { id, label, description,
            div { class: "ws-inline",
                if let Some(note) = &note {
                    span { class: "ws-unit", "{note}" }
                }
                Pill { label: pill, tone }
            }
        }
    }
}

/// One option of a [`SelectRow`]: the id sent back and the label shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectOption {
    pub(crate) id: String,
    pub(crate) label: String,
}

impl SelectOption {
    pub(crate) fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

/// A row with a 240px select for a setting that is not a worktree field. `onchange` gets the
/// chosen option id.
#[component]
pub fn SelectRow(
    id: String,
    label: String,
    #[props(default)] description: String,
    options: Vec<SelectOption>,
    selected: String,
    #[props(default = true)] enabled: bool,
    #[props(default)] sub: bool,
    onchange: EventHandler<String>,
) -> Element {
    let title_id = format!("{id}-title");
    let desc_id = format!("{id}-desc");
    let described = (!description.is_empty()).then_some(desc_id);
    rsx! {
        PlainRow { id, label, description, sub,
            span { class: "ws-select",
                select {
                    aria_labelledby: "{title_id}",
                    aria_describedby: described,
                    disabled: !enabled,
                    onchange: move |event| onchange.call(event.value()),
                    for option in options.iter() {
                        option {
                            key: "{option.id}",
                            value: "{option.id}",
                            selected: option.id == selected,
                            "{option.label}"
                        }
                    }
                }
                Chevron { down: true }
            }
        }
    }
}

/// A row with a segmented control: a few choices, all in view. `onpick` gets the index.
#[component]
pub fn SegmentedRow(
    id: String,
    label: String,
    #[props(default)] description: String,
    items: Vec<(String, bool)>,
    onpick: EventHandler<usize>,
) -> Element {
    let name = label.clone();
    rsx! {
        PlainRow { id, label, description,
            Segmented { label: name, items, onpick }
        }
    }
}

/// How a [`RowButton`] reads: a plain button, the page's main action, or one that removes or
/// stops something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RowButtonKind {
    #[default]
    Plain,
    Primary,
    Danger,
}

impl RowButtonKind {
    const fn class(self) -> &'static str {
        match self {
            Self::Plain => "btn",
            Self::Primary => "btn primary",
            Self::Danger => "btn danger",
        }
    }
}

/// A button in a row's control slot; put several in a [`PlainRow`] and they sit side by side.
/// `reason` is the tooltip while it is disabled.
#[component]
pub fn RowButton(
    label: String,
    #[props(default)] kind: RowButtonKind,
    #[props(default = true)] enabled: bool,
    #[props(default)] reason: Option<String>,
    onclick: EventHandler<()>,
) -> Element {
    let tip = if enabled {
        String::new()
    } else {
        reason.unwrap_or_default()
    };
    rsx! {
        button {
            r#type: "button",
            class: "{kind.class()}",
            "data-slot": "button",
            disabled: !enabled,
            "data-tip": "{tip}",
            onclick: move |_| onclick.call(()),
            "{label}"
        }
    }
}

/// The "more" row: the whole row is a button that opens a further page or sheet, with an optional
/// value (a count, the current choice) before the chevron.
#[component]
pub fn MoreRow(
    id: String,
    label: String,
    #[props(default)] description: String,
    #[props(default)] value: Option<String>,
    onclick: EventHandler<()>,
) -> Element {
    let title_id = format!("{id}-title");
    let desc_id = format!("{id}-desc");
    rsx! {
        button {
            r#type: "button",
            class: "ws-row ws-more",
            "data-row": "{id}",
            "data-setting": setting_key(&label),
            aria_labelledby: "{title_id}",
            aria_describedby: if description.is_empty() { None } else { Some(desc_id.clone()) },
            onclick: move |_| onclick.call(()),
            span { class: "ws-row-text",
                span { id: "{title_id}", class: "ws-row-title", "{label}" }
                if !description.is_empty() {
                    span { id: "{desc_id}", class: "ws-row-desc", "{description}" }
                }
            }
            span { class: "ws-row-control ws-inline",
                if let Some(value) = &value {
                    span { class: "ws-value", "{value}" }
                }
                Chevron { down: false }
            }
        }
    }
}

/// A row with a pill switch.
#[component]
pub fn ToggleRow(
    view: WorktreeToggleView,
    onchange: EventHandler<bool>,
    onreset: EventHandler<WorktreeField>,
) -> Element {
    rsx! {
        RowFrame { info: view.info.clone(), onreset,
            Switch { info: view.info.clone(), on: view.on, onchange }
        }
    }
}

/// A row with a text box that commits on blur or Enter. With `area` it is a few lines tall, under
/// the row's text, holds at most `area` characters and commits on blur only: Enter is a new line.
#[component]
pub fn TextRow(
    view: WorktreeTextView,
    #[props(default)] area: Option<u32>,
    oncommit: EventHandler<String>,
    onreset: EventHandler<WorktreeField>,
) -> Element {
    let mixed = row_mixed(view.info.field);
    let is_mixed = mixed.is_some();
    let shown = match (&view.rejected_value, &mixed) {
        (Some(rejected), _) => rejected.clone(),
        (None, Some(_)) => String::new(),
        (None, None) => view.value.clone(),
    };
    let placeholder = mixed.unwrap_or_else(|| view.placeholder.clone());
    let mut draft = use_signal(|| shown.clone());
    // What the box held when it was last committed or filled from the view.
    let mut base = use_signal(|| shown.clone());
    use_effect(use_reactive!(|shown| {
        draft.set(shown.clone());
        base.set(shown);
    }));
    let mut commit = move || {
        let text = draft.peek().clone();
        if text != *base.peek() {
            base.set(text.clone());
            oncommit.call(text);
            if is_mixed {
                // Mixed until every machine has answered.
                draft.set(String::new());
                base.set(String::new());
            }
        }
    };
    let info = &view.info;
    let title_id = dom_id(info.field, "title");
    let described = described_by(info);
    if let Some(max) = area {
        return rsx! {
            RowFrame { info: info.clone(), onreset, stack: true,
                textarea {
                    class: "field area ws-input ws-area",
                    rows: "3",
                    maxlength: "{max}",
                    value: "{draft}",
                    placeholder: "{placeholder}",
                    aria_labelledby: "{title_id}",
                    aria_describedby: "{described}",
                    aria_invalid: info.error.is_some(),
                    disabled: !info.enabled,
                    oninput: move |event| draft.set(event.value()),
                    onblur: move |_| commit(),
                }
            }
        };
    }
    rsx! {
        RowFrame { info: info.clone(), onreset,
            input {
                r#type: "text",
                class: "field ws-input",
                value: "{draft}",
                placeholder: "{placeholder}",
                spellcheck: false,
                autocomplete: "off",
                aria_labelledby: "{title_id}",
                aria_describedby: "{described}",
                aria_invalid: info.error.is_some(),
                disabled: !info.enabled,
                oninput: move |event| draft.set(event.value()),
                onblur: move |_| commit(),
                onkeydown: move |event| {
                    if event.key() == Key::Enter {
                        commit();
                    }
                },
            }
        }
    }
}

/// A row with a select: a bordered value with a chevron, over a native `<select>` for keyboard and
/// screen-reader support. `onchange` gets the chosen option id.
#[component]
pub fn ChoiceRow(
    view: WorktreeChoiceView,
    onchange: EventHandler<String>,
    onreset: EventHandler<WorktreeField>,
) -> Element {
    let info = &view.info;
    let title_id = dom_id(info.field, "title");
    let described = described_by(info);
    let mixed = row_mixed(info.field);
    let is_mixed = mixed.is_some();
    let select_id = dom_id(info.field, "select");
    let held = select_id.clone();
    rsx! {
        RowFrame { info: info.clone(), onreset,
            span { class: "ws-select",
                select {
                    aria_labelledby: "{title_id}",
                    aria_describedby: "{described}",
                    aria_invalid: info.error.is_some(),
                    disabled: !info.enabled,
                    id: "{select_id}",
                    onchange: move |event| {
                        onchange.call(event.value());
                        if is_mixed {
                            hold_mixed(&held);
                        }
                    },
                    if let Some(mixed) = &mixed {
                        option { value: MIXED_OPTION, selected: true, disabled: true, "{mixed}" }
                    }
                    for option in view.options.iter() {
                        option {
                            key: "{option.id}",
                            value: "{option.id}",
                            selected: mixed.is_none() && option.id == view.selected,
                            "{option.label}"
                        }
                    }
                }
                Chevron { down: true }
            }
        }
    }
}

/// The smallest day count to commit for typed text, or `None` when it is not a number.
fn parse_days(text: &str, min_days: u32) -> Option<u32> {
    text.trim().parse::<u32>().ok().map(|n| n.max(min_days))
}

/// The "number with Off" row: a switch, and a day count beside it while on.
#[component]
pub fn InactiveRow(
    view: WorktreeInactiveView,
    ontoggle: EventHandler<bool>,
    oncommit_days: EventHandler<u32>,
    onreset: EventHandler<WorktreeField>,
) -> Element {
    let days = view.days;
    let mut draft = use_signal(|| days.to_string());
    use_effect(use_reactive!(|days| draft.set(days.to_string())));
    let min_days = view.min_days;
    let mut commit = move || {
        let parsed = parse_days(&draft.peek(), min_days);
        match parsed {
            Some(n) => {
                draft.set(n.to_string());
                if n != days {
                    oncommit_days.call(n);
                }
            }
            // Not a number: put the last good count back.
            None => draft.set(days.to_string()),
        }
    };
    let info = &view.info;
    let title_id = dom_id(info.field, "title");
    let described = described_by(info);
    let mixed = row_mixed(info.field);
    rsx! {
        RowFrame { info: info.clone(), onreset,
            div { class: "ws-inline",
                if let Some(mixed) = &mixed {
                    span { class: "ws-unit", "{mixed}" }
                } else if view.on {
                    input {
                        r#type: "text",
                        inputmode: "numeric",
                        class: "field ws-input ws-number",
                        value: "{draft}",
                        aria_labelledby: "{title_id}",
                        aria_describedby: "{described}",
                        aria_invalid: info.error.is_some(),
                        disabled: !info.enabled,
                        oninput: move |event| draft.set(event.value()),
                        onblur: move |_| commit(),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                commit();
                            }
                        },
                    }
                    span { class: "ws-unit", "{view.unit_label}" }
                } else {
                    span { class: "ws-unit", "{view.off_label}" }
                }
                Switch { info: info.clone(), on: view.on, onchange: ontoggle }
            }
        }
    }
}

/// The "Advanced" disclosure row; its child rows render below it, in the same card, while open.
#[component]
pub fn AdvancedRow(
    view: WorktreeAdvancedView,
    ontoggle: EventHandler<WorktreeGroup>,
    children: Element,
) -> Element {
    let group = view.group;
    let body_id = format!("ws-advanced-{group:?}");
    rsx! {
        button {
            r#type: "button",
            class: "ws-advanced",
            aria_expanded: view.expanded,
            aria_controls: "{body_id}",
            onclick: move |_| ontoggle.call(group),
            Chevron { down: view.expanded }
            span { "{view.title}" }
        }
        if view.expanded {
            div { id: "{body_id}", class: "ws-advanced-body", {children} }
        }
    }
}

/// A label and the Issues screen's repository picker. `onchange` gets the repository id, or `None` for All
/// repositories. The first group has no heading; the rest become `<optgroup>`s.
#[component]
pub fn ScopePicker(
    label: String,
    groups: Vec<WorktreeScopeGroupView>,
    selected_label: String,
    enabled: bool,
    onchange: EventHandler<Option<String>>,
) -> Element {
    let selected_key = groups
        .iter()
        .flat_map(|group| group.options.iter())
        .find(|option| option.selected)
        .map(|option| option.key.clone())
        .unwrap_or_default();
    let lookup = groups.clone();
    rsx! {
        div { class: "ws-scope",
            span { id: "ws-scope-label", class: "ws-scope-label", "{label}" }
            span { class: "ws-select compact",
                select {
                    aria_labelledby: "ws-scope-label",
                    "data-tip": "{selected_label}",
                    disabled: !enabled,
                    onchange: move |event| {
                        let key = event.value();
                        let found = lookup
                            .iter()
                            .flat_map(|group| group.options.iter())
                            .find(|option| option.key == key);
                        if let Some(option) = found {
                            onchange.call(option.repository_id.clone());
                        }
                    },
                    for (index, group) in groups.iter().enumerate() {
                        if let Some(heading) = &group.heading {
                            optgroup { key: "{index}", label: "{heading}",
                                for option in group.options.iter() {
                                    option {
                                        key: "{option.key}",
                                        value: "{option.key}",
                                        selected: option.key == selected_key,
                                        "{option.label}"
                                    }
                                }
                            }
                        } else {
                            for option in group.options.iter() {
                                option {
                                    key: "{option.key}",
                                    value: "{option.key}",
                                    selected: option.key == selected_key,
                                    "{option.label}"
                                }
                            }
                        }
                    }
                }
                Chevron { down: true }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_days_parse_and_respect_the_minimum() {
        assert_eq!(parse_days("30", 1), Some(30));
        assert_eq!(parse_days(" 7 ", 1), Some(7));
        assert_eq!(parse_days("0", 1), Some(1));
        assert_eq!(parse_days("abc", 1), None);
        assert_eq!(parse_days("-3", 1), None);
        assert_eq!(parse_days("", 1), None);
    }

    #[test]
    fn dom_ids_are_per_field_and_per_part() {
        assert_ne!(
            dom_id(WorktreeField::Location, "title"),
            dom_id(WorktreeField::DryRun, "title")
        );
        assert_ne!(
            dom_id(WorktreeField::DryRun, "title"),
            dom_id(WorktreeField::DryRun, "desc")
        );
    }

    fn info(field: WorktreeField) -> WorktreeFieldInfo {
        WorktreeFieldInfo {
            field,
            label: "Label".to_owned(),
            description: "Description".to_owned(),
            source: ot_app_core::WorktreeSourceKind::Own,
            source_label: "Default".to_owned(),
            can_reset: true,
            reset_label: "Reset".to_owned(),
            enabled: true,
            error: Some("Refused".to_owned()),
        }
    }

    #[test]
    fn every_row_builds_without_panicking() {
        fn page() -> Element {
            let toggle = WorktreeToggleView {
                info: info(WorktreeField::DryRun),
                on: true,
            };
            let text = WorktreeTextView {
                info: info(WorktreeField::Location),
                value: "a".to_owned(),
                placeholder: "b".to_owned(),
                rejected_value: Some("c".to_owned()),
            };
            let inactive = WorktreeInactiveView {
                info: info(WorktreeField::InactiveDays),
                on: false,
                days: 30,
                off_label: "Off".to_owned(),
                unit_label: "days".to_owned(),
                min_days: 1,
            };
            let advanced = WorktreeAdvancedView {
                group: WorktreeGroup::Cleanup,
                title: "Advanced".to_owned(),
                expanded: true,
            };
            rsx! {
                SettingsSection { title: "Cleanup".to_owned(),
                    ToggleRow { view: toggle, onchange: |_| {}, onreset: |_| {} }
                    TextRow { view: text, oncommit: |_| {}, onreset: |_| {} }
                    InactiveRow { view: inactive, ontoggle: |_| {}, oncommit_days: |_| {}, onreset: |_| {} }
                    AdvancedRow { view: advanced, ontoggle: |_| {} }
                }
                SettingsPageColumn {
                    title: "General".to_owned(),
                    description: "How the app connects and searches.".to_owned(),
                    SettingsSection { title: "Rows".to_owned(), description: "Every kind.".to_owned(),
                        PillRow { id: "pill", label: "Pill".to_owned(), pill: "Connected".to_owned(), tone: Tone::Success, note: "4 ms".to_owned() }
                        ValueRow { id: "value", label: "Value".to_owned(), value: "/tmp/otd.sock".to_owned() }
                        SelectRow {
                            id: "select",
                            label: "Select".to_owned(),
                            description: "One of a few".to_owned(),
                            options: vec![SelectOption::new("a", "A"), SelectOption::new("b", "B")],
                            selected: "b".to_owned(),
                            onchange: |_| {},
                        }
                        ValueRow { id: "sub", label: "Sub".to_owned(), value: "x".to_owned(), sub: true }
                        SegmentedRow {
                            id: "seg",
                            label: "Segmented".to_owned(),
                            items: vec![("Light".to_owned(), true), ("Dark".to_owned(), false)],
                            onpick: |_| {},
                        }
                        PlainRow { id: "buttons", label: "Buttons".to_owned(), description: String::new(),
                            div { class: "ws-inline",
                                RowButton { label: "Plain".to_owned(), onclick: |()| {} }
                                RowButton { label: "Primary".to_owned(), kind: RowButtonKind::Primary, onclick: |()| {} }
                                RowButton { label: "Remove".to_owned(), kind: RowButtonKind::Danger, enabled: false, reason: "Busy".to_owned(), onclick: |()| {} }
                            }
                        }
                        MoreRow { id: "more", label: "More".to_owned(), value: "3".to_owned(), onclick: |()| {} }
                    }
                }
            }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
    }
}
