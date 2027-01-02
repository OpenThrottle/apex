//! The "Report a bug" / "Request a feature" sheet, drawn over any screen (OT plan 01a27b06). The
//! state is `ot_app_core::feedback`; this only draws it and sends its inputs.

use dioxus::prelude::*;
use ot_app_core::feedback::{FeedbackInput, FeedbackSheetView};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, Disclosure, Modal, send};

fn input(input: FeedbackInput) {
    send(Intent::Feedback { input });
}

#[component]
pub fn FeedbackSheet(sheet: FeedbackSheetView) -> Element {
    let mut details_open = use_signal(|| false);
    let can_submit = sheet.can_submit;
    rsx! {
        Modal {
            title: sheet.heading.clone(),
            focus: ".feedback-title".to_owned(),
            onclose: move |()| input(FeedbackInput::Close),
            footer: rsx! {
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| input(FeedbackInput::OpenInBrowser),
                    "Open in browser"
                }
                if let Some(status) = &sheet.status {
                    span { class: "muted", role: "status", "{status}" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| input(FeedbackInput::Close),
                    "Cancel"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !sheet.can_submit,
                    onclick: |_| input(FeedbackInput::Submit),
                    "Submit"
                }
            },
            div {
                class: "form feedback-form",
                onkeydown: move |event| {
                    if event.key() == Key::Enter && event.modifiers().meta() && can_submit {
                        event.prevent_default();
                        input(FeedbackInput::Submit);
                    }
                },
                if let Some(error) = &sheet.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                label { class: "form-field",
                    span { class: "field-label", "Title" }
                    input {
                        class: "field feedback-title",
                        value: "{sheet.title}",
                        placeholder: "{sheet.title_placeholder}",
                        disabled: sheet.submitting,
                        oninput: move |event| input(FeedbackInput::SetTitle { text: event.value() }),
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "Details" }
                    textarea {
                        class: "field area",
                        rows: "8",
                        value: "{sheet.body}",
                        placeholder: "{sheet.body_placeholder}",
                        disabled: sheet.submitting,
                        oninput: move |event| input(FeedbackInput::SetBody { text: event.value() }),
                    }
                }
                div { class: "form-field",
                    label { class: "ot-check-row",
                        input {
                            r#type: "checkbox",
                            checked: sheet.include_diagnostics,
                            disabled: sheet.submitting,
                            onchange: move |_| input(FeedbackInput::ToggleDiagnostics),
                        }
                        span { "Include app details" }
                    }
                    button {
                        r#type: "button",
                        class: "feedback-disclosure",
                        aria_expanded: "{details_open()}",
                        onclick: move |_| details_open.toggle(),
                        Disclosure { open: details_open() }
                        "What this adds"
                    }
                    if details_open() {
                        pre { class: "feedback-details",
                            if sheet.include_diagnostics {
                                "{sheet.diagnostics_preview}"
                            } else {
                                "Nothing is added."
                            }
                        }
                    }
                }
                if sheet.can_investigate {
                    div { class: "feedback-investigate",
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            disabled: sheet.submitting,
                            onclick: |_| input(FeedbackInput::Investigate),
                            "Have an agent investigate"
                        }
                        span { class: "muted",
                            "Opens a thread with this text and a report. Nothing runs until you send it."
                        }
                    }
                }
            }
        }
    }
}
