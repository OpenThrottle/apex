//! The question before a memory notice's "Stop heaviest" stops an agent run.

use dioxus::prelude::*;
use ot_app_core::{HostStopConfirmView, Intent};

use crate::common::{Modal, send};

#[component]
pub fn HostStopDialog(view: HostStopConfirmView) -> Element {
    rsx! {
        Modal {
            title: view.title.clone(),
            small: true,
            onclose: move |()| send(Intent::CancelStopHeaviest),
            footer: rsx! {
                button {
                    class: "btn",
                    "data-slot": "button",
                    r#type: "button",
                    onclick: move |_| send(Intent::CancelStopHeaviest),
                    "Cancel"
                }
                button {
                    class: "btn danger",
                    "data-slot": "button",
                    r#type: "button",
                    onclick: move |_| send(Intent::ConfirmStopHeaviest),
                    "Stop"
                }
            },
            p { "{view.body}" }
        }
    }
}
