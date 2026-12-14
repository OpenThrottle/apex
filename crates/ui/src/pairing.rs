//! Pairing a phone and the paired devices (ADR-10): the settings screen's device section.
//!
//! The view holds no state: `SettingsView::pairing` says whether a code is on show, and the
//! buttons send intents. The code is drawn as a QR code (an SVG made by the `qrcode` crate) and
//! shown as text for pasting.

use dioxus::prelude::*;
use ot_app_core::{Intent, PairingView, SettingsView, Tone};

use crate::common::{ActionButton, Banner, date_time, send};
use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SettingsSection};

/// `text` as an SVG QR code on a white tile, or `None` if it is too long to encode.
pub(crate) fn qr_svg(text: &str) -> Option<String> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color>()
            .min_dimensions(220, 220)
            .quiet_zone(true)
            .dark_color(qrcode::render::svg::Color("#000000"))
            .light_color(qrcode::render::svg::Color("#ffffff"))
            .build(),
    )
}

/// "Paired devices": each device as a row with Revoke, then "Pair a phone" (or the code on show).
#[component]
pub fn DevicesSection(view: SettingsView) -> Element {
    rsx! {
        SettingsSection { title: "Paired devices".to_owned(),
            if let Some(error) = &view.devices_error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", "{error}" }
                }
            }
            if let Some(notice) = &view.devices_notice {
                div { class: "ws-note", role: "status", "{notice}" }
            }
            if view.devices.is_empty() {
                div { class: "ws-note", "{view.devices_empty_message}" }
            }
            for device in view.devices.iter() {
                {
                    let id = device.id.clone();
                    rsx! {
                        PlainRow {
                            key: "{device.id}",
                            id: format!("device-{}", device.id),
                            label: device.name.clone(),
                            description: match device.last_seen_ms {
                                Some(ms) => format!("Last seen {}", date_time(ms)),
                                None => "Never connected".to_owned(),
                            },
                            if device.can_revoke {
                                button {
                                    r#type: "button",
                                    class: "btn",
                                    "data-tip": "Disconnect this device and make it pair again",
                                    onclick: move |_| send(Intent::RevokeDevice { device_id: id.clone() }),
                                    "Revoke"
                                }
                            }
                        }
                    }
                }
            }
            if let Some(pairing) = &view.pairing {
                div { class: "ws-row ws-row-stack",
                    PairingCode { pairing: pairing.clone() }
                }
            } else {
                PlainRow {
                    id: "devices-pair",
                    label: "Pair a phone".to_owned(),
                    description: if view.pair_needs_phone_access {
                        "A phone can pair only while phone access is on: it is what lets a phone reach this Mac.".to_owned()
                    } else {
                        "Shows a one-time code to scan with the OpenThrottle app on your phone.".to_owned()
                    },
                    div { class: "ws-inline",
                        if view.pair_needs_phone_access {
                            RowButton {
                                label: "Turn on phone access".to_owned(),
                                enabled: view.phone_access.as_ref().is_some_and(|p| p.can_change),
                                reason: view.phone_access.as_ref().and_then(|p| p.change_disabled_reason.clone()),
                                onclick: move |()| send(Intent::SetPhoneAccess { enabled: true }),
                            }
                        }
                        RowButton {
                            label: if view.pairing_busy { "Pairing…".to_owned() } else { "Pair a phone".to_owned() },
                            kind: RowButtonKind::Primary,
                            enabled: view.can_pair,
                            reason: view.pair_disabled_reason.clone(),
                            onclick: move |()| send(Intent::StartPairing),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn PairingCode(pairing: PairingView) -> Element {
    let svg = qr_svg(&pairing.payload);
    rsx! {
        div { class: "pairing",
            p { class: "para",
                "Scan this with the OpenThrottle app on your phone, or paste the code below."
            }
            if let Some(svg) = svg {
                div { class: "qr", role: "img", aria_label: "Pairing QR code", dangerous_inner_html: "{svg}" }
            } else {
                Banner { text: "This code is too long for a QR code: paste it instead.".to_owned(), tone: Tone::Warning }
            }
            textarea { class: "field code", readonly: true, rows: "3", "{pairing.payload}" }
            div { class: "fields",
                super::common::Field { label: "Reach it at", value: pairing.addresses.join(", ") }
                super::common::Field { label: "Certificate", value: pairing.fingerprint.clone() }
                super::common::Field { label: "Works once, until", value: date_time(pairing.expires_at_ms) }
            }
            div { class: "caption", "The phone must be on this network or on Tailscale." }
            div { class: "actions",
                button {
                    class: "btn",
                    r#type: "button",
                    onclick: {
                        let payload = pairing.payload.clone();
                        move |_| super::common::copy(&payload, "pairing code")
                    },
                    "Copy code"
                }
                ActionButton {
                    label: "Done".to_owned(),
                    enabled: true,
                    reason: None,
                    primary: false,
                    onclick: move |()| send(Intent::DismissPairing),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_code_fits_in_a_qr_code() {
        let code = format!(
            "ot-pair://{}/{}?addr=192.168.1.5:7420&addr=100.64.0.7:7420",
            "ab".repeat(32),
            "cd".repeat(32)
        );
        let svg = qr_svg(&code).expect("a code of this length encodes");
        assert!(svg.contains("<svg"), "{svg}");
        assert!(svg.contains("#ffffff"));
    }

    #[test]
    fn something_too_long_is_refused_rather_than_drawn_wrong() {
        assert!(qr_svg(&"x".repeat(10_000)).is_none());
    }
}
