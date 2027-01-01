//! Settings › Browser › Import sign-ins (plan 01a27bad-f70c): the sheet that copies some sites'
//! sign-ins from another browser into a profile. The state is `ot_app_core::sign_in_import`; this
//! only draws it and sends its inputs.

use dioxus::prelude::*;
use ot_app_core::{BrowserImportView, BrowserInput, Intent, Tone};

use crate::common::{Banner, Modal, send};
use crate::settings_rows::Chevron;

fn browser(input: BrowserInput) {
    send(Intent::Browser { input });
}

/// The sheet: what is read, the source picker, the sites with a search, and Import.
#[component]
pub(crate) fn ImportSignInsSheet(view: BrowserImportView) -> Element {
    let selected = view
        .sources
        .iter()
        .find(|source| source.selected)
        .map(|source| source.key.clone())
        .unwrap_or_default();
    let busy = view.importing;
    rsx! {
        Modal {
            title: view.heading.clone(),
            focus: ".import-search".to_owned(),
            onclose: |()| browser(BrowserInput::CloseImport),
            footer: rsx! {
                span { class: "modal-reason caption", {crate::os_words::words(&view.ticked_label)} }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| browser(BrowserInput::CloseImport),
                    "{view.close_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !view.can_import,
                    onclick: |_| browser(BrowserInput::StartImport),
                    "{view.import_label}"
                }
            },
            div { class: "form import-form",
                p { class: "para import-explanation", {crate::os_words::words(&view.explanation)} }
                if let Some(result) = &view.result {
                    Banner { text: result.clone(), tone: Tone::Success }
                }
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                label { class: "form-field",
                    span { class: "field-label", "{view.source_label}" }
                    if let Some(note) = &view.sources_note {
                        span { class: "caption import-note", {crate::os_words::words(&note)} }
                    } else {
                        span { class: "ws-select import-source",
                            select {
                                disabled: busy,
                                onchange: move |event| {
                                    browser(BrowserInput::ChooseImportSource { key: event.value() });
                                },
                                for source in view.sources.iter() {
                                    option {
                                        key: "{source.key}",
                                        value: "{source.key}",
                                        selected: source.key == selected,
                                        "{source.label}"
                                    }
                                }
                            }
                            Chevron { down: true }
                        }
                    }
                }
                if let Some(access) = &view.access {
                    div { class: "import-access", role: "note",
                        p { class: "para", {crate::os_words::words(&access.heading)} }
                        ol { class: "import-steps",
                            for step in access.steps.iter() {
                                li { key: "{step}", "{step}" }
                            }
                        }
                    }
                } else if view.sources_note.is_none() {
                    div { class: "form-field import-sites",
                        input {
                            class: "field import-search",
                            r#type: "search",
                            value: "{view.search}",
                            placeholder: "{view.search_placeholder}",
                            aria_label: "{view.search_placeholder}",
                            disabled: !view.can_search,
                            oninput: move |event| {
                                browser(BrowserInput::SetImportSearch { text: event.value() });
                            },
                        }
                        div { class: "import-list", role: "group", aria_label: "Sites",
                            for site in view.sites.iter().cloned() {
                                label {
                                    key: "{site.host}",
                                    class: if busy { "ot-check-row import-site disabled" } else { "ot-check-row import-site" },
                                    input {
                                        r#type: "checkbox",
                                        checked: site.ticked,
                                        disabled: busy,
                                        onchange: {
                                            let host = site.host.clone();
                                            move |_| browser(BrowserInput::ToggleImportSite { host: host.clone() })
                                        },
                                    }
                                    span { class: "import-host", "{site.host}" }
                                    span { class: "caption import-count", {crate::os_words::words(&site.count_label)} }
                                }
                            }
                            if let Some(note) = &view.sites_note {
                                div { class: "caption import-note", {crate::os_words::words(&note)} }
                            }
                        }
                    }
                }
            }
        }
    }
}
