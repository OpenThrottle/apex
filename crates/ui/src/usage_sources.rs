//! Settings › Agent CLIs › Usage sources (plan 01a2d21c). app-core's model
//! (`ot_app_core::usage_sources`) decides every word; a typed token stays in the sheet until it is sent.

use dioxus::prelude::*;
use ot_app_core::secrets_settings::save_label;
use ot_app_core::usage_sources::{
    UsageSourceRowView, UsageSourceSheetView, UsageSourceTestView, UsageSourcesInput,
    UsageSourcesView,
};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, Modal, send, tone};
use crate::credential::{CLEARED_NOTE, CredentialField, clear_when_hidden, field_state};
use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SettingsSection};

fn input(input: UsageSourcesInput) {
    send(Intent::UsageSources { input });
}

#[component]
pub(crate) fn UsageSourcesSection(view: UsageSourcesView) -> Element {
    rsx! {
        if let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        SettingsSection {
            title: view.heading.clone(),
            description: Some(view.description.clone()),
            action: rsx! {
                RowButton {
                    label: "Add source",
                    enabled: view.enabled,
                    reason: view.disabled_reason.clone(),
                    onclick: |()| input(UsageSourcesInput::Add),
                }
            },
            if let Some(empty) = &view.empty_label {
                div { class: "ws-note", "{empty}" }
            }
            for row in view.rows.iter() {
                SourceRow {
                    key: "{row.id}",
                    row: row.clone(),
                    enabled: view.enabled,
                    reason: view.disabled_reason.clone(),
                }
            }
        }
        if let Some(sheet) = &view.sheet {
            SourceSheet { view: sheet.clone() }
        }
    }
}

#[component]
fn SourceRow(row: UsageSourceRowView, enabled: bool, reason: Option<String>) -> Element {
    let (test, edit, remove) = (row.id.clone(), row.id.clone(), row.id.clone());
    rsx! {
        div { class: "usage-source",
            PlainRow {
                id: "usage-source-{row.id}",
                label: row.label.clone(),
                description: row.description.clone(),
                if row.confirming {
                    RowButton { label: "Keep it", onclick: |()| input(UsageSourcesInput::KeepIt) }
                    RowButton {
                        label: "Remove source",
                        kind: RowButtonKind::Danger,
                        enabled,
                        reason: reason.clone(),
                        onclick: |()| input(UsageSourcesInput::ConfirmRemove),
                    }
                } else {
                    RowButton {
                        label: "Test",
                        enabled,
                        reason: reason.clone(),
                        onclick: move |()| input(UsageSourcesInput::TestSaved { id: test.clone() }),
                    }
                    RowButton {
                        label: "Edit",
                        enabled,
                        reason: reason.clone(),
                        onclick: move |()| input(UsageSourcesInput::Edit { id: edit.clone() }),
                    }
                    RowButton {
                        label: "Remove",
                        enabled,
                        reason: reason.clone(),
                        onclick: move |()| input(UsageSourcesInput::Remove { id: remove.clone() }),
                    }
                }
            }
            if let Some(test) = &row.test {
                TestResult { view: test.clone() }
            }
        }
    }
}

#[component]
fn TestResult(view: UsageSourceTestView) -> Element {
    rsx! {
        div {
            class: "usage-source-test",
            role: if view.tone == Tone::Danger { "alert" } else { "status" },
            div { class: "credential-message {tone(view.tone)}", "{view.text}" }
            for (index, account) in view.accounts.iter().enumerate() {
                div { key: "{index}", class: "caption", "{account}" }
            }
        }
    }
}

#[component]
fn SourceSheet(view: UsageSourceSheetView) -> Element {
    let mut token = use_signal(String::new);
    let cleared = use_signal(|| false);
    let field = field_state(&token.read());
    let ready = view.can_save && !field.blocks_save;
    let save = move |()| {
        if ready {
            input(UsageSourcesInput::Save {
                token: token.peek().clone(),
            });
        }
    };
    let save_on_return = move |event: KeyboardEvent| {
        if event.key() == Key::Enter {
            event.prevent_default();
            save(());
        }
    };
    rsx! {
        Modal {
            title: view.heading.clone(),
            focus: "#usage-source-name",
            onclose: |()| input(UsageSourcesInput::Close),
            footer: rsx! {
                button {
                    r#type: "button",
                    class: "btn usage-source-try",
                    "data-slot": "button",
                    disabled: !view.can_test || field.blocks_save,
                    onclick: move |_| input(UsageSourcesInput::Test { token: token.peek().clone() }),
                    "Test"
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn usage-source-cancel",
                    "data-slot": "button",
                    onclick: |_| input(UsageSourcesInput::Close),
                    "Cancel"
                }
                button {
                    r#type: "button",
                    class: "btn primary usage-source-save",
                    "data-slot": "button",
                    disabled: !ready,
                    onclick: move |_| save(()),
                    {save_label(&view.save_label, std::slice::from_ref(&field))}
                }
            },
            div {
                class: "up usage-source-sheet",
                id: "usage-source-sheet",
                onmounted: move |_| clear_when_hidden("usage-source-sheet", token, cleared),
                div { class: "form-field",
                    label { class: "field-label", r#for: "usage-source-name", "Name" }
                    input {
                        id: "usage-source-name",
                        class: "field",
                        r#type: "text",
                        autocomplete: "off",
                        placeholder: "My coding plan",
                        value: "{view.label}",
                        readonly: !view.enabled,
                        oninput: |event| input(UsageSourcesInput::SetLabel { text: event.value() }),
                        onkeydown: save_on_return,
                    }
                }
                div { class: "form-field",
                    label { class: "field-label", r#for: "usage-source-url", "Address" }
                    input {
                        id: "usage-source-url",
                        class: "field",
                        r#type: "text",
                        inputmode: "url",
                        autocomplete: "off",
                        autocapitalize: "off",
                        spellcheck: false,
                        placeholder: "https://quota.example.com/limits",
                        value: "{view.url}",
                        readonly: !view.enabled,
                        oninput: |event| input(UsageSourcesInput::SetUrl { text: event.value() }),
                        onkeydown: save_on_return,
                    }
                }
                div { class: "form-field",
                    label { class: "field-label", r#for: "usage-source-token", "Token (optional)" }
                    CredentialField {
                        id: "usage-source-token",
                        label: "Token",
                        placeholder: "Paste a token",
                        value: "{token}",
                        disabled: !view.enabled || view.dropping,
                        oninput: move |text| token.set(text),
                        onsubmit: save,
                    }
                    div { class: "caption", if cleared() { "{CLEARED_NOTE}" } else { "{view.token_note}" } }
                    if let Some(label) = &view.drop_label {
                        div {
                            button {
                                r#type: "button",
                                class: "link usage-source-drop",
                                onclick: {
                                    let drop = !view.dropping;
                                    move |_| {
                                        token.set(String::new());
                                        input(UsageSourcesInput::DropToken { drop });
                                    }
                                },
                                "{label}"
                            }
                        }
                    }
                }
                if let Some(error) = &view.error {
                    div { role: "alert", span { class: "ws-error", "{error}" } }
                }
                if let Some(test) = &view.test {
                    TestResult { view: test.clone() }
                }
            }
        }
    }
}
