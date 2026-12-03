//! Phone access (ADR-10, ADR-15): the switch that lets phones reach the daemon, above pairing.
//!
//! The view holds no state of its own beyond what is typed in the two address fields: the switch
//! and the buttons follow `PhoneAccessView` and send intents.

use dioxus::prelude::*;
use ot_app_core::{Intent, PhoneAccessView, Tone};

use crate::common::{ActionButton, Banner, Field, Pill, send};
use crate::settings_rows::SettingsSection;

#[component]
pub fn PhoneAccessSection(view: PhoneAccessView) -> Element {
    // What is typed and not saved yet; `None` shows what the daemon has.
    let mut bind = use_signal(|| None::<String>);
    let mut advertise = use_signal(|| None::<String>);
    let shown_bind = bind().unwrap_or_else(|| view.bind.clone());
    let shown_advertise = advertise().unwrap_or_else(|| view.advertise.clone());
    let (saved_bind, saved_advertise) = (view.bind.clone(), view.advertise.clone());
    let enabled = view.enabled;
    let status_tone = view.tone;
    rsx! {
        SettingsSection { title: "Phone access".to_owned(), padded: true,
            div { class: "title-row",
                Pill {
                    label: if enabled { "On".to_owned() } else { "Off".to_owned() },
                    tone: if enabled { status_tone } else { Tone::Neutral },
                }
                span { class: "muted", "{view.status}" }
            }
            p { class: "para", "{view.explanation}" }
            div { class: "actions",
                ActionButton {
                    label: if view.busy {
                        "Working…".to_owned()
                    } else if enabled {
                        "Turn off phone access".to_owned()
                    } else {
                        "Turn on phone access".to_owned()
                    },
                    enabled: view.can_change,
                    reason: view.change_disabled_reason.clone(),
                    primary: !enabled,
                    onclick: move |()| send(Intent::SetPhoneAccess { enabled: !enabled }),
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(notice) = &view.notice {
                Banner { text: notice.clone(), tone: Tone::Success }
            }
            if !view.addresses.is_empty() {
                div { class: "fields",
                    Field { label: "A pairing code points at", value: view.addresses.join(", ") }
                    if let Some(fingerprint) = &view.fingerprint {
                        Field { label: "Certificate", value: fingerprint.clone() }
                    }
                }
            }
            div { class: "fields",
                label { class: "field",
                    div { class: "field-label", "Listen on (host:port)" }
                    input {
                        class: "field",
                        value: "{shown_bind}",
                        disabled: !view.can_change,
                        placeholder: "0.0.0.0:7420",
                        oninput: move |event| bind.set(Some(event.value())),
                    }
                }
                label { class: "field",
                    div { class: "field-label", "Tell phones to use (comma-separated; empty for automatic)" }
                    input {
                        class: "field",
                        value: "{shown_advertise}",
                        disabled: !view.can_change,
                        placeholder: "192.168.1.20:7420, my-mac.tailnet.ts.net:7420",
                        oninput: move |event| advertise.set(Some(event.value())),
                    }
                }
            }
            div { class: "actions",
                ActionButton {
                    label: "Save addresses".to_owned(),
                    enabled: view.can_change,
                    reason: view.change_disabled_reason.clone(),
                    primary: false,
                    onclick: move |()| {
                        send(Intent::SetPhoneAddresses {
                            bind: bind().unwrap_or_else(|| saved_bind.clone()),
                            advertise: advertise().unwrap_or_else(|| saved_advertise.clone()),
                        });
                        bind.set(None);
                        advertise.set(None);
                    },
                }
            }
        }
    }
}
