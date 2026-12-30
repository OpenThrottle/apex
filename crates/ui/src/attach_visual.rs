//! The plan picker of a visual's Attach to plan… (plan 01a27cfe): the thread's project's plans
//! first, then every plan. Picking one attaches the visual to it as a design the plan owns; the
//! project's context is not touched. `AttachVisualView` says what is shown; this draws it.

use dioxus::prelude::*;
use ot_app_core::{AttachVisualInput, AttachVisualView, Intent};

use crate::common::{Banner, Modal, send};

fn attach(input: AttachVisualInput) {
    send(Intent::AttachVisual { input });
}

/// The dialog. Closing it puts the keyboard back on the visual's Attach button.
#[component]
pub fn AttachVisualDialog(view: AttachVisualView) -> Element {
    use_drop(move || {
        document::eval("document.querySelector('.surface-attach')?.focus();");
    });
    rsx! {
        Modal {
            title: view.title.clone(),
            small: true,
            focus: ".attach-plan",
            onclose: move |()| attach(AttachVisualInput::Cancel),
            footer: rsx! {
                if view.loading {
                    span { class: "spinner", "Reading the plans…" }
                }
                span { class: "spacer" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| attach(AttachVisualInput::Cancel),
                    "Cancel"
                }
            },
            div { class: "form attach-body",
                p { class: "caption", "{view.intro}" }
                if let Some(error) = &view.error {
                    Banner { tone: ot_app_core::Tone::Danger, text: error.clone() }
                }
                if let Some(empty) = &view.empty {
                    p { class: "caption", "{empty}" }
                }
                for group in view.groups.iter() {
                    div { key: "{group.label}", class: "attach-group",
                        h3 { class: "section", "{group.label}" }
                        ul { class: "card list choices", aria_label: "{group.label}",
                            for plan in group.plans.iter() {
                                {
                                    let id = plan.id.clone();
                                    rsx! {
                                        li { key: "{plan.id}",
                                            button {
                                                class: "row compact attach-plan",
                                                disabled: view.busy,
                                                onclick: move |_| attach(AttachVisualInput::Pick { plan_id: id.clone() }),
                                                div { class: "row-main", div { class: "row-title", "{plan.title}" } }
                                                if plan.attaching {
                                                    span { class: "spinner", "Attaching…" }
                                                } else {
                                                    span { class: "caption", "{plan.status}" }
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
    }
}
