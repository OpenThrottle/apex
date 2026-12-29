//! Settings › Agents' first card: the scope bar and a switch per agent, drawn from
//! `AgentSwitchesView`. The rows reuse the Source control page's frame and the Threads page's
//! switch.

use dioxus::prelude::*;
use ot_app_core::agent_switch_settings::{AgentSwitchInput, AgentSwitchesView};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, send};
use crate::scope_bar::ScopeBar;
use crate::settings_rows::SettingsSection;
use crate::thread_settings::Toggle;

fn input(input: AgentSwitchInput) {
    send(Intent::AgentSwitches { input });
}

#[component]
pub fn AgentSwitchesSection(view: AgentSwitchesView) -> Element {
    let locked = !view.enabled;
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
                onreset: |()| input(AgentSwitchInput::ResetScope),
            }
            if let Some(reason) = &view.disabled_reason {
                div { class: "subtitle", "{reason}" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            SettingsSection {
                title: view.heading.clone(),
                description: Some(view.description.clone()),
                if let Some(empty) = &view.empty_label {
                    div { class: "ws-note", "{empty}" }
                }
                for row in view.rows.iter() {
                    Toggle {
                        key: "{row.driver}",
                        info: row.info.clone(),
                        on: row.on,
                        locked,
                        onchange: {
                            let driver = row.driver.clone();
                            move |on| input(AgentSwitchInput::Switched { driver: driver.clone(), on })
                        },
                        onreset: {
                            let driver = row.driver.clone();
                            move |()| input(AgentSwitchInput::Reset { driver: driver.clone() })
                        },
                    }
                }
            }
        }
    }
}
