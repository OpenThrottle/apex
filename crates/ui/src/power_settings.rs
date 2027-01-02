//! Settings › General's rows for the connected otd's power settings (plan 01a2d21b): Keep awake
//! while agents work, and Background activity with the state now. app-core's view decides every
//! word.

use dioxus::prelude::*;
use ot_app_core::{Intent, PowerInput, PowerSettingsView};

use crate::common::send;
use crate::settings_rows::PlainRow;

#[component]
pub(crate) fn PowerRows(view: PowerSettingsView) -> Element {
    let reason = view.change_disabled_reason.clone();
    rsx! {
        if let Some(turns) = &view.turns {
            PlainRow {
                id: "general-turns-awake",
                label: turns.title.clone(),
                description: turns.explanation.clone(),
                crate::common::Switch {
                    label: turns.title.clone(),
                    on: turns.on,
                    enabled: view.can_change,
                    reason: reason.clone(),
                    onchange: move |on: bool| send(Intent::PowerSettings {
                        input: PowerInput::SetDuringTurns { on },
                    }),
                }
            }
        }
        PlainRow {
            id: "general-background-activity",
            label: view.title.clone(),
            description: view.note.clone(),
            span { class: "ws-value", role: "status", "{view.state}" }
        }
        div {
            class: "access-levels power-profiles",
            role: "radiogroup",
            aria_label: "{view.title}",
            aria_busy: if view.busy { "true" } else { "false" },
            for profile in view.profiles.iter().cloned() {
                button {
                    key: "{profile.key}",
                    r#type: "button",
                    class: if profile.selected { "access-level selected" } else { "access-level" },
                    role: "radio",
                    aria_checked: profile.selected,
                    "data-power-profile": "{profile.key}",
                    title: reason.clone(),
                    disabled: !view.can_change,
                    onclick: move |_| send(Intent::PowerSettings {
                        input: PowerInput::SetProfile { key: profile.key.clone() },
                    }),
                    span { class: "popover-check", "✓" }
                    span { class: "access-level-text",
                        span { class: "access-level-name", "{profile.label}" }
                        span { class: "access-level-description", "{profile.description}" }
                    }
                }
            }
        }
        if let Some(error) = &view.error {
            div { class: "ws-note ws-error", role: "alert", "{error}" }
        }
    }
}
