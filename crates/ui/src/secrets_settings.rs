//! Settings › Secrets (plan 01a2c5bb): whether 1Password references can be read, how `otd` signs in
//! to 1Password, and the credentials that are a reference. app-core's view
//! (`ot_app_core::secrets_settings`) decides every word.

use dioxus::prelude::*;
use ot_app_core::secrets_settings::{
    SecretsInput, SecretsSettingsView, SecretsTextView, SecretsTokenView,
};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, Segmented, send};
use crate::credential::SavedReference;
use crate::settings_rows::{PillRow, PlainRow, RowButton, RowButtonKind, SettingsSection};

fn secrets(input: SecretsInput) {
    send(Intent::Secrets { input });
}

#[component]
pub(crate) fn SecretsPage(view: SecretsSettingsView) -> Element {
    let modes = view.modes.clone();
    let reason = view.disabled_reason.clone();
    rsx! {
        p { class: "para", "{view.explanation}" }
        if let Some(reason) = &reason {
            Banner { text: reason.clone(), tone: Tone::Neutral }
        }
        if let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        SettingsSection {
            title: view.status_heading.clone(),
            action: rsx! {
                RowButton {
                    label: view.refresh_label.clone(),
                    enabled: view.can_refresh,
                    reason: reason.clone(),
                    onclick: |()| secrets(SecretsInput::Refresh),
                }
            },
            for row in view.status.iter() {
                PillRow {
                    key: "{row.id}",
                    id: "secrets-{row.id}",
                    label: row.label.clone(),
                    description: row.description.clone(),
                    pill: row.status_label.clone(),
                    tone: row.status_tone,
                }
            }
            div { class: "ws-note", "{view.refresh_description}" }
        }
        SettingsSection { title: view.sign_in_heading.clone(),
            if let Some(note) = &view.environment_note {
                div { class: "ws-note", role: "status", "{note}" }
            }
            div { class: "ws-row", "data-row": "secrets-mode",
                div { class: "ws-row-text",
                    Segmented {
                        label: view.sign_in_heading.clone(),
                        items: view.modes.iter().map(|m| (m.label.clone(), m.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(mode) = modes.get(index) {
                                secrets(SecretsInput::ModeChosen { id: mode.id.clone() });
                            }
                        },
                    }
                    div { class: "ws-row-desc", "{view.mode_description}" }
                }
            }
            if let Some(account) = &view.account {
                TextField {
                    id: "secrets-account",
                    view: account.clone(),
                    enabled: view.can_edit,
                    oncommit: |text| secrets(SecretsInput::AccountCommitted { text }),
                }
            }
            if let Some(host) = &view.host {
                TextField {
                    id: "secrets-host",
                    view: host.clone(),
                    enabled: view.can_edit,
                    oncommit: |text| secrets(SecretsInput::HostCommitted { text }),
                }
            }
            if let Some(token) = &view.token {
                // One box per way to sign in, so what is typed for one is never saved for another.
                for mode in view.modes.iter().filter(|mode| mode.selected) {
                    TokenField { key: "{mode.id}", view: token.clone(), enabled: view.can_edit }
                }
            }
        }
        SettingsSection { title: view.uses_heading.clone(),
            if let Some(empty) = &view.uses_empty {
                div { class: "ws-note", role: "status", "{empty}" }
            }
            for (index, used) in view.uses.iter().enumerate() {
                PlainRow {
                    key: "{index}",
                    id: "secrets-use-{index}",
                    label: used.label.clone(),
                    description: used.place.clone(),
                    SavedReference {
                        reference: used.reference.clone(),
                        field: used.field.clone(),
                        disabled: !view.can_edit,
                    }
                }
            }
        }
    }
}

/// A text box that is saved when it is left or Return is pressed.
#[component]
fn TextField(
    id: String,
    view: SecretsTextView,
    enabled: bool,
    oncommit: EventHandler<String>,
) -> Element {
    rsx! {
        PlainRow { id: id.clone(), label: view.label.clone(), description: view.description.clone(),
            input {
                r#type: "text",
                class: "field ws-input",
                value: "{view.value}",
                placeholder: "{view.placeholder}",
                disabled: !enabled,
                aria_labelledby: "{id}-title",
                aria_describedby: "{id}-desc",
                spellcheck: false,
                autocomplete: "off",
                autocapitalize: "off",
                onchange: move |event| oncommit.call(event.value()),
            }
        }
    }
}

/// The 1Password token, which cannot itself be a reference. It is submitted and forgotten here.
#[component]
fn TokenField(view: SecretsTokenView, enabled: bool) -> Element {
    let mut draft = use_signal(String::new);
    rsx! {
        PlainRow {
            id: "secrets-token",
            label: view.label.clone(),
            description: view.description.clone(),
            div { class: "ws-inline",
                input {
                    r#type: "password",
                    class: "field ws-input",
                    value: "{draft}",
                    placeholder: "{view.placeholder}",
                    disabled: !enabled,
                    aria_labelledby: "secrets-token-title",
                    aria_describedby: "secrets-token-desc",
                    autocomplete: "off",
                    oninput: move |event| draft.set(event.value()),
                }
                RowButton {
                    label: view.save_label.clone(),
                    enabled: enabled && !draft().trim().is_empty(),
                    onclick: move |()| {
                        secrets(SecretsInput::TokenSubmitted { token: draft.peek().clone() });
                        draft.set(String::new());
                    },
                }
                if view.can_clear {
                    RowButton {
                        label: view.clear_label.clone(),
                        kind: RowButtonKind::Danger,
                        onclick: |()| secrets(SecretsInput::TokenCleared),
                    }
                }
            }
        }
    }
}
