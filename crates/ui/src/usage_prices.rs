//! The Model prices sheet over the Usage page (plan 01a2d21c). app-core's model
//! (`ot_app_core::usage_prices`) decides every word and holds what is typed.
//!
//! Save and Reset are `aria-disabled` and never `disabled`: a button that disables itself when
//! pressed drops the keyboard out of the sheet, Escape included.

use dioxus::prelude::*;
use ot_app_core::usage_prices::{
    UsageModelRef, UsagePriceEditorView, UsagePriceRowView, UsagePricesInput, UsagePricesView,
};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, Disclosure, Modal, send};

/// The first rate of the open model.
const FIRST_RATE: &str = ".up-rates .field";

/// Puts the keyboard back on the page's own button, which every window has.
const FOCUS_OPENER: &str = "document.querySelector('.usage-prices-open')?.focus();";

fn input(input: UsagePricesInput) {
    send(Intent::UsagePrices { input });
}

/// Open the sheet, on `model` when one is given.
pub(crate) fn open_prices(model: Option<UsageModelRef>) {
    input(UsagePricesInput::Open { model });
}

fn close() {
    document::eval(FOCUS_OPENER);
    input(UsagePricesInput::Close);
}

#[component]
pub(crate) fn ModelPrices(view: UsagePricesView) -> Element {
    let focus = if view.focus_rates {
        FIRST_RATE
    } else {
        ".up-row"
    };
    rsx! {
        Modal {
            title: view.heading.clone(),
            focus,
            onclose: move |()| close(),
            footer: rsx! {
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn up-close",
                    "data-slot": "button",
                    onclick: move |_| close(),
                    "Done"
                }
            },
            div { class: "up",
                p { class: "up-note", "{view.description}" }
                if let Some(note) = &view.machines_note {
                    p { class: "up-note up-machines", "{note}" }
                }
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                if let Some(empty) = &view.empty_label {
                    div { class: "ws-note", role: "status", "{empty}" }
                }
                for group in view.groups.iter() {
                    section { key: "{group.label}", class: "up-group", aria_label: "{group.label}",
                        h3 { "{group.label}" }
                        ul { class: "up-list",
                            for row in group.rows.iter() {
                                PriceRow {
                                    key: "{row.model.provider}/{row.model.model}",
                                    row: row.clone(),
                                    focus_rates: view.focus_rates,
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn PriceRow(row: UsagePriceRowView, focus_rates: bool) -> Element {
    let model = row.model.clone();
    let open = row.editor.is_some();
    let mut button = use_signal(|| None::<std::rc::Rc<MountedData>>);
    rsx! {
        li { "data-model": "{row.model.model}",
            button {
                r#type: "button",
                class: "up-row",
                aria_expanded: "{open}",
                onmounted: move |event| button.set(Some(event.data())),
                // WebKit gives a clicked button no focus, and the field that had it may go away with
                // the row that folds: then no key, Escape included, would reach the sheet.
                onclick: move |_| {
                    input(UsagePricesInput::Toggle { model: model.clone() });
                    async move {
                        let button = button.peek().clone();
                        if let Some(button) = button {
                            let _ = button.set_focus(true).await;
                        }
                    }
                },
                Disclosure { open }
                span { class: "up-row-main",
                    span { class: "up-row-name",
                        "{row.model.model}"
                        if row.custom {
                            span { class: "tag", "Custom price" }
                        }
                        if row.unsaved {
                            span { class: "tag", "Not saved" }
                        }
                    }
                    span { class: if row.unpriced { "up-row-sub warn" } else { "up-row-sub" }, "{row.price}" }
                    if let Some(mapped) = &row.mapped {
                        span { class: "up-row-sub", "{mapped}" }
                    }
                    if let Some(differs) = &row.differs_note {
                        span { class: "up-row-sub", "{differs}" }
                    }
                }
                span { class: "up-row-calls", "{row.calls}" }
            }
            if let Some(editor) = &row.editor {
                PriceEditor { view: editor.clone(), focus_rates }
            }
        }
    }
}

#[component]
fn PriceEditor(view: UsagePriceEditorView, focus_rates: bool) -> Element {
    // The model ignores Save and Reset while they cannot be pressed.
    let save_on_return = move |event: KeyboardEvent| {
        if event.key() == Key::Enter {
            event.prevent_default();
            input(UsagePricesInput::Save);
        }
    };
    rsx! {
        div { class: "up-editor",
            div { class: "caption", "{view.shipped}" }
            div { class: "up-rates",
                for (index, field) in view.rates.iter().enumerate() {
                    {
                        let rate = field.rate;
                        let error_id = format!("up-rate-error-{index}");
                        rsx! {
                            div { key: "{field.label}", class: "form-field",
                                label { class: "field-label", r#for: "up-rate-{index}", "{field.label}" }
                                input {
                                    id: "up-rate-{index}",
                                    class: "field",
                                    r#type: "text",
                                    inputmode: "decimal",
                                    autocomplete: "off",
                                    spellcheck: false,
                                    value: "{field.text}",
                                    readonly: view.saving,
                                    aria_invalid: if field.error.is_some() { "true" } else { "false" },
                                    aria_describedby: if field.error.is_some() { Some(error_id.clone()) } else { None },
                                    // The models can come after the sheet, which then had no field to focus.
                                    onmounted: move |event| async move {
                                        if focus_rates && index == 0 {
                                            let _ = event.set_focus(true).await;
                                        }
                                    },
                                    oninput: move |event| {
                                        input(UsagePricesInput::SetRate { rate, text: event.value() });
                                    },
                                    onkeydown: save_on_return,
                                }
                                if let Some(error) = &field.error {
                                    span { id: "{error_id}", class: "ws-error", role: "alert", "{error}" }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "form-field",
                label { class: "field-label", r#for: "up-target", "Map to" }
                select {
                    id: "up-target",
                    class: "field picker full",
                    disabled: !view.can_map,
                    aria_invalid: if view.target_error.is_some() { "true" } else { "false" },
                    aria_describedby: "up-target-note",
                    onchange: move |event| {
                        let target = event.value();
                        input(UsagePricesInput::SetTarget {
                            target: (!target.is_empty()).then_some(target),
                        });
                    },
                    option { value: "", selected: view.target.is_empty(), "Not mapped" }
                    for target in view.targets.iter() {
                        option {
                            key: "{target}",
                            value: "{target}",
                            selected: *target == view.target,
                            "{target}"
                        }
                    }
                }
                span { id: "up-target-note",
                    if let Some(error) = &view.target_error {
                        span { class: "ws-error", role: "alert", "{error}" }
                    } else {
                        span { class: "caption", "{view.target_note}" }
                    }
                }
            }
            if let Some(error) = &view.error {
                div { role: "alert", span { class: "ws-error", "{error}" } }
            }
            div { class: "up-actions",
                button {
                    r#type: "button",
                    class: "btn primary up-save",
                    "data-slot": "button",
                    aria_disabled: if view.can_save { "false" } else { "true" },
                    aria_describedby: "up-save-note",
                    onclick: move |_| input(UsagePricesInput::Save),
                    "Save"
                }
                button {
                    r#type: "button",
                    class: "btn up-reset",
                    "data-slot": "button",
                    aria_disabled: if view.can_reset { "false" } else { "true" },
                    onclick: move |_| input(UsagePricesInput::Reset),
                    "{view.reset_label}"
                }
                span { id: "up-save-note", class: "caption", role: "status",
                    if let Some(status) = &view.status {
                        "{status}"
                    } else if let Some(note) = &view.save_note {
                        "{note}"
                    }
                }
            }
        }
    }
}
