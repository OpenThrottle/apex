//! Settings › Import (plan 01a29eb2): the picker for past agent sessions, its progress, and the
//! one-time card that offers it. The state is `ot_app_core::session_import`; this only draws it
//! and sends its inputs. Agent names arrive in the view, from the driver list.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, SessionImportCardView, SessionImportInput, SessionImportProgressView,
    SessionImportRowView, SessionImportView, SettingsPage, Tone,
};

use crate::common::{Banner, Progress, Segmented, date_time, send};
use crate::settings_rows::SettingsSection;

fn import(input: SessionImportInput) {
    send(Intent::SessionImport { input });
}

/// The page: the header with Import, the search and the Pre-selected / All switch, the rows, the
/// collapsed group of folders that are gone, and the progress while it runs.
#[component]
pub(crate) fn SessionImportPage(view: SessionImportView) -> Element {
    let busy = view.progress.as_ref().is_some_and(|p| p.running);
    rsx! {
        SettingsSection { title: "Past sessions".to_owned(),
            description: "Claude Code, Codex and Pi sessions become chats you can search. They resume in their own folder, with the agent that ran them. Nothing in the agents' folders is changed.".to_owned(),
            div { class: "import-page",
                div { class: "import-head",
                    span { class: "import-header", role: "status", "{view.header}" }
                    button {
                        r#type: "button",
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: !view.can_import,
                        title: view.disabled_reason.clone().unwrap_or_default(),
                        onclick: |_| import(SessionImportInput::Start),
                        "{view.import_label}"
                    }
                }
                if let Some(progress) = &view.progress {
                    ProgressBlock { progress: progress.clone() }
                }
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                div { class: "import-tools",
                    input {
                        class: "field import-search",
                        r#type: "search",
                        value: "{view.search}",
                        placeholder: "{view.search_placeholder}",
                        aria_label: "{view.search_placeholder}",
                        oninput: move |event| import(SessionImportInput::SearchChanged { text: event.value() }),
                    }
                    Segmented {
                        label: "Which folders to list".to_owned(),
                        items: vec![
                            ("Pre-selected".to_owned(), !view.all),
                            ("All".to_owned(), view.all),
                        ],
                        onpick: move |index: usize| import(SessionImportInput::ModeChanged { all: index == 1 }),
                    }
                }
                div { class: "import-list", role: "group", aria_label: "Folders with sessions",
                    for row in view.rows.iter().cloned() {
                        RowView { key: "{row.path}", row, busy }
                    }
                    if let Some(note) = &view.note {
                        div { class: "caption import-note", {crate::os_words::words(&note)} }
                    }
                    if let Some(heading) = &view.missing_heading {
                        button {
                            r#type: "button",
                            class: "import-missing-head",
                            aria_expanded: "{view.missing_open}",
                            onclick: |_| import(SessionImportInput::ToggleMissing),
                            span { class: "import-missing-caret", if view.missing_open { "\u{25be}" } else { "\u{25b8}" } }
                            "{heading}"
                        }
                        if view.missing_open {
                            for row in view.missing.iter().cloned() {
                                RowView { key: "{row.path}", row, busy }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn RowView(row: SessionImportRowView, busy: bool) -> Element {
    let path = row.path.clone();
    let agents = row
        .sources
        .iter()
        .map(|source| format!("{} {}", source.name, source.sessions))
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    rsx! {
        label { class: if busy { "ot-check-row import-row disabled" } else { "ot-check-row import-row" },
            input {
                r#type: "checkbox",
                checked: row.ticked,
                disabled: busy,
                onchange: move |_| import(SessionImportInput::ToggleRow { path: path.clone() }),
            }
            div { class: "import-row-body",
                span { class: "import-row-title", "{row.title}" }
                if row.title != row.path_label {
                    span { class: "caption import-row-path", "{row.path_label}" }
                }
                span { class: "caption", {crate::os_words::words(&agents)} }
                if let Some(history) = &row.history_note {
                    span { class: "caption import-row-history", {crate::os_words::words(&history)} }
                }
            }
            div { class: "import-row-side",
                span { class: "caption", {crate::os_words::words(&row.sessions_label)} }
                if let Some(at) = row.last_active_ms {
                    span { class: "caption", "Last active {date_time(at)}" }
                }
                span { class: "caption import-row-note", {crate::os_words::words(&row.note)} }
            }
        }
    }
}

#[component]
fn ProgressBlock(progress: SessionImportProgressView) -> Element {
    rsx! {
        div { class: "import-progress", role: "status",
            if progress.running {
                span { "{progress.label}" }
                Progress { value: progress.percent as f32 / 100.0 }
            }
            if let Some(indexing) = &progress.indexing_label {
                span { class: "caption", {crate::os_words::words(&indexing)} }
            }
            if let Some(result) = &progress.result {
                span { "{result}" }
            }
            for warning in progress.warnings.iter() {
                span { key: "{warning}", class: "caption", {crate::os_words::words(&warning)} }
            }
            if progress.running {
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !progress.can_cancel,
                    onclick: |_| import(SessionImportInput::Cancel),
                    if progress.cancelling { "Stopping…" } else { "Cancel" }
                }
            }
        }
    }
}

/// The one-time card: what was found, Import… and Dismiss.
#[component]
pub(crate) fn SessionImportCard(card: SessionImportCardView) -> Element {
    rsx! {
        div { class: "conn-banner quiet import-card", role: "status",
            span { class: "conn-banner-text", "{card.message}" }
            button {
                class: "btn conn-banner-action",
                "data-slot": "button",
                onclick: |_| {
                    send(Intent::OpenSettingsPage { page: SettingsPage::Import });
                    // Offered once: seeing the picker is enough.
                    import(SessionImportInput::DismissCard);
                },
                "{card.action_label}"
            }
            button {
                class: "btn conn-banner-action",
                "data-slot": "button",
                onclick: |_| import(SessionImportInput::DismissCard),
                "{card.dismiss_label}"
            }
        }
    }
}
