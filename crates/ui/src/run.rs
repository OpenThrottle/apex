//! The live run: status, tasks and the streaming log.

use dioxus::prelude::*;
use ot_app_core::{Intent, RunView, Tone};

use crate::common::{ActionButton, Dot, Pill, Progress, copy, send};
use crate::shell::ScreenBanner;

#[component]
pub fn RunScreen(view: RunView) -> Element {
    let first_line = view.log_hidden;
    let (live_label, live_tone) = if view.is_live {
        ("Live", Tone::Success)
    } else {
        ("Offline", Tone::Warning)
    };
    rsx! {
        div { class: "screen run",
            section { class: "card pad",
                div { class: "title-row",
                    h2 { class: "h2", "{view.title}" }
                    Pill { label: view.run_status_label.clone(), tone: view.run_tone }
                    Pill { label: live_label, tone: live_tone }
                }
                div { class: "subtitle", "{view.subtitle}" }
                if let Some(detail) = &view.run_detail {
                    div { class: "subtitle", "{detail}" }
                }
                if let Some(account) = &view.billed_account {
                    div { class: "subtitle", "Billed to {account}" }
                }
                Progress { value: view.progress, tone: view.run_tone }
                div { class: "actions",
                    ActionButton {
                        label: "Run plan",
                        primary: true,
                        enabled: view.can_start,
                        reason: view.start_disabled_reason.clone(),
                        onclick: move |()| send(Intent::StartRun),
                    }
                    ActionButton {
                        label: "Cancel run",
                        enabled: view.can_cancel,
                        reason: view.cancel_disabled_reason.clone(),
                        onclick: move |()| send(Intent::CancelRun),
                    }
                    if !view.log_lines.is_empty() {
                        button {
                            class: "btn",
                            r#type: "button",
                            onclick: {
                                let output = view.log_lines.join("\n");
                                move |_| copy(&output, "output")
                            },
                            "Copy output"
                        }
                    }
                    if let Some(error) = &view.banner && view.banner_tone == Tone::Danger {
                        button {
                            class: "btn",
                            r#type: "button",
                            onclick: {
                                let error = error.clone();
                                move |_| copy(&error, "error")
                            },
                            "Copy error"
                        }
                    }
                }
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            ul { class: "card list tasks",
                for task in view.tasks.iter() {
                    li { key: "{task.id}", class: "row static compact",
                        Dot { tone: task.tone, active: task.is_active }
                        span { class: "row-title", "{task.title}" }
                        span { class: "row-status {crate::common::tone(task.tone)}", "{task.status_label}" }
                    }
                }
            }
            div { class: "log",
                // Reversed: the container is column-reverse, so the newest line sits at the bottom.
                for (n, line) in view.log_lines.iter().enumerate().rev() {
                    div { key: "{first_line + n as u64}", class: "log-line", "{line}" }
                }
                if view.log_hidden > 0 {
                    div { class: "log-hidden", "… {view.log_hidden} earlier lines" }
                }
            }
        }
    }
}
