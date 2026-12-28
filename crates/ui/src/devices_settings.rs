//! Settings › Devices (plan 01a2a1bd): each kind of device with whether its tools were found, the
//! machines used over SSH, the Agents can use devices switch, how to connect an Android device, and the
//! Simlock pools (alpha). app-core's view
//! (`ot_app_core::devices_settings`) decides every word.

use dioxus::prelude::*;
use ot_app_core::devices_settings::{
    DeviceMachineVersionsView, DevicePoolToken, DevicePoolsInput, DevicePoolsView,
    DeviceSourceTestView, DeviceSourcesInput, DeviceSourcesView, DeviceVersionsInput,
    DeviceVersionsView, DevicesSettingsInput, DevicesSettingsView,
};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, Pill, send};
use crate::settings_rows::{PillRow, PlainRow, RowButton, RowButtonKind, SettingsSection};

fn devices(input: DevicesSettingsInput) {
    send(Intent::DevicesSettings { input });
}

fn sources(input: DeviceSourcesInput) {
    devices(DevicesSettingsInput::Sources { input });
}

fn pools(input: DevicePoolsInput) {
    devices(DevicesSettingsInput::Pools { input });
}

/// The Simlock pools, while they are on.
#[component]
fn Pools(view: DevicePoolsView) -> Element {
    rsx! {
        SettingsSection { title: view.heading.clone(), description: view.description.clone(),
            if let Some(empty) = &view.empty_label {
                div { class: "ws-row", span { class: "ws-row-desc", role: "status", "{empty}" } }
            }
            for row in view.rows.clone() {
                PlainRow {
                    key: "{row.url}",
                    id: "device-pool-{row.name}",
                    label: row.name.clone(),
                    description: row.description.clone(),
                    div { class: "ws-inline",
                        Pill { label: row.status_label.clone(), tone: row.status_tone }
                        RowButton {
                            label: view.remove_label.clone(),
                            enabled: view.can_manage && !row.busy,
                            reason: view.disabled_reason.clone(),
                            onclick: {
                                let url = row.url.clone();
                                move |()| pools(DevicePoolsInput::Remove { url: url.clone() })
                            },
                        }
                    }
                }
            }
        }
    }
}

/// Add source › Simlock pool. The token stays in this field until it is sent, and is gone from it then.
#[component]
fn PoolForm(view: DevicePoolsView) -> Element {
    let mut token = use_signal(String::new);
    let reason = view.disabled_reason.clone();
    let written = !token.read().trim().is_empty();
    rsx! {
        PlainRow {
            id: "device-source-pool",
            label: view.form_label.clone(),
            description: view.form_description.clone(),
            div { class: "device-pool-form",
                input {
                    r#type: "url",
                    class: "field ws-input",
                    value: "{view.url}",
                    placeholder: "{view.url_placeholder}",
                    disabled: !view.can_manage,
                    title: reason.clone().unwrap_or_default(),
                    aria_label: "{view.url_label}",
                    aria_describedby: "device-source-pool-desc",
                    spellcheck: false,
                    autocomplete: "off",
                    autocapitalize: "off",
                    oninput: move |event| pools(DevicePoolsInput::UrlChanged { text: event.value() }),
                }
                input {
                    r#type: "password",
                    class: "field ws-input",
                    value: "{token}",
                    placeholder: "{view.token_placeholder}",
                    disabled: !view.can_manage,
                    title: reason.clone().unwrap_or_default(),
                    aria_label: "{view.token_label}",
                    autocomplete: "off",
                    oninput: move |event| token.set(event.value()),
                }
                RowButton {
                    label: view.add_label.clone(),
                    kind: RowButtonKind::Primary,
                    enabled: view.can_add && written,
                    reason: reason.clone(),
                    onclick: move |()| {
                        let secret = std::mem::take(&mut *token.write());
                        pools(DevicePoolsInput::Add { token: DevicePoolToken { secret } });
                    },
                }
                if let Some(error) = &view.error {
                    div { class: "ws-error", role: "alert", "{error}" }
                }
            }
        }
    }
}

/// The switch that turns Simlock pools on.
#[component]
fn PoolSwitch(view: DevicePoolsView) -> Element {
    let on = view.on;
    rsx! {
        SettingsSection { title: view.switch_heading.clone(),
            PlainRow {
                id: "devices-simlock",
                label: view.switch_label.clone(),
                description: view.switch_description.clone(),
                div { class: "ws-inline",
                    Pill { label: view.switch_mark.clone(), tone: Tone::Warning }
                    input {
                        r#type: "checkbox",
                        role: "switch",
                        class: "ws-switch",
                        checked: on,
                        disabled: !view.switch_enabled,
                        title: view.disabled_reason.clone().unwrap_or_default(),
                        aria_checked: if on { "true" } else { "false" },
                        aria_labelledby: "devices-simlock-title",
                        aria_describedby: "devices-simlock-desc",
                        onchange: move |event| pools(DevicePoolsInput::EnabledChanged {
                            on: event.checked(),
                        }),
                    }
                }
            }
        }
        // The form, which has a place of its own for it, is only there while they are on.
        if !on && let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
    }
}

/// The machines used over SSH and the Simlock pools, and the forms that add one.
#[component]
fn Sources(view: DeviceSourcesView, pools: DevicePoolsView) -> Element {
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
        if pools.on {
            Pools { view: pools.clone() }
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
            if pools.on {
                PoolForm { view: pools.clone() }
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
            for row in view.kinds.iter() {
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
        Sources { view: view.sources.clone(), pools: view.pools.clone() }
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
        PoolSwitch { view: view.pools.clone() }
    }
}
