//! Settings › Permissions (plan 01a29438): the scope bar, the default permission mode of new
//! threads and what a repository always allows, drawn from `PermissionSettingsView`. The row reuses the Source control page's frame.

use dioxus::prelude::*;
use ot_app_core::{Intent, PermissionSettingsInput, PermissionSettingsView, Tone};

use crate::common::{Banner, send};
use crate::scope_bar::{ScopeBar, mixed};
use crate::settings_rows::{Chevron, MIXED_OPTION, SettingsSection, hold_mixed};
use crate::source_control::Row;

fn input(input: PermissionSettingsInput) {
    send(Intent::PermissionSettings { input });
}

#[component]
pub fn PermissionSettingsSection(view: PermissionSettingsView) -> Element {
    let info = view.default_access.clone();
    let locked = view.read_only || !info.enabled;
    let mixed = mixed(&info.key);
    let is_mixed = mixed.is_some();
    rsx! {
        div { class: "ws-page",
            ScopeBar {
                label: view.scope_label.clone(),
                groups: view.scope_groups.clone(),
                selected_label: view.scope_selected_label.clone(),
                enabled: view.scope_enabled,
                status: view.scope_status.clone(),
                reset_label: view.scope_reset_label.clone(),
                reset_note: view.scope_reset_note.clone(),
                can_reset: view.scope_can_reset,
                onreset: |()| input(PermissionSettingsInput::ResetScope),
            }
            if let Some(reason) = &view.disabled_reason {
                div { class: "subtitle", "{reason}" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            SettingsSection { title: view.heading.clone(),
                Row {
                    info: info.clone(),
                    locked,
                    onreset: |_| input(PermissionSettingsInput::Reset),
                    span { class: "ws-select",
                        select {
                            id: "permissions-default-access",
                            aria_label: "{info.label}",
                            disabled: locked,
                            onchange: move |event| {
                                input(PermissionSettingsInput::DefaultAccessChosen { id: event.value() });
                                if is_mixed {
                                    hold_mixed("permissions-default-access");
                                }
                            },
                            if let Some(mixed) = &mixed {
                                option { value: MIXED_OPTION, selected: true, disabled: true, "{mixed}" }
                            }
                            for option in view.options.iter() {
                                option {
                                    key: "{option.id}",
                                    value: "{option.id}",
                                    selected: mixed.is_none() && option.id == view.selected,
                                    "{option.label}"
                                }
                            }
                        }
                        Chevron { down: true }
                    }
                }
            }
            if view.show_rules {
                SettingsSection { title: view.rules_heading.clone(),
                    if !view.rules_note.is_empty() {
                        div { class: "ws-row",
                            div { class: "ws-row-text",
                                div { class: "ws-row-desc", "{view.rules_note}" }
                            }
                        }
                    }
                    for rule in view.rules.iter() {
                        {
                            let id = rule.id.clone();
                            rsx! {
                                div { key: "{rule.id}", class: "ws-row",
                                    div { class: "ws-row-text",
                                        code { class: "ws-row-title", "{rule.rule}" }
                                        div { class: "ws-row-desc", "{rule.added_label}" }
                                    }
                                    div { class: "ws-row-control",
                                        button {
                                            class: "btn",
                                            "data-slot": "button",
                                            disabled: !view.can_revoke,
                                            aria_label: "{view.revoke_label} {rule.rule}",
                                            onclick: move |_| input(PermissionSettingsInput::RevokeRule { id: id.clone() }),
                                            "{view.revoke_label}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
