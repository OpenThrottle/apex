//! The picker of "Continue on another machine…" (plan 01a2a1cb, R13): the linked machines,
//! favorites first, each saying whether the thread can go there and, when it cannot, why. Picking
//! one sends the thread and shows the progress; the daemon's reason for a failure stays in the
//! dialog. `ContinueOnView` says what is shown; this draws it.

use dioxus::prelude::*;
use ot_app_core::{ContinueOnInput, ContinueOnView, Intent};

use crate::common::{Banner, Modal, send};

fn pick(input: ContinueOnInput) {
    send(Intent::ContinueOn { input });
}

/// The dialog.
#[component]
pub fn ContinueOnDialog(view: ContinueOnView) -> Element {
    let busy = view.moving.is_some();
    rsx! {
        Modal {
            title: view.title.clone(),
            small: true,
            focus: ".continue-target",
            onclose: move |()| pick(ContinueOnInput::Cancel),
            footer: rsx! {
                if view.loading {
                    span { class: "spinner", "Asking your machines…" }
                } else if let Some(name) = &view.moving {
                    span { class: "spinner", "Sending this thread to {name}…" }
                }
                span { class: "spacer" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: busy,
                    onclick: move |_| pick(ContinueOnInput::Cancel),
                    "Cancel"
                }
            },
            div { class: "form continue-body",
                p { class: "caption", "{view.intro}" }
                if let Some(error) = &view.error {
                    Banner { tone: ot_app_core::Tone::Danger, text: error.clone() }
                }
                if let Some(empty) = &view.empty {
                    p { class: "caption", "{empty}" }
                }
                if !view.targets.is_empty() {
                    ul { class: "card list choices", aria_label: "Linked machines",
                        for target in view.targets.iter() {
                            {
                                let machine = target.machine.clone();
                                rsx! {
                                    li { key: "{target.machine}",
                                        button {
                                            class: "row compact continue-target",
                                            disabled: busy || !target.enabled,
                                            onclick: move |_| pick(ContinueOnInput::Pick { machine: machine.clone() }),
                                            div { class: "row-main",
                                                div { class: "row-title",
                                                    if target.favorite {
                                                        "★ "
                                                    }
                                                    "{target.name}"
                                                }
                                                div { class: "caption", "{target.detail}" }
                                            }
                                            if target.moving {
                                                span { class: "spinner", "Sending…" }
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
