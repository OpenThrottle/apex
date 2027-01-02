//! Pairing a phone and the paired devices (ADR-10): the settings screen's device section.
//!
//! The view holds no state: `SettingsView::pairing` says whether a code is on show, and the
//! buttons send intents. The code is drawn as a QR code (an SVG made by the `qrcode` crate) and
//! shown as text for pasting.

use dioxus::prelude::*;
use ot_app_core::domain::DevicePreset;
use ot_app_core::{Intent, PairingView, SettingsView, Tone};

use crate::common::{ActionButton, Banner, Pill, Segmented, date_time, send};
use crate::settings_rows::{
    Chevron, PlainRow, RowButton, RowButtonKind, SettingsSection, ValueRow,
};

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

/// "Connection" for an app that reaches its daemon over the network: Test connection, and what each
/// address did at each stage (resolve, connect, TLS, auth, API version).
#[component]
pub fn ConnectionTestSection(view: SettingsView) -> Element {
    let Some(test) = view.connection_test.clone() else {
        return rsx! {};
    };
    rsx! {
        SettingsSection { title: "Connection".to_owned(),
            if let Some(route) = &test.route {
                ValueRow {
                    id: "devices-route",
                    label: "Connected over".to_owned(),
                    value: route.clone(),
                    sub: false,
                }
            }
            PlainRow {
                id: "devices-test-connection",
                label: "Test connection".to_owned(),
                description: "Tries every address of your computer once and shows which stage fails: finding it, reaching it, its certificate, this device's access, or its version.".to_owned(),
                RowButton {
                    label: if test.busy { "Testing…".to_owned() } else { "Test connection".to_owned() },
                    kind: RowButtonKind::Primary,
                    enabled: !test.busy,
                    onclick: move |()| send(Intent::TestConnection),
                }
            }
            if let Some(summary) = &test.summary {
                div { class: "ws-note", role: "status",
                    Pill { label: summary.clone(), tone: test.tone }
                }
            }
            if !test.lines.is_empty() {
                div { class: "ws-note", "data-testid": "connection-stages",
                    for (index, line) in test.lines.iter().enumerate() {
                        div { key: "{index}", class: "ws-unit", white_space: "pre-wrap", {crate::os_words::words(&line)} }
                    }
                }
            }
        }
    }
}

/// "Ports": what this device forwards from the host, and a field to forward another port
/// (plan 01a2a1cb, R14).
#[component]
pub fn PortsSection(view: SettingsView) -> Element {
    let Some(ports) = view.forwards.clone() else {
        return rsx! {};
    };
    let mut draft = use_signal(String::new);
    let mut submit = move || {
        let port = draft.peek().clone();
        if !port.trim().is_empty() {
            send(Intent::ForwardPort {
                port,
                chat_id: None,
            });
            draft.set(String::new());
        }
    };
    let mut press = submit;
    rsx! {
        SettingsSection { title: "Ports".to_owned(),
            PlainRow {
                id: "ports-forward",
                label: "Forward a port…".to_owned(),
                description: format!(
                    "Reach a port of your computer at localhost on this device, from a browser or curl \
                     outside the app. {} {}",
                    ports.lifetime_note, ports.access_note,
                ),
                input {
                    class: "field",
                    r#type: "text",
                    inputmode: "numeric",
                    placeholder: "Port, such as 5173",
                    aria_label: "Port to forward",
                    value: "{draft}",
                    oninput: move |event| draft.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            submit();
                        }
                    },
                }
                RowButton {
                    label: if ports.busy { "Forwarding…".to_owned() } else { "Forward".to_owned() },
                    kind: RowButtonKind::Primary,
                    enabled: !ports.busy,
                    onclick: move |()| press(),
                }
            }
            if let Some(error) = &ports.error {
                div { class: "ws-note", role: "alert", "data-testid": "ports-error",
                    Pill { label: error.clone(), tone: Tone::Danger }
                }
            }
            for row in ports.rows.iter().cloned() {
                {
                    let url = row.url.clone();
                    let local = row.local_port;
                    rsx! {
                        PlainRow {
                            key: "{row.local_port}",
                            id: format!("port-{}", row.local_port),
                            label: row.url.clone(),
                            description: row.detail.clone(),
                            RowButton {
                                label: "Copy".to_owned(),
                                kind: RowButtonKind::Plain,
                                enabled: true,
                                onclick: move |()| send(Intent::CopyText {
                                    text: url.clone(),
                                    label: "Address".to_owned(),
                                }),
                            }
                            RowButton {
                                label: "Stop".to_owned(),
                                kind: RowButtonKind::Plain,
                                enabled: true,
                                onclick: move |()| send(Intent::StopForward { local_port: local }),
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "This computer": the name every device shows for this environment, and the star that pins it
/// to the top of this device's switcher (plan 01a2a1cb, R10).
#[component]
pub fn EnvironmentSection(view: SettingsView) -> Element {
    let Some(environment) = view.environment.clone() else {
        return rsx! {};
    };
    let favorite = environment.favorite;
    rsx! {
        SettingsSection { title: "This computer".to_owned(),
            PlainRow {
                id: "environment-name",
                label: "Name".to_owned(),
                description: format!(
                    "Shown on every device. Leave it empty to use {}.",
                    environment.host_name,
                ),
                NameField {
                    label: "Name of this computer".to_owned(),
                    value: environment.name.clone(),
                    enabled: environment.can_rename,
                    oncommit: move |name: String| send(Intent::RenameEnvironment { name }),
                }
            }
            PlainRow {
                id: "environment-favorite",
                label: "Favorite".to_owned(),
                description: "Pins this computer to the top of the list on this device.".to_owned(),
                RowButton {
                    label: if favorite { "Unpin".to_owned() } else { "Pin".to_owned() },
                    kind: RowButtonKind::Primary,
                    enabled: true,
                    onclick: move |()| send(Intent::ToggleFavoriteEnvironment),
                }
            }
        }
    }
}

/// A text box that sends its text when it loses focus or Return is pressed, and only if it changed.
#[component]
fn NameField(
    label: String,
    value: String,
    enabled: bool,
    oncommit: EventHandler<String>,
) -> Element {
    let mut draft = use_signal(|| value.clone());
    let mut base = use_signal(|| value.clone());
    use_effect(use_reactive!(|value| {
        draft.set(value.clone());
        base.set(value);
    }));
    let mut commit = move || {
        let text = draft.peek().clone();
        if text != *base.peek() {
            base.set(text.clone());
            oncommit.call(text);
        }
    };
    rsx! {
        input {
            r#type: "text",
            class: "field ws-input",
            value: "{draft}",
            aria_label: "{label}",
            spellcheck: false,
            autocomplete: "off",
            disabled: !enabled,
            oninput: move |event| draft.set(event.value()),
            onblur: move |_| commit(),
            onkeydown: move |event| {
                if event.key() == Key::Enter {
                    commit();
                }
            },
        }
    }
}

/// "Waiting for approval": a device that asked to be let in, with the code it shows. Approving
/// picks what it may do; the code on its screen must be the one here (plan 01a2a1cb, R4).
#[component]
pub fn AccessRequestsSection(view: SettingsView) -> Element {
    if view.access_requests.is_empty() {
        return rsx! {};
    }
    rsx! {
        SettingsSection { title: "Wants access".to_owned(),
            for request in view.access_requests.iter() {
                AccessRequestCard {
                    key: "{request.id}",
                    id: request.id.clone(),
                    name: request.name.clone(),
                    code: request.code.clone(),
                    fingerprint: request.fingerprint.clone(),
                }
            }
        }
    }
}

#[component]
fn AccessRequestCard(id: String, name: String, code: String, fingerprint: String) -> Element {
    let mut preset = use_signal(|| DevicePreset::Standard);
    let approve_id = id.clone();
    let deny_id = id.clone();
    rsx! {
        div { class: "ws-row ws-row-stack", "data-testid": "access-request",
            div { class: "ws-label", "{name} wants access" }
            div { class: "ws-desc",
                "Check that its screen shows the code "
                strong { "{code}" }
                " and a certificate starting {fingerprint}."
            }
            Segmented {
                label: format!("What {name} may do"),
                items: DevicePreset::ALL
                    .iter()
                    .map(|choice| (choice.label().to_owned(), *choice == preset()))
                    .collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(choice) = DevicePreset::ALL.get(index) {
                        preset.set(*choice);
                    }
                },
            }
            div { class: "ws-desc", "{preset().summary()}" }
            div { class: "ws-inline",
                RowButton {
                    label: "Approve".to_owned(),
                    kind: RowButtonKind::Primary,
                    enabled: true,
                    onclick: move |()| send(Intent::ApproveAccessRequest {
                        request_id: approve_id.clone(),
                        preset: preset(),
                    }),
                }
                RowButton {
                    label: "Deny".to_owned(),
                    enabled: true,
                    onclick: move |()| send(Intent::DenyAccessRequest { request_id: deny_id.clone() }),
                }
            }
        }
    }
}

/// "Other machines": the machines linked to the daemon this device is paired with, offered to it
/// as one list, all ticked. Accepting asks each for a token of the same access (plan 01a2a1cb, R3).
#[component]
pub fn MachineOffersSection(view: SettingsView) -> Element {
    if view.machine_offers.is_empty() {
        return rsx! {};
    }
    let ticked = view.machine_offers.iter().any(|offer| offer.selected);
    rsx! {
        SettingsSection { title: "Other machines".to_owned(),
            div { class: "ws-row ws-row-stack", "data-testid": "machine-offers",
                div { class: "ws-label", "Connect to the machines linked to this one" }
                div { class: "ws-desc",
                    "Each machine gives this device its own token, with the same access this device has here."
                }
                for offer in view.machine_offers.iter() {
                    {
                        let name = offer.name.clone();
                        rsx! {
                            label { key: "{offer.name}", class: "ws-inline", "data-testid": "machine-offer",
                                input {
                                    r#type: "checkbox",
                                    checked: offer.selected,
                                    onchange: move |_| send(Intent::ToggleMachineOffer { name: name.clone() }),
                                }
                                span { "{offer.name}" }
                                span { class: "ws-desc", {crate::os_words::words(&offer.route)} }
                            }
                        }
                    }
                }
                div { class: "ws-inline",
                    RowButton {
                        label: "Connect".to_owned(),
                        kind: RowButtonKind::Primary,
                        enabled: ticked && !view.pairing_busy,
                        onclick: move |()| send(Intent::AcceptMachineOffers),
                    }
                    RowButton {
                        label: "Not now".to_owned(),
                        enabled: !view.pairing_busy,
                        onclick: move |()| send(Intent::DeclineMachineOffers),
                    }
                }
            }
        }
    }
}

/// "Paired devices": each device as a row with Revoke, then "Pair a phone" (or the code on show).
#[component]
pub fn DevicesSection(view: SettingsView) -> Element {
    rsx! {
        SettingsSection { title: "Paired devices".to_owned(),
            if let Some(error) = &view.devices_error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", {crate::os_words::words(&error)} }
                }
            }
            if let Some(notice) = &view.devices_notice {
                div { class: "ws-note", role: "status", {crate::os_words::words(&notice)} }
            }
            if view.devices.is_empty() {
                div { class: "ws-note", {crate::os_words::words(&view.devices_empty_message)} }
            }
            for device in view.devices.iter() {
                {
                    let id = device.id.clone();
                    rsx! {
                        PlainRow {
                            key: "{device.id}",
                            id: format!("device-{}", device.id),
                            label: "Device".to_owned(),
                            description: match device.last_seen_ms {
                                Some(ms) => format!("Last seen {}", date_time(ms)),
                                None => "Never connected".to_owned(),
                            },
                            NameField {
                                label: format!("Name of {}", device.name),
                                value: device.name.clone(),
                                enabled: device.can_rename,
                                oncommit: {
                                    let id = device.id.clone();
                                    move |name: String| send(Intent::RenameDevice { device_id: id.clone(), name })
                                },
                            }
                            DeviceAccessSelect {
                                id: device.id.clone(),
                                name: device.name.clone(),
                                access: device.access.clone(),
                                preset: device.preset,
                                enabled: device.can_set_access,
                            }
                            if device.can_revoke {
                                button {
                                    r#type: "button",
                                    class: "btn",
                                    "data-slot": "button",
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
                    id: "devices-pair-access",
                    label: "New device access".to_owned(),
                    description: view.pairing_access.summary().to_owned(),
                    Segmented {
                        label: "New device access".to_owned(),
                        items: DevicePreset::ALL
                            .iter()
                            .map(|preset| (preset.label().to_owned(), *preset == view.pairing_access))
                            .collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(preset) = DevicePreset::ALL.get(index) {
                                send(Intent::SetPairingAccess { preset: *preset });
                            }
                        },
                    }
                }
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

/// What a paired device may do, changed in place: its preset, or "Custom (…)" for a combination
/// no preset names (set from the API or the CLI).
#[component]
fn DeviceAccessSelect(
    id: String,
    name: String,
    access: String,
    preset: Option<DevicePreset>,
    enabled: bool,
) -> Element {
    let title = preset.map_or_else(String::new, |p| p.summary().to_owned());
    rsx! {
        span { class: "ws-select compact", title: "{title}",
            select {
                aria_label: "Access for {name}",
                disabled: !enabled,
                onchange: move |event| {
                    let chosen = DevicePreset::ALL
                        .iter()
                        .find(|preset| preset_id(**preset) == event.value());
                    if let Some(preset) = chosen {
                        send(Intent::SetDeviceAccess { device_id: id.clone(), preset: *preset });
                    }
                },
                if preset.is_none() {
                    option { value: "custom", selected: true, disabled: true, "{access}" }
                }
                for option in DevicePreset::ALL {
                    option {
                        key: "{preset_id(option)}",
                        value: "{preset_id(option)}",
                        selected: preset == Some(option),
                        "{option.label()}"
                    }
                }
            }
            Chevron { down: true }
        }
    }
}

fn preset_id(preset: DevicePreset) -> &'static str {
    match preset {
        DevicePreset::ReadOnly => "read-only",
        DevicePreset::Standard => "standard",
        DevicePreset::Full => "full",
    }
}

#[component]
pub(crate) fn PairingCode(pairing: PairingView) -> Element {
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
                    "data-slot": "button",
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
