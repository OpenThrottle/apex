//! Settings › Open source licences (plan 01a2d21b), over app-core's `licenses` model: the row
//! that opens it from Updates, the filtered list and one component's full licence text.

use dioxus::prelude::*;
use ot_app_core::{Intent, LicenseDetailView, LicensesInput, LicensesView, SettingsPage};

use crate::common::{Modal, send};
use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SettingsSection};

fn licenses(input: LicensesInput) {
    send(Intent::Licenses { input });
}

/// The row on Settings › Updates, under the versions.
#[component]
pub(crate) fn LicensesRow() -> Element {
    rsx! {
        SettingsSection { title: "Legal".to_owned(),
            PlainRow {
                id: "updates-licenses",
                label: "Open source licences".to_owned(),
                description: "The licence of everything OpenThrottle ships.".to_owned(),
                RowButton {
                    label: "View".to_owned(),
                    kind: RowButtonKind::Plain,
                    onclick: |()| send(Intent::OpenSettingsPage { page: SettingsPage::Licenses }),
                }
            }
        }
    }
}

#[component]
pub(crate) fn LicensesPage(view: LicensesView) -> Element {
    rsx! {
        div { class: "license-toolbar",
            button {
                r#type: "button",
                class: "btn",
                "data-slot": "button",
                onclick: |_| send(Intent::OpenSettingsPage { page: SettingsPage::Updates }),
                "‹ Updates"
            }
        }
        SettingsSection { title: "Components".to_owned(), padded: true,
            div { class: "license-toolbar",
                input {
                    class: "field license-filter",
                    r#type: "search",
                    placeholder: "Filter by name or licence",
                    aria_label: "Filter by name or licence",
                    value: "{view.query}",
                    oninput: |event| licenses(LicensesInput::SetQuery { text: event.value() }),
                }
                span { class: "muted", role: "status", "{view.count}" }
            }
            if let Some(status) = &view.status {
                p { class: "para muted", role: "status", "{status}" }
            }
            ul { class: "license-list",
                for row in view.rows.iter() {
                    {
                        let index = row.index;
                        rsx! {
                            li { key: "{index}",
                                button {
                                    r#type: "button",
                                    class: "license-row",
                                    "data-license": "{row.name}",
                                    onclick: move |_| licenses(LicensesInput::Open { index }),
                                    span { class: "license-name", "{row.name}" }
                                    span { class: "license-version muted mono", "{row.version}" }
                                    span { class: "license-id muted", "{row.license}" }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(detail) = view.detail {
            LicenseDetail { detail }
        }
    }
}

#[component]
fn LicenseDetail(detail: LicenseDetailView) -> Element {
    let source = detail.source_url.clone();
    rsx! {
        Modal {
            title: detail.title.clone(),
            wide: true,
            onclose: |()| licenses(LicensesInput::Close),
            footer: rsx! {
                if let Some(url) = source {
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        "data-action": "license-source",
                        title: "{url}",
                        onclick: move |_| send(Intent::OpenUrl { url: url.clone() }),
                        "Source"
                    }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    "data-action": "license-close",
                    onclick: |_| licenses(LicensesInput::Close),
                    "Close"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    "data-action": "license-copy",
                    onclick: |_| licenses(LicensesInput::Copy),
                    "Copy"
                }
            },
            p { class: "para", "{detail.license}" }
            if !detail.authors.is_empty() {
                p { class: "para muted", "{detail.authors}" }
            }
            if !detail.note.is_empty() {
                p { class: "para muted", "{detail.note}" }
            }
            for file in detail.files {
                section { key: "{file.name}",
                    h3 { class: "ws-heading", "{file.name}" }
                    pre { class: "license-text mono", "{file.text}" }
                }
            }
        }
    }
}
