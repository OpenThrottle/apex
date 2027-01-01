//! The automation editor's fields about new issues and pull requests (plan a499dbeb): whose items
//! start it, the labels, checking out the pull request and the placeholders for the prompt; and the box
//! for a list of names, which the tags use too. Every word comes from app-core's views.

use dioxus::prelude::*;
use ot_app_core::{
    AutomationAuthorsKind, AutomationCheckOutView, AutomationItemsInput, AutomationItemsView,
    AutomationNameList, AutomationNamesView, Intent,
};

use crate::automation_editor::{FieldError, Option4, Pick, Prop};
use crate::common::{Banner, Icon, Switch, send};

const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";

fn input(input: AutomationItemsInput) {
    send(Intent::AutomationItems { input });
}

/// The fields under "When", while new issues or pull requests start it.
#[component]
pub fn ItemsSection(items: AutomationItemsView) -> Element {
    let authors: Vec<AutomationAuthorsKind> =
        items.authors_choices.iter().map(|c| c.authors).collect();
    let options: Vec<Option4> = items
        .authors_choices
        .iter()
        .enumerate()
        .map(|(index, c)| (index.to_string(), c.label.clone(), c.selected, true))
        .collect();
    rsx! {
        section { class: "se-section se-items", aria_label: "Which ones start it",
            span { class: "caption", "{items.note}" }
            if let Some(problem) = &items.problem {
                div { class: "se-problem", role: "alert",
                    Banner { text: problem.clone(), tone: ot_app_core::Tone::Warning }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        r#type: "button",
                        onclick: move |_| input(AutomationItemsInput::CheckAgainTapped),
                        "Check again"
                    }
                }
            }
            Prop { label: "Opened by",
                Pick {
                    label: "Opened by",
                    options,
                    onpick: move |value: String| {
                        if let Some(kind) = value.parse::<usize>().ok().and_then(|i| authors.get(i)) {
                            input(AutomationItemsInput::AuthorsSelected(*kind));
                        }
                    },
                }
                if let Some(warning) = &items.authors_warning {
                    span { class: "caption warn", role: "note", "{warning}" }
                }
                if let Some(names) = items.authors.clone() {
                    NameList { label: "Name", names }
                }
            }
            Prop { label: "Labels",
                if items.loading {
                    span { class: "caption", role: "status", "Reading the account and the labels…" }
                }
                NameList { label: "Label", names: items.labels.clone() }
            }
            if let Some(check_out) = items.check_out.clone() {
                CheckOut { check_out }
            }
        }
    }
}

#[component]
fn CheckOut(check_out: AutomationCheckOutView) -> Element {
    rsx! {
        Prop {
            label: "Code",
            note: check_out.disabled_reason.clone().unwrap_or_else(|| check_out.note.clone()),
            div { class: "switch-row",
                Switch {
                    label: "Check out the pull request",
                    on: check_out.on,
                    enabled: check_out.disabled_reason.is_none(),
                    reason: check_out.disabled_reason.clone(),
                    onchange: move |on| input(AutomationItemsInput::CheckOutChanged(on)),
                }
                span { "Check out the pull request" }
            }
        }
        if check_out.on {
            Prop { label: "",
                div { class: "switch-row",
                    Switch {
                        label: "Also from forks",
                        on: check_out.from_forks,
                        enabled: true,
                        reason: None,
                        onchange: move |on| input(AutomationItemsInput::FromForksChanged(on)),
                    }
                    span { "Also from forks" }
                }
                span { class: "caption warn", role: "note", "{check_out.from_forks_warning}" }
            }
        }
    }
}

/// Names as chips, each with a cross, then the way to add one: a list to pick from when the service
/// has one, else a box. `label` is what one of them is called.
#[component]
pub(crate) fn NameList(label: &'static str, names: AutomationNamesView) -> Element {
    let list = names.list;
    let what = label.to_lowercase();
    rsx! {
        if !names.names.is_empty() {
            ul { class: "site-chips",
                for name in names.names.iter() {
                    li { key: "{name}", class: "site-chip",
                        span { class: "caption se-name", "{name}" }
                        button {
                            class: "icon-btn site-chip-remove",
                            r#type: "button",
                            aria_label: "Remove {name}",
                            onclick: {
                                let name = name.clone();
                                move |_| input(AutomationItemsInput::NameRemoved { list, name: name.clone() })
                            },
                            Icon { d: ICON_REMOVE }
                        }
                    }
                }
            }
        }
        if let Some(options) = names.options.clone() {
            LabelPick { list, what, options }
        } else {
            div { class: "site-add",
                input {
                    class: "field",
                    aria_label: "{label}",
                    placeholder: "{names.placeholder}",
                    value: "{names.text}",
                    spellcheck: "false",
                    autocapitalize: "off",
                    autocomplete: "off",
                    oninput: move |e| input(AutomationItemsInput::NameTyped { list, text: e.value() }),
                    onkeydown: move |e| {
                        if e.key() == Key::Enter {
                            e.prevent_default();
                            input(AutomationItemsInput::NameEntered { list });
                        }
                    },
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    r#type: "button",
                    aria_label: "Add {what}",
                    disabled: names.text.trim().is_empty(),
                    onclick: move |_| input(AutomationItemsInput::NameEntered { list }),
                    "Add"
                }
            }
        }
        span { class: "caption", "{names.note}" }
        FieldError { text: names.error.clone() }
    }
}

/// What is left to pick. The box is made again after each pick, so that it shows its heading and not
/// the name just picked.
#[component]
fn LabelPick(list: AutomationNameList, what: String, options: Vec<String>) -> Element {
    let heading = if options.is_empty() {
        format!("No more {what}s to add")
    } else {
        format!("Add a {what}…")
    };
    let count = options.len();
    let mut offered: Vec<Option4> = vec![(String::new(), heading, true, false)];
    offered.extend(
        options
            .into_iter()
            .map(|name| (name.clone(), name, false, true)),
    );
    rsx! {
        for count in [count] {
            Pick {
                key: "{count}",
                label: "Add a {what}",
                options: offered.clone(),
                onpick: move |name: String| {
                    if !name.is_empty() {
                        input(AutomationItemsInput::NamePicked { list, name });
                    }
                },
            }
        }
    }
}

/// What the prompt can say about the item: pressing one types it where the caret is, as an edit of the
/// box's own, so that its undo takes it out again.
#[component]
pub(crate) fn Placeholders(names: Vec<String>) -> Element {
    rsx! {
        div { class: "se-placeholders", role: "group", aria_label: "Insert into the prompt",
            span { class: "caption", "Insert" }
            for name in names {
                button {
                    key: "{name}",
                    class: "se-placeholder",
                    r#type: "button",
                    onclick: {
                        let name = name.clone();
                        move |_| insert(&name)
                    },
                    "{name}"
                }
            }
        }
    }
}

fn insert(name: &str) {
    let text = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".to_owned());
    document::eval(&format!(
        "const el = document.getElementById('automation-prompt'); \
         if (el) {{ el.focus(); document.execCommand('insertText', false, {text}); }}"
    ));
}
