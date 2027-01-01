//! Settings › Machines: the other computers this one is linked to (plan 01a2a1cb, R11).
//!
//! The view holds no state of its own beyond the text being typed: `SettingsView::machines` says
//! what is linked and which links wait for approval, and the buttons send intents.

use dioxus::prelude::*;
use ot_app_core::{Intent, LinkStatus, MachinesView, SettingsView, SshCheckView};

use crate::common::{date_time, send};
use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SettingsSection};

/// The whole page: the linked machines, the links being made by code, and Link a machine.
#[component]
pub fn MachinesPage(view: SettingsView) -> Element {
    let machines = view.machines.clone();
    rsx! {
        if !machines.pending.is_empty() {
            PendingLinks { view: machines.clone() }
        }
        SettingsSection { title: "Linked machines".to_owned(),
            if let Some(error) = &machines.error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", {crate::os_words::words(&error)} }
                }
            }
            if let Some(notice) = &machines.notice {
                div { class: "ws-note", role: "status", {crate::os_words::words(&notice)} }
            }
            if machines.rows.is_empty() {
                div { class: "ws-note", "data-testid": "machines-empty", {crate::os_words::words(&machines.empty_message)} }
            }
            for machine in machines.rows.iter() {
                {
                    let name = machine.name.clone();
                    let unlink = machine.name.clone();
                    let reconnect = machine.name.clone();
                    let ssh = machine.ssh_host.is_some();
                    let addresses = machine.addresses.join(", ");
                    let seen = match machine.last_seen_ms {
                        Some(ms) => format!("Last used {}", date_time(ms)),
                        None => "Not used yet".to_owned(),
                    };
                    rsx! {
                        div { key: "{machine.name}", class: "ws-row ws-row-stack", "data-testid": "machine-row",
                            div { class: "ws-label", "{machine.name}" }
                            div { class: "ws-desc",
                                "{machine.route} · {machine.access} access · {seen}"
                            }
                            div { class: "ws-desc", title: "{addresses}", "{addresses}" }
                            div { class: "ws-inline",
                                RenameField {
                                    name: name.clone(),
                                    enabled: machines.can_manage,
                                }
                                if machines.can_manage && ssh {
                                    button {
                                        r#type: "button",
                                        class: "btn",
                                        "data-slot": "button",
                                        "data-tip": "Check the SSH connection to the host again",
                                        onclick: move |_| send(Intent::ReconnectSshHost { name: reconnect.clone() }),
                                        "Reconnect"
                                    }
                                }
                                if machines.can_manage {
                                    button {
                                        r#type: "button",
                                        class: "btn",
                                        "data-slot": "button",
                                        "data-tip": "Revoke this computer's token on {name} and forget it",
                                        onclick: move |_| send(Intent::UnlinkMachine { name: unlink.clone() }),
                                        "Remove"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if machines.can_manage {
            SshForm { view: machines.clone() }
            LinkForm {}
        }
    }
}

/// A machine's name, committed on blur or Return when it changed.
#[component]
fn RenameField(name: String, enabled: bool) -> Element {
    let mut draft = use_signal(|| name.clone());
    let mut base = use_signal(|| name.clone());
    use_effect(use_reactive!(|name| {
        draft.set(name.clone());
        base.set(name);
    }));
    let commit = move || {
        let text = draft.peek().clone();
        let old = base.peek().clone();
        if text != old {
            send(Intent::RenameMachine {
                name: old,
                new_name: text,
            });
        }
    };
    rsx! {
        input {
            r#type: "text",
            class: "field ws-input",
            value: "{draft}",
            aria_label: "Name of {name}",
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

/// "Link a machine": by the pairing code its Devices page shows, or by a short code approved there.
#[component]
fn LinkForm() -> Element {
    let mut target = use_signal(String::new);
    let mut address = use_signal(String::new);
    let mut name = use_signal(String::new);
    rsx! {
        SettingsSection { title: "Link a machine".to_owned(),
            PlainRow {
                id: "machines-name",
                label: "Name".to_owned(),
                description: "What to call it here. Leave it empty to use its own name.".to_owned(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    value: "{name}",
                    aria_label: "Name of the machine to link",
                    spellcheck: false,
                    autocomplete: "off",
                    oninput: move |event| name.set(event.value()),
                }
            }
            PlainRow {
                id: "machines-link-code",
                label: "With its pairing code".to_owned(),
                description: "On the other machine open Settings › Paired devices, choose Pair a phone and paste the text under the QR code here.".to_owned(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    value: "{target}",
                    placeholder: "ot-pair://…",
                    aria_label: "Pairing code of the machine to link",
                    spellcheck: false,
                    autocomplete: "off",
                    oninput: move |event| target.set(event.value()),
                }
                RowButton {
                    label: "Link".to_owned(),
                    kind: RowButtonKind::Primary,
                    enabled: !target().trim().is_empty(),
                    onclick: move |()| {
                        send(Intent::LinkMachine { target: target(), name: name() });
                        target.set(String::new());
                    },
                }
            }
            PlainRow {
                id: "machines-link-short-code",
                label: "With a short code".to_owned(),
                description: "Give the other machine's address. It shows an approval card with a short code to check, in Settings › Paired devices.".to_owned(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    value: "{address}",
                    placeholder: "studio.tailnet.ts.net:7420",
                    aria_label: "Address of the machine to link",
                    spellcheck: false,
                    autocomplete: "off",
                    oninput: move |event| address.set(event.value()),
                }
                RowButton {
                    label: "Ask to link".to_owned(),
                    kind: RowButtonKind::Primary,
                    enabled: !address().trim().is_empty(),
                    onclick: move |()| {
                        send(Intent::RequestMachineLink { address: address(), name: name() });
                        address.set(String::new());
                    },
                }
            }
        }
    }
}

/// Links made by short code: the code to check on the other machine while it waits, then how it
/// ended.
#[component]
fn PendingLinks(view: MachinesView) -> Element {
    rsx! {
        SettingsSection { title: "Waiting for approval".to_owned(),
            for link in view.pending.iter() {
                {
                    let id = link.id.clone();
                    rsx! {
                        div { key: "{link.id}", class: "ws-row ws-row-stack", "data-testid": "pending-link",
                            match link.status {
                                LinkStatus::Waiting => rsx! {
                                    div { class: "ws-label", "Asking {link.address}" }
                                    div { class: "ws-desc",
                                        "On that machine, approve the code "
                                        strong { "{link.code}" }
                                        " (Settings › Paired devices). Its certificate starts {link.fingerprint}."
                                    }
                                },
                                LinkStatus::Linked => rsx! {
                                    div { class: "ws-label", "{link.address}" }
                                    div { class: "ws-desc", "{link.message.clone().unwrap_or_default()}" }
                                },
                                LinkStatus::Failed => rsx! {
                                    div { class: "ws-label", "{link.address}" }
                                    div { class: "ws-desc",
                                        span { class: "ws-error", "{link.message.clone().unwrap_or_default()}" }
                                    }
                                },
                            }
                            div { class: "ws-inline",
                                RowButton {
                                    label: if link.status == LinkStatus::Waiting { "Cancel".to_owned() } else { "Dismiss".to_owned() },
                                    enabled: view.can_manage,
                                    onclick: move |()| send(Intent::CancelMachineLink { id: id.clone() }),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "Add SSH host": an alias from `~/.ssh/config` or `user@host[:port]`, tested step by step.
#[component]
fn SshForm(view: MachinesView) -> Element {
    let mut target = use_signal(String::new);
    let mut name = use_signal(String::new);
    let busy = view.ssh.as_ref().is_some_and(|check| check.busy.is_some());
    let ready = !target().trim().is_empty() && !busy;
    rsx! {
        SettingsSection { title: "Add SSH host".to_owned(),
            PlainRow {
                id: "machines-ssh-host",
                label: "Host".to_owned(),
                description: "An alias from your ~/.ssh/config, or user@host[:port]. OpenThrottle installs its own otd there; nothing else.".to_owned(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    value: "{target}",
                    list: "machines-ssh-aliases",
                    placeholder: "studio or me@build.example.com:22",
                    aria_label: "SSH host to add",
                    spellcheck: false,
                    autocomplete: "off",
                    oninput: move |event| target.set(event.value()),
                }
                datalist { id: "machines-ssh-aliases",
                    for alias in view.aliases.iter() {
                        option { key: "{alias}", value: "{alias}" }
                    }
                }
            }
            PlainRow {
                id: "machines-ssh-name",
                label: "Name".to_owned(),
                description: "What to call it here. Leave it empty to use the host's own name.".to_owned(),
                input {
                    r#type: "text",
                    class: "field ws-input",
                    value: "{name}",
                    aria_label: "Name of the SSH host",
                    spellcheck: false,
                    autocomplete: "off",
                    oninput: move |event| name.set(event.value()),
                }
            }
            div { class: "ws-row",
                div { class: "ws-inline",
                    RowButton {
                        label: "Test connection".to_owned(),
                        enabled: ready,
                        onclick: move |()| send(Intent::TestSshHost { target: target() }),
                    }
                    RowButton {
                        label: "Sign in…".to_owned(),
                        enabled: ready,
                        onclick: move |()| send(Intent::SignInSshHost { target: target() }),
                    }
                    RowButton {
                        label: "Add host".to_owned(),
                        kind: RowButtonKind::Primary,
                        enabled: ready,
                        onclick: move |()| send(Intent::AddSshHost { target: target(), name: name() }),
                    }
                }
            }
            if let Some(check) = view.ssh.clone() {
                SshSteps { check }
            }
        }
    }
}

/// Each step of the last SSH test or add, with the one that failed and why.
#[component]
fn SshSteps(check: SshCheckView) -> Element {
    rsx! {
        div { class: "ws-row ws-row-stack", "data-testid": "ssh-steps",
            div { class: "ws-label", "{check.target}" }
            if let Some(busy) = &check.busy {
                div { class: "ws-desc", role: "status", "{busy}…" }
            }
            for step in check.steps.iter() {
                div { key: "{step.stage}", class: "ws-desc", "data-testid": "ssh-step",
                    if step.ok {
                        "✓ "
                    } else {
                        span { class: "ws-error", "✗ " }
                    }
                    strong { "{step.stage}" }
                    " · "
                    if step.ok {
                        "{step.detail}"
                    } else {
                        span { class: "ws-error", {crate::os_words::words(&step.detail)} }
                    }
                }
            }
            if let Some(verdict) = &check.verdict {
                div { class: "ws-desc", role: "status", {crate::os_words::words(&verdict)} }
            }
            if check.needs_login && check.busy.is_none() {
                div { class: "ws-desc",
                    "Choose Sign in… to open the terminal, answer its prompts, then test again."
                }
            }
        }
    }
}
