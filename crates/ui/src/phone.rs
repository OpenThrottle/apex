//! Phone access (ADR-10, ADR-15): the switch that lets phones reach the daemon and the addresses
//! it uses, as settings rows above pairing.
//!
//! The view holds no state of its own beyond what is typed in the two address fields: the switch
//! and the buttons follow `PhoneAccessView` and send intents.

use dioxus::prelude::*;
use ot_app_core::{Intent, PhoneAccessView, Tone};

use crate::common::{Pill, send};
use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SettingsSection, ValueRow};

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
        SettingsSection { title: "Phone access".to_owned(),
            PlainRow {
                id: "phone-access",
                label: "Let phones reach this Mac".to_owned(),
                description: view.explanation.clone(),
                div { class: "ws-inline",
                    span { class: "ws-unit", "{view.status}" }
                    Pill {
                        label: if enabled { "On".to_owned() } else { "Off".to_owned() },
                        tone: if enabled { status_tone } else { Tone::Neutral },
                    }
                    RowButton {
                        label: if view.busy {
                            "Working…".to_owned()
                        } else if enabled {
                            "Turn off".to_owned()
                        } else {
                            "Turn on".to_owned()
                        },
                        kind: if enabled { RowButtonKind::Plain } else { RowButtonKind::Primary },
                        enabled: view.can_change,
                        reason: view.change_disabled_reason.clone(),
                        onclick: move |()| send(Intent::SetPhoneAccess { enabled: !enabled }),
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", "{error}" }
                }
            }
            if let Some(notice) = &view.notice {
                div { class: "ws-note", role: "status", "{notice}" }
            }
            if !view.addresses.is_empty() {
                ValueRow {
                    id: "phone-addresses",
                    label: "A pairing code points at".to_owned(),
                    value: view.addresses.join(", "),
                    sub: true,
                }
                if let Some(fingerprint) = &view.fingerprint {
                    ValueRow {
                        id: "phone-certificate",
                        label: "Certificate".to_owned(),
                        value: fingerprint.clone(),
                        sub: true,
                    }
                }
            }
        }
        SettingsSection {
            title: "Addresses".to_owned(),
            action: rsx! {
                RowButton {
                    label: "Save addresses".to_owned(),
                    enabled: view.can_change,
                    reason: view.change_disabled_reason.clone(),
                    onclick: move |()| {
                        send(Intent::SetPhoneAddresses {
                            bind: bind().unwrap_or_else(|| saved_bind.clone()),
                            advertise: advertise().unwrap_or_else(|| saved_advertise.clone()),
                        });
                        bind.set(None);
                        advertise.set(None);
                    },
                }
            },
            PlainRow {
                id: "phone-bind",
                label: "Listen on".to_owned(),
                description: "The host and port this Mac listens on for phones.".to_owned(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    aria_labelledby: "phone-bind-title",
                    aria_describedby: "phone-bind-desc",
                    value: "{shown_bind}",
                    disabled: !view.can_change,
                    placeholder: "0.0.0.0:7420",
                    spellcheck: false,
                    oninput: move |event| bind.set(Some(event.value())),
                }
            }
            PlainRow {
                id: "phone-advertise",
                label: "Tell phones to use".to_owned(),
                description: "Comma-separated host:port addresses; empty for automatic.".to_owned(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    aria_labelledby: "phone-advertise-title",
                    aria_describedby: "phone-advertise-desc",
                    value: "{shown_advertise}",
                    disabled: !view.can_change,
                    placeholder: "192.168.1.20:7420, my-mac.tailnet.ts.net:7420",
                    spellcheck: false,
                    oninput: move |event| advertise.set(Some(event.value())),
                }
            }
        }
    }
}
