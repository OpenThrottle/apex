//! The strip above the composer while the thread has a goal (`/goal`, plan 01a29437).

use dioxus::prelude::*;
use ot_app_core::{GoalAction, GoalView, Intent};

use crate::common::{send, tone};

/// The goal, its turn count, and Pause or Resume and Clear.
#[component]
pub(crate) fn GoalStrip(goal: GoalView) -> Element {
    let enabled = goal.enabled;
    rsx! {
        div { class: "goal-strip", role: "status", aria_label: "{goal.title}",
            div { class: "goal-head",
                span { class: "goal-title t-{tone(goal.tone)}", "{goal.title}" }
                if let Some(action) = goal.toggle {
                    button {
                        class: "link goal-toggle",
                        disabled: !enabled,
                        onclick: move |_| send(Intent::ControlGoal { action }),
                        "{goal.toggle_label}"
                    }
                }
                button {
                    class: "link goal-clear",
                    disabled: !enabled,
                    onclick: move |_| send(Intent::ControlGoal { action: GoalAction::Clear }),
                    "{goal.clear_label}"
                }
            }
            if let Some(reason) = &goal.reason {
                div { class: "goal-reason", "{reason}" }
            }
            button {
                class: if goal.open { "goal-criteria open" } else { "goal-criteria" },
                aria_expanded: goal.open,
                onclick: move |_| send(Intent::ToggleGoalDetails),
                "{goal.criteria}"
            }
        }
    }
}
