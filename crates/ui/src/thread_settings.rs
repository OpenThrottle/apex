//! Settings › Threads: the scope bar, the default agent of new threads, and what a stopped thread
//! does by itself, drawn from `ThreadSettingsView`. What is kept on this device shows at All
//! repositories only. The rows reuse the Source control page's frame.

use dioxus::prelude::*;
use ot_app_core::source_control::SourceControlRowInfo;
use ot_app_core::thread_settings::{ThreadOptionView, ThreadSettingsInput, ThreadSettingsView};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, send};
use crate::scope_bar::{ScopeBar, mixed};
use crate::settings_rows::{Chevron, PlainRow, SettingsSection, click_mixed};
use crate::source_control::Row;

fn input(input: ThreadSettingsInput) {
    send(Intent::ThreadSettings { input });
}

#[component]
pub fn ThreadSettingsSection(view: ThreadSettingsView) -> Element {
    let locked = !view.enabled;
    let agent = view.default_agent.clone();
    let reset = |key: &str| {
        let key = key.to_owned();
        move |()| input(ThreadSettingsInput::Reset { key: key.clone() })
    };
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
                onreset: |()| input(ThreadSettingsInput::ResetScope),
            }
            if let Some(reason) = &view.disabled_reason {
                div { class: "subtitle", "{reason}" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            SettingsSection { title: view.agent_heading.clone(),
                if view.agent_options.is_empty() {
                    Row {
                        info: agent.clone(),
                        locked,
                        span { class: "subtitle", "{view.agent_value}" }
                    }
                } else {
                    Row {
                        info: agent.clone(),
                        locked,
                        onreset: move |()| input(ThreadSettingsInput::Reset { key: agent.key.clone() }),
                        Choice {
                            label: agent.label.clone(),
                            options: view.agent_options.clone(),
                            selected: view.agent_selected.clone(),
                            locked,
                            onchoose: |id| input(ThreadSettingsInput::DefaultAgentChosen { id }),
                        }
                    }
                }
                if !view.model_options.is_empty() {
                    PlainRow {
                        id: "threads-default-model",
                        label: view.model_label.clone(),
                        description: "",
                        sub: true,
                        Choice {
                            label: view.model_label.clone(),
                            options: view.model_options.clone(),
                            selected: view.model_selected.clone(),
                            locked,
                            onchoose: |id| input(ThreadSettingsInput::DefaultModelChosen { id }),
                        }
                    }
                }
                if !view.effort_options.is_empty() {
                    PlainRow {
                        id: "threads-default-effort",
                        label: view.effort_label.clone(),
                        description: "",
                        sub: true,
                        Choice {
                            label: view.effort_label.clone(),
                            options: view.effort_options.clone(),
                            selected: view.effort_selected.clone(),
                            locked,
                            onchoose: |id| input(ThreadSettingsInput::DefaultEffortChosen { id }),
                        }
                    }
                }
            }
            SettingsSection { title: view.heading.clone(),
                Toggle {
                    info: view.auto_resume_info.clone(),
                    on: view.auto_resume,
                    locked,
                    onchange: |on| input(ThreadSettingsInput::AutoResumeChanged { on }),
                    onreset: reset(&view.auto_resume_info.key),
                }
                Toggle {
                    info: view.continue_info.clone(),
                    on: view.continue_after_restart,
                    locked,
                    onchange: |on| input(ThreadSettingsInput::ContinueAfterRestartChanged { on }),
                    onreset: reset(&view.continue_info.key),
                }
            }
            if view.show_device_rows {
                SettingsSection { title: view.device_heading.clone(),
                    DeviceToggle {
                        id: "threads-auto-open-changes",
                        label: view.auto_open_changes_label.clone(),
                        description: view.auto_open_changes_description.clone(),
                        on: view.auto_open_changes,
                        onchange: |on| send(Intent::SetAutoOpenChanges { on }),
                    }
                    DeviceToggle {
                        id: "threads-strip-agent-credits",
                        label: view.strip_agent_credits_label.clone(),
                        description: view.strip_agent_credits_description.clone(),
                        on: view.strip_agent_credits,
                        onchange: |on| send(Intent::SetStripAgentCredits { on }),
                    }
                }
            }
        }
    }
}

/// A picker of agents, models or efforts.
#[component]
fn Choice(
    label: String,
    options: Vec<ThreadOptionView>,
    selected: String,
    locked: bool,
    onchoose: EventHandler<String>,
) -> Element {
    rsx! {
        span { class: "ws-select",
            select {
                aria_label: "{label}",
                disabled: locked,
                onchange: move |event| onchoose.call(event.value()),
                for option in options.iter() {
                    option {
                        key: "{option.id}",
                        value: "{option.id}",
                        selected: option.id == selected,
                        disabled: !option.can_select,
                        "{option.label}"
                    }
                }
            }
            Chevron { down: true }
        }
    }
}

/// A switch otd keeps, with where its value comes from.
#[component]
pub(crate) fn Toggle(
    info: SourceControlRowInfo,
    on: bool,
    locked: bool,
    onchange: EventHandler<bool>,
    onreset: EventHandler<()>,
) -> Element {
    let mixed = mixed(&info.key).is_some();
    rsx! {
        Row {
            info: info.clone(),
            locked,
            onreset: move |()| onreset.call(()),
            input {
                r#type: "checkbox",
                role: "switch",
                class: if mixed { "ws-switch mixed" } else { "ws-switch" },
                checked: on && !mixed,
                disabled: locked,
                aria_checked: if mixed { "mixed" } else if on { "true" } else { "false" },
                aria_label: "{info.label}",
                onclick: move |event| {
                    if click_mixed(&event, mixed) {
                        onchange.call(true);
                    }
                },
                onchange: move |event| onchange.call(event.checked()),
            }
        }
    }
}

/// A switch kept on this device.
#[component]
fn DeviceToggle(
    id: String,
    label: String,
    description: String,
    on: bool,
    onchange: EventHandler<bool>,
) -> Element {
    rsx! {
        PlainRow { id: id.clone(), label, description,
            input {
                r#type: "checkbox",
                role: "switch",
                class: "ws-switch",
                checked: on,
                aria_checked: if on { "true" } else { "false" },
                aria_labelledby: "{id}-title",
                aria_describedby: "{id}-desc",
                onchange: move |event| onchange.call(event.checked()),
            }
        }
    }
}
