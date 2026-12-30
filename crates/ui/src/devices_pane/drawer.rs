//! The Tools drawer of a thread's Devices pane (plan 01a2a1bd): the app in front and its accessibility
//! tree, and the device's settings. app-core's `DeviceDrawerView` decides every word and what is
//! disabled.

use dioxus::prelude::*;
use ot_app_core::Tone;
use ot_app_core::devices_pane::{
    DeviceControlView, DeviceDrawerInput, DeviceDrawerView, DeviceInspectView, DeviceLocationView,
    DevicePermissionsView, DevicePushView, DevicesPaneInput, HostDeviceAccess,
};

use crate::common::tone;

const ACCESS: [(HostDeviceAccess, &str, &str); 3] = [
    (HostDeviceAccess::Grant, "grant", "Grant"),
    (HostDeviceAccess::Revoke, "revoke", "Revoke"),
    (HostDeviceAccess::Reset, "reset", "Reset"),
];

#[component]
pub(super) fn Drawer(view: DeviceDrawerView, pane: Callback<DevicesPaneInput>) -> Element {
    let drawer = use_callback(move |input| pane.call(DevicesPaneInput::Drawer { input }));
    rsx! {
        aside { class: "dp-drawer", aria_label: "Device tools",
            if let Some(message) = view.message.clone() {
                div { class: "caption", role: "status", "{message}" }
                if view.can_reload {
                    div { class: "dp-actions",
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| drawer.call(DeviceDrawerInput::Reload),
                            "Try again"
                        }
                    }
                }
            } else {
                section { class: "dp-section", aria_label: "App in front",
                    h3 { "App in front" }
                    div { class: "dp-control-row",
                        span { class: "dp-app", {view.app.as_deref().unwrap_or("None")} }
                        button {
                            class: "btn dp-reload",
                            "data-slot": "button",
                            disabled: !view.can_reload,
                            "data-tip": "Ask the device again how it stands",
                            onclick: move |_| drawer.call(DeviceDrawerInput::Reload),
                            "Refresh"
                        }
                    }
                    Inspect { view: view.inspect.clone(), drawer }
                }
                for group in view.groups.clone() {
                    section { key: "{group.label}", class: "dp-section", aria_label: "{group.label}",
                        h3 { "{group.label}" }
                        for control in group.controls {
                            Control { key: "{control.name}", view: control, drawer }
                        }
                    }
                }
                if let Some(location) = view.location.clone() {
                    Location { view: location, drawer }
                }
                if let Some(permissions) = view.permissions.clone() {
                    Permissions { view: permissions, drawer }
                }
                if let Some(push) = view.push.clone() {
                    Push { view: push, drawer }
                }
            }
            // In sight wherever the drawer is scrolled to.
            div { class: "dp-said",
                if let Some(error) = view.error.clone() {
                    div { class: "banner bp-banner {tone(Tone::Danger)}", role: "alert",
                        span { class: "bp-banner-text", "{error}" }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| drawer.call(DeviceDrawerInput::DismissError),
                            "Dismiss"
                        }
                    }
                }
                div { role: "status",
                    if let Some(done) = &view.done {
                        div { class: "dp-done", "{done}" }
                    }
                }
            }
        }
    }
}

/// Inspect app and its tree. Pointing at a row, or reaching it with the keyboard, outlines it.
#[component]
fn Inspect(view: DeviceInspectView, drawer: Callback<DeviceDrawerInput>) -> Element {
    let point = move |index: Option<u32>| drawer.call(DeviceDrawerInput::Hover { index });
    rsx! {
        div { class: "dp-actions",
            button {
                class: "btn dp-inspect",
                "data-slot": "button",
                disabled: !view.enabled,
                onclick: move |_| drawer.call(DeviceDrawerInput::Inspect),
                "{view.action_label}"
            }
        }
        div { class: "caption", "{view.note}" }
        if !view.elements.is_empty() {
            div { class: "dp-tree", role: "group", aria_label: "Accessibility tree",
                for (index, element) in (0_u32..).zip(view.elements.iter()) {
                    button {
                        key: "{index}",
                        class: if element.selected { "dp-element selected" } else { "dp-element" },
                        style: "--depth:{element.depth}",
                        title: "{element.role}, {element.frame}",
                        aria_pressed: "{element.selected}",
                        onmouseenter: move |_| point(Some(index)),
                        onmouseleave: move |_| point(None),
                        onfocus: move |_| point(Some(index)),
                        onblur: move |_| point(None),
                        onclick: move |_| drawer.call(DeviceDrawerInput::Select { index }),
                        span { class: "dp-element-role", "{element.role}" }
                        span { class: "dp-element-label", "{element.label}" }
                    }
                }
            }
        }
    }
}

/// A switch, or a list of values.
#[component]
fn Control(view: DeviceControlView, drawer: Callback<DeviceDrawerInput>) -> Element {
    let setting = view.setting;
    rsx! {
        div {
            class: if view.enabled { "dp-control" } else { "dp-control off" },
            "data-control": "{view.name}",
            div { class: "dp-control-row",
                span { "{view.label}" }
                if view.options.is_empty() {
                    input {
                        r#type: "checkbox",
                        class: "ws-switch",
                        role: "switch",
                        aria_label: "{view.label}",
                        checked: view.on,
                        disabled: !view.enabled,
                        onchange: move |event| {
                            drawer.call(DeviceDrawerInput::Switch { setting, on: event.checked() });
                        },
                    }
                } else {
                    select {
                        class: "select",
                        aria_label: "{view.label}",
                        disabled: !view.enabled,
                        onchange: move |event| {
                            drawer.call(DeviceDrawerInput::Choose { setting, choice: event.value() });
                        },
                        for option in view.options.iter() {
                            option {
                                key: "{option.id}",
                                value: "{option.id}",
                                selected: option.selected,
                                "{option.label}"
                            }
                        }
                    }
                }
            }
            if let Some(note) = &view.note {
                div { class: "caption", "{note}" }
            }
        }
    }
}

#[component]
fn Location(view: DeviceLocationView, drawer: Callback<DeviceDrawerInput>) -> Element {
    rsx! {
        section { class: "dp-section dp-location", aria_label: "Mock location",
            h3 { "Mock location" }
            div { class: "dp-place",
                label {
                    span { class: "field-label", "Latitude" }
                    input {
                        class: "field",
                        r#type: "text",
                        inputmode: "decimal",
                        placeholder: "37.3349",
                        value: "{view.latitude}",
                        disabled: !view.enabled,
                        oninput: move |event| {
                            drawer.call(DeviceDrawerInput::EditLatitude { text: event.value() });
                        },
                    }
                }
                label {
                    span { class: "field-label", "Longitude" }
                    input {
                        class: "field",
                        r#type: "text",
                        inputmode: "decimal",
                        placeholder: "-122.0090",
                        value: "{view.longitude}",
                        disabled: !view.enabled,
                        oninput: move |event| {
                            drawer.call(DeviceDrawerInput::EditLongitude { text: event.value() });
                        },
                    }
                }
            }
            if let Some(note) = &view.note {
                div { class: "caption", "{note}" }
            }
            div { class: "dp-actions",
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: !view.can_set,
                    onclick: move |_| drawer.call(DeviceDrawerInput::SetLocation),
                    "Set location"
                }
                if view.can_clear {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| drawer.call(DeviceDrawerInput::ClearLocation),
                        "Clear"
                    }
                }
            }
            div { class: "dp-actions", role: "group", aria_label: "Places",
                for (index, place) in (0_u32..).zip(view.places.iter()) {
                    button {
                        key: "{place}",
                        class: "btn dp-preset",
                        "data-slot": "button",
                        disabled: !view.enabled,
                        onclick: move |_| drawer.call(DeviceDrawerInput::PickPlace { index }),
                        "{place}"
                    }
                }
            }
        }
    }
}

#[component]
fn Permissions(view: DevicePermissionsView, drawer: Callback<DeviceDrawerInput>) -> Element {
    rsx! {
        section { class: "dp-section", aria_label: "App permissions",
            h3 { "App permissions" }
            if let Some(note) = &view.note {
                div { class: "caption", "{note}" }
            }
            for row in view.rows.clone() {
                div {
                    key: "{row.id}",
                    class: if row.enabled { "dp-control dp-permission" } else { "dp-control dp-permission off" },
                    div { class: "dp-control-row",
                        span { title: "{row.id}", "{row.label}" }
                        if let Some(state) = &row.state_label {
                            span { class: "caption", "{state}" }
                        }
                    }
                    div { class: "seg-group", role: "group", aria_label: "{row.label}",
                        for (access, name, label) in ACCESS {
                            button {
                                key: "{name}",
                                "data-access": name,
                                disabled: !row.enabled,
                                onclick: {
                                    let id = row.id.clone();
                                    move |_| {
                                        drawer.call(DeviceDrawerInput::Permission { id: id.clone(), access });
                                    }
                                },
                                "{label}"
                            }
                        }
                    }
                    if let Some(note) = &row.note {
                        div { class: "caption", "{note}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Push(view: DevicePushView, drawer: Callback<DeviceDrawerInput>) -> Element {
    rsx! {
        section { class: "dp-section dp-push", aria_label: "Test push",
            h3 { "Test push" }
            if let Some(note) = &view.note {
                div { class: "caption", "{note}" }
            }
            textarea {
                class: "field code",
                aria_label: "Payload",
                rows: "10",
                spellcheck: "false",
                autocapitalize: "off",
                value: "{view.payload}",
                disabled: !view.enabled,
                oninput: move |event| drawer.call(DeviceDrawerInput::EditPayload { text: event.value() }),
            }
            div { class: "dp-actions",
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: !view.enabled,
                    onclick: move |_| drawer.call(DeviceDrawerInput::SendPush),
                    "Send push"
                }
            }
        }
    }
}
