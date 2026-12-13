//! The N of M stepper in the title bar: a previous button, "3 of 9" and a next button. It draws
//! app-core's generic [`ToolbarStepperView`] and sends the intent each button carries, so any
//! screen that steps along siblings (a plan's tasks, a list of issues) gets the same control.

use dioxus::prelude::*;
use ot_app_core::ToolbarStepperView;

use crate::common::{Icon, send};

const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";

#[component]
pub fn Stepper(stepper: ToolbarStepperView) -> Element {
    let (prev, next) = (stepper.prev.clone(), stepper.next.clone());
    rsx! {
        div { class: "stepper", role: "group", aria_label: "Step through siblings",
            button {
                class: "stepper-btn",
                aria_label: "{prev.label}",
                "data-tip": prev.disabled_reason.clone().unwrap_or_else(|| prev.label.clone()),
                disabled: !prev.enabled(),
                onclick: {
                    let intent = prev.intent.clone();
                    move |_| send(intent.clone())
                },
                Icon { d: ICON_UP }
            }
            span { class: "stepper-label", "{stepper.label}" }
            button {
                class: "stepper-btn",
                aria_label: "{next.label}",
                "data-tip": next.disabled_reason.clone().unwrap_or_else(|| next.label.clone()),
                disabled: !next.enabled(),
                onclick: {
                    let intent = next.intent.clone();
                    move |_| send(intent.clone())
                },
                Icon { d: ICON_DOWN }
            }
        }
    }
}
