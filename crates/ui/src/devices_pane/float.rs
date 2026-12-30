//! A device outside the pane: floating over the chat in the box of the agent's browser tab
//! ([`FloatingBox`]), and the button above a phone's composer that opens the pane.

use dioxus::prelude::*;
use ot_app_core::devices_pane::{
    DeviceButtonView, DeviceFloatInput, DevicesPaneInput, DevicesPaneView,
};

use super::{DeviceArea, ICON_DEVICE, Toolbar, pane_input};
use crate::agent_preview::{FloatingBox, FloatingButtons, ICON_HAND_BACK, ICON_PANE, ICON_TAKE};
use crate::common::Icon;

const ICON_OPEN: &str = "M9 6l6 6-6 6";

/// Draws nothing: says when thread `chat_id` is on screen, so that a device its agent opens shows.
#[component]
pub(crate) fn DevicesWatch(chat_id: String) -> Element {
    let mut pane = use_hook(|| CopyValue::new(pane_input(chat_id)));
    let say = move |input| DevicesPaneInput::Float { input };
    use_hook(|| pane.write()(say(DeviceFloatInput::Watch)));
    use_drop(move || pane.write()(say(DeviceFloatInput::Unwatch)));
    rsx! {}
}

/// The device floating over thread `chat_id`'s conversation. Draw it inside `.thread-area`.
#[component]
pub(crate) fn FloatingDevice(view: DevicesPaneView, chat_id: String) -> Element {
    let pane = use_callback(pane_input(chat_id.clone()));
    let float = use_callback(move |input| pane.call(DevicesPaneInput::Float { input }));
    let Some(device) = view.floating.clone() else {
        return rsx! {};
    };
    let collapsed = device.collapsed;
    let held = view.agent.as_ref().is_some_and(|agent| agent.held);
    rsx! {
        FloatingBox {
            label: "{device.title}",
            class: if device.landscape { "device landscape" } else { "device" },
            corner: device.corner,
            collapsed,
            on_move: move |corner| float.call(DeviceFloatInput::MoveTo { corner }),
            div { class: "ap-head", title: "{device.title}",
                if view.agent.is_some() {
                    span { class: "ap-live", aria_hidden: "true" }
                }
                div { class: "ap-titles",
                    span { class: "ap-title", "{device.title}" }
                    span { class: "ap-host", role: "status", "{device.detail}" }
                }
                FloatingButtons {
                    collapsed,
                    close_tip: "Take it off the chat. The device keeps running.",
                    on_toggle: move |()| float.call(DeviceFloatInput::ToggleCollapsed),
                    on_close: move |()| float.call(DeviceFloatInput::Close),
                }
            }
            if !collapsed {
                if let Some(error) = &view.error {
                    div { class: "ap-notice", role: "alert", "{error}" }
                }
                if device.devices.len() > 1 {
                    select {
                        class: "ap-picker",
                        aria_label: "Device",
                        onchange: move |event| {
                            float.call(DeviceFloatInput::Select { device_id: event.value() });
                        },
                        for choice in device.devices.clone() {
                            option { key: "{choice.id}", value: "{choice.id}", selected: choice.selected, "{choice.title}" }
                        }
                    }
                }
                div { class: "ap-device",
                    DeviceArea { view: view.clone(), chat_id: chat_id.clone(), floats: true }
                }
                if !device.tools.is_empty() {
                    Toolbar { tools: device.tools.clone(), pane }
                }
                div { class: "ap-actions",
                    if let Some(agent) = view.agent.clone() {
                        button {
                            class: if held { "btn primary ap-control" } else { "btn ap-control" },
                            "data-slot": "button",
                            "data-tip": "{agent.message}",
                            onclick: move |_| {
                                pane.call(if held {
                                    DevicesPaneInput::HandBack
                                } else {
                                    DevicesPaneInput::TakeControl
                                });
                            },
                            Icon { d: if held { ICON_HAND_BACK } else { ICON_TAKE } }
                            "{agent.action_label}"
                        }
                    }
                    button {
                        class: "btn ap-dock",
                        "data-slot": "button",
                        "data-tip": "Open in Devices pane",
                        onclick: move |_| float.call(DeviceFloatInput::Dock),
                        Icon { d: ICON_PANE }
                        "Open in pane"
                    }
                }
            }
        }
    }
}

/// The button above the composer of a narrow window, while the thread has a device open.
#[component]
pub(crate) fn DeviceButton(view: DeviceButtonView, chat_id: String) -> Element {
    let pane = use_callback(pane_input(chat_id));
    rsx! {
        button {
            r#type: "button",
            class: "device-button",
            aria_label: "Show {view.label}. {view.detail}",
            onclick: move |_| pane.call(DevicesPaneInput::Float { input: DeviceFloatInput::OpenPane }),
            Icon { d: ICON_DEVICE }
            span { class: "device-button-name", "{view.label}" }
            if view.live {
                span { class: "ap-live", aria_hidden: "true" }
            }
            span { class: "device-button-detail", "{view.detail}" }
            Icon { d: ICON_OPEN }
        }
    }
}
