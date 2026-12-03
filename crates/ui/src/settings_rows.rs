//! Row components for the Worktrees settings page (OT plan 4ae66d2c), drawn from the app-core view structs.
//!
//! A [`SettingsSection`] is a heading over a card; a card holds rows, one per setting: title and
//! description on the left, the control on the right. Each row takes its `Worktree*View` whole and
//! hands the screen plain `EventHandler`s to map onto `Intent::Worktrees`. Nothing here decides
//! anything: copy, enabled state, errors and "Reset" all come from the view.
//!
//! Text and number boxes keep a local draft and commit on blur or Enter, never per keystroke. A
//! refused value (`rejected_value`) stays in the box.

use dioxus::prelude::*;
use ot_app_core::{
    WorktreeAdvancedView, WorktreeChoiceView, WorktreeField, WorktreeFieldInfo, WorktreeGroup,
    WorktreeInactiveView, WorktreeScopeGroupView, WorktreeTextView, WorktreeToggleView,
};

/// A heading above a card of rows.
///
/// The settings pages share one heading scale, set here and in `app.css`, and draw no page title
/// (the sidebar or the page picker names the page): a section heading (`h3.ws-heading`) over each
/// card, and a sub-heading (`h4.ws-subheading`) over a group inside a section. The SwiftUI app's
/// `SettingsSectionHeading` and `SettingsSubheading` match them.
///
/// `padded` gives a card of free-form content (fields, a status line, actions) its padding in
/// place of hairline-separated rows.
#[component]
pub fn SettingsSection(
    title: String,
    #[props(default)] padded: bool,
    children: Element,
) -> Element {
    rsx! {
        section { class: "ws-section",
            h3 { class: "ws-heading", "{title}" }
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

fn dom_id(field: WorktreeField, part: &str) -> String {
    format!("ws-{field:?}-{part}")
}

/// The shared row frame: title, description, source label, Reset, error, and the control slot.
#[component]
fn RowFrame(
    info: WorktreeFieldInfo,
    onreset: EventHandler<WorktreeField>,
    children: Element,
) -> Element {
    let title_id = dom_id(info.field, "title");
    let desc_id = dom_id(info.field, "desc");
    let error_id = dom_id(info.field, "error");
    let class = if info.enabled {
        "ws-row"
    } else {
        "ws-row disabled"
    };
    let field = info.field;
    rsx! {
        div { class: "{class}", "data-field": "{field:?}",
            div { class: "ws-row-text",
                div { id: "{title_id}", class: "ws-row-title", "{info.label}" }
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
    rsx! {
        input {
            r#type: "checkbox",
            role: "switch",
            class: "ws-switch",
            checked: on,
            aria_checked: if on { "true" } else { "false" },
            aria_labelledby: "{title_id}",
            aria_describedby: "{described}",
            aria_invalid: info.error.is_some(),
            disabled: !info.enabled,
            onchange: move |event| onchange.call(event.checked()),
        }
    }
}

/// A row whose control the caller draws, for settings that are not worktree fields (the
/// Appearance page's). `id` keeps its title and description ids unique; the title and description
/// carry the same classes as every other row, and "Reset" shows only when `onreset` is given.
#[component]
pub fn PlainRow(
    id: String,
    label: String,
    description: String,
    #[props(default)] reset_label: Option<String>,
    #[props(default)] onreset: Option<EventHandler<()>>,
    children: Element,
) -> Element {
    let title_id = format!("{id}-title");
    let desc_id = format!("{id}-desc");
    rsx! {
        div { class: "ws-row", "data-row": "{id}",
            div { class: "ws-row-text",
                div { id: "{title_id}", class: "ws-row-title", "{label}" }
                div { id: "{desc_id}", class: "ws-row-desc", "{description}" }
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
            }
            div { class: "ws-row-control", {children} }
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

/// A row with a text box that commits on blur or Enter.
#[component]
pub fn TextRow(
    view: WorktreeTextView,
    oncommit: EventHandler<String>,
    onreset: EventHandler<WorktreeField>,
) -> Element {
    let shown = view
        .rejected_value
        .clone()
        .unwrap_or_else(|| view.value.clone());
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
        }
    };
    let info = &view.info;
    let title_id = dom_id(info.field, "title");
    let described = described_by(info);
    rsx! {
        RowFrame { info: info.clone(), onreset,
            input {
                r#type: "text",
                class: "field ws-input",
                value: "{draft}",
                placeholder: "{view.placeholder}",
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
    rsx! {
        RowFrame { info: info.clone(), onreset,
            span { class: "ws-select",
                select {
                    aria_labelledby: "{title_id}",
                    aria_describedby: "{described}",
                    aria_invalid: info.error.is_some(),
                    disabled: !info.enabled,
                    onchange: move |event| onchange.call(event.value()),
                    for option in view.options.iter() {
                        option {
                            key: "{option.id}",
                            value: "{option.id}",
                            selected: option.id == view.selected,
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
    rsx! {
        RowFrame { info: info.clone(), onreset,
            div { class: "ws-inline",
                if view.on {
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

/// "Applying settings for" and the scope picker. `onchange` gets the repository id, or `None` for
/// All repositories. The first group has no heading; the rest become `<optgroup>`s.
#[component]
pub fn ScopeBar(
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
                    title: "{selected_label}",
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
                ScopeBar {
                    label: "Applying settings for".to_owned(),
                    groups: Vec::new(),
                    selected_label: "All repositories".to_owned(),
                    enabled: true,
                    onchange: |_| {},
                }
            }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
    }
}
