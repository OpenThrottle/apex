//! Settings › Devices (plan 01a2a1bd): each kind of device with whether its tools were found, the
//! machines used over SSH, the Agents can use devices switch, and how to connect an Android device. app-core's view
//! (`ot_app_core::devices_settings`) decides every word.

use dioxus::prelude::*;
use ot_app_core::devices_settings::{
    DeviceMachineVersionsView, DeviceSourceTestView, DeviceSourcesInput, DeviceSourcesView,
    DeviceVersionsInput, DeviceVersionsView, DevicesSettingsInput, DevicesSettingsView,
};
use ot_app_core::{Intent, SettingsPage, Tone};

use crate::common::{Banner, Pill, send};
use crate::settings_rows::{PillRow, PlainRow, RowButton, RowButtonKind, SettingsSection};

fn devices(input: DevicesSettingsInput) {
    send(Intent::DevicesSettings { input });
}

fn sources(input: DeviceSourcesInput) {
    devices(DevicesSettingsInput::Sources { input });
}

/// The machines used over SSH, and the form that adds one.
#[component]
fn Sources(view: DeviceSourcesView) -> Element {
    let reason = view.disabled_reason.clone();
    let tested = view.target.clone();
    rsx! {
        if let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        SettingsSection { title: view.heading.clone(), description: view.description.clone(),
            if let Some(empty) = &view.empty_label {
                div { class: "ws-row", span { class: "ws-row-desc", role: "status", "{empty}" } }
            }
            for row in view.rows.clone() {
                PlainRow {
                    key: "{row.target}",
                    id: "device-source-{row.target}",
                    label: row.target.clone(),
                    description: row.description.clone(),
                    div { class: "ws-inline",
                        Pill { label: row.status_label.clone(), tone: row.status_tone }
                        RowButton {
                            label: view.test_label.clone(),
                            enabled: view.can_manage && !view.test.as_ref().is_some_and(|test| test.running),
                            reason: reason.clone(),
                            onclick: {
                                let target = row.target.clone();
                                move |()| sources(DeviceSourcesInput::Test { target: target.clone() })
                            },
                        }
                        RowButton {
                            label: view.remove_label.clone(),
                            enabled: view.can_manage && !row.busy,
                            reason: reason.clone(),
                            onclick: {
                                let target = row.target.clone();
                                move |()| sources(DeviceSourcesInput::Remove { target: target.clone() })
                            },
                        }
                    }
                }
            }
        }
        SettingsSection { title: view.add_heading.clone(),
            PlainRow {
                id: "device-source-ssh",
                label: view.ssh_label.clone(),
                description: view.ssh_description.clone(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    value: "{view.target}",
                    list: "device-source-aliases",
                    placeholder: "{view.placeholder}",
                    disabled: !view.can_manage,
                    title: reason.clone().unwrap_or_default(),
                    aria_labelledby: "device-source-ssh-title",
                    aria_describedby: "device-source-ssh-desc",
                    spellcheck: false,
                    autocomplete: "off",
                    autocapitalize: "off",
                    oninput: move |event| sources(DeviceSourcesInput::TargetChanged { text: event.value() }),
                }
                datalist { id: "device-source-aliases",
                    for alias in view.aliases.iter() {
                        option { key: "{alias}", value: "{alias}" }
                    }
                }
            }
            div { class: "ws-row", "data-row": "device-source-actions",
                div { class: "ws-inline",
                    RowButton {
                        label: view.test_label.clone(),
                        enabled: view.can_test,
                        reason: reason.clone(),
                        onclick: move |()| sources(DeviceSourcesInput::Test { target: tested.clone() }),
                    }
                    RowButton {
                        label: view.add_label.clone(),
                        kind: RowButtonKind::Primary,
                        enabled: view.can_add,
                        reason: reason.clone(),
                        onclick: |()| sources(DeviceSourcesInput::Add),
                    }
                }
            }
            if let Some(test) = view.test.clone() {
                TestLines { test }
            }
        }
    }
}

/// The last connection test: what was found, and what to do about the rest.
#[component]
fn TestLines(test: DeviceSourceTestView) -> Element {
    rsx! {
        div { class: "ws-row", role: "status", "data-testid": "device-source-test",
            div { class: "ws-row-text",
                div { class: "ws-row-title", "{test.target}" }
                if let Some(message) = &test.message {
                    div { class: if test.running { "ws-row-desc" } else { "ws-row-desc ws-error" }, "{message}" }
                }
                for line in test.lines.iter() {
                    div { key: "{line.label}", class: "ws-row-desc",
                        if line.ok {
                            "✓ "
                        } else {
                            span { class: "ws-error", "✗ " }
                        }
                        strong { "{line.label}" }
                        " · {line.detail}"
                        if let Some(fix) = &line.fix {
                            " — {fix}"
                        }
                    }
                }
            }
        }
    }
}

fn versions(input: DeviceVersionsInput) {
    devices(DevicesSettingsInput::Versions { input });
}

/// The tools and helpers of every machine, once they were checked.
#[component]
fn Versions(view: DeviceVersionsView) -> Element {
    rsx! {
        if let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        SettingsSection {
            title: view.heading.clone(),
            description: view.description.clone(),
            action: rsx! {
                RowButton {
                    label: view.check_label.clone(),
                    enabled: view.can_check,
                    onclick: |()| versions(DeviceVersionsInput::Check),
                }
            },
            if let Some(empty) = &view.empty_label {
                div { class: "ws-row", span { class: "ws-row-desc", role: "status", "{empty}" } }
            }
            for machine in view.machines.clone() {
                MachineVersions {
                    key: "{machine.name}",
                    machine,
                    reason: view.disabled_reason.clone(),
                }
            }
        }
    }
}

#[component]
fn MachineVersions(machine: DeviceMachineVersionsView, reason: Option<String>) -> Element {
    rsx! {
        div { class: "ws-row", "data-machine": "{machine.name}",
            div { class: "ws-row-text",
                div { class: "ws-row-title", "{machine.name}" }
                if let Some(problem) = &machine.problem {
                    div { class: "ws-row-desc ws-error", "{problem}" }
                }
                for tool in machine.tools.iter() {
                    div { key: "{tool.name}", class: "ws-row-desc",
                        strong { "{tool.name}" }
                        " · {tool.version}"
                    }
                }
            }
        }
        for helper in machine.helpers.clone() {
            PlainRow {
                key: "{helper.id}",
                id: "device-helper-{helper.id}",
                label: helper.label.clone(),
                description: helper.description.clone(),
                sub: true,
                div { class: "ws-inline", "data-helper": "{helper.id}",
                    Pill { label: helper.status_label.clone(), tone: helper.status_tone }
                    if let Some(label) = &helper.update_label {
                        RowButton {
                            label: label.clone(),
                            enabled: helper.can_update,
                            reason: reason.clone(),
                            onclick: {
                                let id = helper.id.clone();
                                move |()| versions(DeviceVersionsInput::Update { id: id.clone() })
                            },
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub(crate) fn DevicesSettingsPage(view: DevicesSettingsView) -> Element {
    let on = view.agents_allowed;
    rsx! {
        if let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        SettingsSection {
            title: view.tools_heading.clone(),
            action: rsx! {
                RowButton {
                    label: view.check_label.clone(),
                    enabled: view.can_check,
                    onclick: |()| devices(DevicesSettingsInput::CheckAgain),
                }
            },
            for row in view.kinds.iter().filter(|row| crate::os_words::has_setting(SettingsPage::Devices, &row.label)) {
                PillRow {
                    key: "{row.id}",
                    id: row.id.clone(),
                    label: row.label.clone(),
                    description: row.description.clone(),
                    pill: row.status_label.clone(),
                    tone: row.status_tone,
                }
            }
        }
        Sources { view: view.sources.clone() }
        Versions { view: view.versions.clone() }
        SettingsSection { title: view.agents_heading.clone(),
            PlainRow {
                id: "devices-agents",
                label: view.agents_label.clone(),
                description: view.agents_description.clone(),
                input {
                    r#type: "checkbox",
                    role: "switch",
                    class: "ws-switch",
                    checked: on,
                    disabled: !view.agents_enabled,
                    title: view.disabled_reason.clone().unwrap_or_default(),
                    aria_checked: if on { "true" } else { "false" },
                    aria_labelledby: "devices-agents-title",
                    aria_describedby: "devices-agents-desc",
                    onchange: move |event| devices(DevicesSettingsInput::AgentsAllowedChanged {
                        on: event.checked(),
                    }),
                }
            }
        }
        SettingsSection { title: view.connect_heading.clone(),
            PlainRow {
                id: "devices-usb",
                label: view.usb_label.clone(),
                description: view.usb_description.clone(),
            }
            PlainRow {
                id: "devices-wireless",
                label: view.wireless_label.clone(),
                description: view.wireless_description.clone(),
            }
        }
    }
}
