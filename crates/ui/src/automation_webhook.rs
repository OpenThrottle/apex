//! The webhook parts of the automation screens (plan 01a2a1b8): the editor's "On webhook" fields,
//! one-time URL and secret reveal, rotate actions and sample preview, and the detail's Deliveries
//! tab. Every word, flag and reason comes from app-core's views; this file only draws them and
//! sends what the user typed or pressed.

use dioxus::prelude::*;
use ot_app_core::{
    AutomationDeliveriesTabView, AutomationDeliveryDetailView, AutomationDeliveryRowView,
    AutomationDetailInput, Intent, Tone, WebhookConditionView, WebhookEditorView, WebhookInput,
    WebhookRevealView, WebhookRotation,
};

use crate::automation_editor::{FieldError, Prop};
use crate::chat_list::open_chat;
use crate::common::{Banner, Empty, Modal, Pill, Segmented, copy, send, tone};
use crate::open_in_tab::tab_attr;

fn input(input: WebhookInput) {
    send(Intent::AutomationWebhook { input });
}

/// The "On webhook" fields, under the timing.
#[component]
pub fn WebhookSection(webhook: WebhookEditorView) -> Element {
    let presets = [
        ot_app_core::domain::WebhookPreset::Generic,
        ot_app_core::domain::WebhookPreset::Github,
    ];
    let dedupe_sources = [
        None,
        Some(ot_app_core::domain::WebhookSource::Header),
        Some(ot_app_core::domain::WebhookSource::Body),
    ];
    let preset_items: Vec<(String, bool)> = webhook
        .presets
        .iter()
        .map(|c| (c.label.clone(), c.selected))
        .collect();
    let dedupe_items: Vec<(String, bool)> = webhook
        .dedupe_sources
        .iter()
        .map(|c| (c.label.clone(), c.selected))
        .collect();
    let dedupe_off = webhook.dedupe_sources.first().is_some_and(|c| c.selected);
    rsx! {
        section { class: "se-section", aria_label: "Webhook",
            h3 { class: "se-section-title", "Webhook" }
            div { class: "wh-status",
                Pill {
                    label: if webhook.relay_tone == Tone::Success { "Relay on".to_owned() } else { "Relay".to_owned() },
                    tone: webhook.relay_tone,
                }
                span { class: "caption", "{webhook.relay_status}" }
            }
            if let Some(error) = &webhook.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(notice) = webhook.sender_notice.clone() {
                div { class: "wh-box wh-notice", role: "status",
                    span { class: "strong", "The sender needs the new URL" }
                    span { class: "caption", "{notice.message}" }
                    if let Some(url) = notice.url.clone() {
                        SecretLine { label: "URL".to_owned(), value: url }
                    }
                    if let Some(secret) = notice.secret.clone() {
                        SecretLine { label: "Secret".to_owned(), value: secret }
                    }
                    div { class: "se-inline",
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| input(WebhookInput::SenderNoticeDismissed),
                            "I have updated the sender"
                        }
                    }
                }
            }
            if let Some(reveal) = webhook.reveal.clone() {
                Reveal { reveal }
            }
            Prop { label: "Signature".to_owned(), note: Some(webhook.preset_note.clone()), error: None,
                Segmented {
                    label: "Signature",
                    items: preset_items,
                    onpick: move |index: usize| {
                        if let Some(preset) = presets.get(index) {
                            input(WebhookInput::PresetSelected(*preset));
                        }
                    },
                }
                if webhook.tolerance_applies {
                    div { class: "se-inline",
                        input {
                            class: "field number",
                            aria_label: "Timestamp window in seconds",
                            value: "{webhook.tolerance}",
                            oninput: move |e| input(WebhookInput::ToleranceChanged(e.value())),
                        }
                        span { class: "caption", "second timestamp window" }
                    }
                }
            }
            Prop { label: "Only when".to_owned(), note: Some(webhook.conditions_note.clone()), error: None,
                for condition in webhook.conditions.iter() {
                    Condition { key: "{condition.index}", condition: condition.clone() }
                }
                div { class: "se-inline",
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !webhook.can_add_condition,
                        onclick: move |_| input(WebhookInput::ConditionAdded),
                        "Add condition"
                    }
                }
            }
            Prop { label: "Dedupe by".to_owned(), note: Some(webhook.dedupe_note.clone()), error: None,
                Segmented {
                    label: "Dedupe key",
                    items: dedupe_items,
                    onpick: move |index: usize| {
                        if let Some(source) = dedupe_sources.get(index) {
                            input(WebhookInput::DedupeSourceSelected(*source));
                        }
                    },
                }
                if !dedupe_off {
                    input {
                        class: "field mono",
                        aria_label: "Dedupe key path",
                        placeholder: "X-GitHub-Delivery, or a body path such as id",
                        spellcheck: "false",
                        value: "{webhook.dedupe_path}",
                        oninput: move |e| input(WebhookInput::DedupePathChanged(e.value())),
                    }
                }
            }
            Prop {
                label: "Coalesce".to_owned(),
                note: Some("After one delivery starts a run, later ones inside this window are recorded as coalesced. 0 is off.".to_owned()),
                error: None,
                div { class: "se-inline",
                    input {
                        class: "field number",
                        aria_label: "Coalescing window in seconds",
                        value: "{webhook.coalesce}",
                        oninput: move |e| input(WebhookInput::CoalesceChanged(e.value())),
                    }
                    span { class: "caption", "seconds" }
                }
            }
            Prop {
                label: "Rate caps".to_owned(),
                note: Some("Deliveries over a cap are recorded as rate limited and start nothing.".to_owned()),
                error: webhook.config_error.clone(),
                div { class: "se-inline",
                    input {
                        class: "field number",
                        aria_label: "Deliveries per minute",
                        value: "{webhook.per_minute}",
                        oninput: move |e| input(WebhookInput::PerMinuteChanged(e.value())),
                    }
                    span { class: "caption", "a minute" }
                    input {
                        class: "field number",
                        aria_label: "Deliveries per hour",
                        value: "{webhook.per_hour}",
                        oninput: move |e| input(WebhookInput::PerHourChanged(e.value())),
                    }
                    span { class: "caption", "an hour" }
                }
            }
            Prop { label: "URL and secret".to_owned(), note: Some(webhook.endpoint_note.clone()), error: None,
                div { class: "se-inline",
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !webhook.can_rotate,
                        onclick: move |_| input(WebhookInput::RotateTapped(WebhookRotation::Token)),
                        "Rotate URL…"
                    }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !webhook.can_rotate,
                        onclick: move |_| input(WebhookInput::RotateTapped(WebhookRotation::Secret)),
                        "Rotate secret…"
                    }
                }
            }
            span { class: "caption", "{webhook.template_hint}" }
            Preview { webhook: webhook.clone() }
            if let Some(confirm) = webhook.rotate_confirm.clone() {
                Modal {
                    title: "Rotate",
                    small: true,
                    onclose: move |()| input(WebhookInput::RotateCancelled),
                    footer: rsx! {
                        button { class: "btn", "data-slot": "button", onclick: move |_| input(WebhookInput::RotateCancelled), "Cancel" }
                        button { class: "btn danger", "data-slot": "button", onclick: move |_| input(WebhookInput::RotateConfirmed), "{confirm.confirm_label}" }
                    },
                    p { class: "para", "{confirm.message}" }
                }
            }
        }
    }
}

#[component]
fn Condition(condition: WebhookConditionView) -> Element {
    let index = condition.index;
    let number = index + 1;
    let sources = [
        ot_app_core::domain::WebhookSource::Header,
        ot_app_core::domain::WebhookSource::Body,
    ];
    let operators = [
        ot_app_core::domain::WebhookOperator::Equals,
        ot_app_core::domain::WebhookOperator::Contains,
        ot_app_core::domain::WebhookOperator::Exists,
    ];
    let source_options = crate::automation_editor::choices(&condition.sources);
    let operator_options = crate::automation_editor::choices(&condition.operators);
    rsx! {
        div { class: "wh-cond", role: "group", aria_label: "Condition {number}",
            crate::automation_editor::Pick {
                label: "Condition source".to_owned(),
                options: source_options,
                onpick: move |value: String| {
                    if let Some(source) = sources.iter().find(|s| s.to_string() == value) {
                        input(WebhookInput::ConditionSourceSelected { index, source: *source });
                    }
                },
            }
            input {
                class: "field mono",
                aria_label: "Header name or body path",
                placeholder: "{condition.path_placeholder}",
                spellcheck: "false",
                value: "{condition.path}",
                oninput: move |e| input(WebhookInput::ConditionPathChanged { index, path: e.value() }),
            }
            crate::automation_editor::Pick {
                label: "Condition operator".to_owned(),
                options: operator_options,
                onpick: move |value: String| {
                    if let Some(operator) = operators.iter().find(|o| o.to_string() == value) {
                        input(WebhookInput::ConditionOperatorSelected { index, operator: *operator });
                    }
                },
            }
            if condition.shows_value {
                input {
                    class: "field",
                    aria_label: "Value",
                    placeholder: "value",
                    value: "{condition.value}",
                    oninput: move |e| input(WebhookInput::ConditionValueChanged { index, value: e.value() }),
                }
            }
            button {
                class: "btn",
                "data-slot": "button",
                aria_label: "Remove condition {number}",
                "data-tip": "Remove",
                onclick: move |_| input(WebhookInput::ConditionRemoved(index)),
                "✕"
            }
        }
    }
}

/// One value to copy: the URL or the secret.
#[component]
fn SecretLine(label: String, value: String) -> Element {
    let copied = value.clone();
    let name = label.clone();
    rsx! {
        div { class: "wh-secret",
            span { class: "caption wh-secret-label", "{label}" }
            code { class: "wh-secret-value", "{value}" }
            button {
                class: "btn",
                "data-slot": "button",
                aria_label: "Copy {label}",
                onclick: move |_| copy(&copied, &name),
                "Copy"
            }
        }
    }
}

/// The URL and secret, shown once.
#[component]
fn Reveal(reveal: WebhookRevealView) -> Element {
    rsx! {
        div { class: "wh-box wh-reveal", role: "status",
            span { class: "strong", "{reveal.title}" }
            if let Some(url) = reveal.url.clone() {
                SecretLine { label: "URL".to_owned(), value: url }
            }
            if let Some(secret) = reveal.secret.clone() {
                SecretLine { label: "Secret".to_owned(), value: secret }
            }
            span { class: "caption", "{reveal.note}" }
            div { class: "se-inline",
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    onclick: move |_| input(WebhookInput::RevealDismissed),
                    "{reveal.done_label}"
                }
            }
        }
    }
}

/// A sample request and the prompt it would give.
#[component]
fn Preview(webhook: WebhookEditorView) -> Element {
    let test = webhook.test.clone();
    rsx! {
        div { class: "wh-preview", aria_label: "Prompt preview",
            span { class: "se-label", "Preview with a sample request" }
            textarea {
                class: "field area mono",
                aria_label: "Sample payload",
                rows: "4",
                spellcheck: "false",
                value: "{test.payload}",
                oninput: move |e| input(WebhookInput::TestPayloadChanged(e.value())),
            }
            textarea {
                class: "field area mono",
                aria_label: "Sample headers",
                rows: "2",
                spellcheck: "false",
                placeholder: "X-GitHub-Event: pull_request",
                value: "{test.headers}",
                oninput: move |e| input(WebhookInput::TestHeadersChanged(e.value())),
            }
            if let Some(reason) = &test.disabled_reason {
                span { class: "caption", "{reason}" }
            } else if test.testing {
                span { class: "caption", "Rendering…" }
            }
            if let Some(verdict) = &test.verdict {
                span { class: "row-status {tone(test.verdict_tone)}", "{verdict}" }
            }
            FieldError { text: test.error.clone() }
            if let Some(prompt) = &test.prompt {
                pre { class: "wh-prompt", "{prompt}" }
            }
        }
    }
}

// ---- the detail's Deliveries tab -----------------------------------------------------------

/// The Deliveries tab: the recorded requests with their outcomes, and the one picked in full.
#[component]
pub fn DeliveriesTab(tab: AutomationDeliveriesTabView) -> Element {
    rsx! {
        div { class: "caption muted wh-note", "{tab.note}" }
        if let Some(error) = &tab.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        if tab.rows.is_empty() {
            if let Some(message) = &tab.empty_message {
                Empty { text: message.clone() }
            } else if tab.loading {
                span { class: "spinner", "Loading…" }
            }
        } else {
            div { class: "wh-deliveries",
                div { class: "sched-runs", role: "table", aria_label: "Deliveries",
                    div { class: "wh-delivery sched-run-head", role: "row",
                        span { role: "columnheader", "When" }
                        span { role: "columnheader", "Outcome" }
                    }
                    for row in tab.rows.iter() {
                        DeliveryRow { key: "{row.id}", row: row.clone() }
                    }
                }
                if let Some(detail) = tab.detail.clone() {
                    DeliveryDetail { detail }
                }
            }
        }
    }
}

#[component]
fn DeliveryRow(row: AutomationDeliveryRowView) -> Element {
    let id = row.id.clone();
    rsx! {
        button {
            class: if row.selected { "wh-delivery open selected" } else { "wh-delivery open" },
            role: "row",
            "data-row": "delivery",
            aria_pressed: "{row.selected}",
            onclick: move |_| send(Intent::AutomationDetail {
                input: AutomationDetailInput::SelectDelivery { id: id.clone() },
            }),
            span { class: "sched-run-when", role: "cell", "{row.when_label}" }
            span { class: "wh-delivery-result", role: "cell",
                span { class: "row-status {tone(row.tone)}", "{row.outcome_label}" }
                if let Some(reason) = &row.reason {
                    span { class: "caption muted wh-delivery-reason", title: "{reason}", "{reason}" }
                }
            }
        }
    }
}

#[component]
fn DeliveryDetail(detail: AutomationDeliveryDetailView) -> Element {
    rsx! {
        section { class: "wh-detail", aria_label: "Delivery",
            div { class: "wh-detail-head",
                span { class: "row-status {tone(detail.tone)}", "{detail.outcome_label}" }
                span { class: "caption", "{detail.received_label}" }
                if let Some(chat_id) = detail.chat_id.clone() {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        "data-row": "delivery-run",
                        onclick: move |_| open_chat(Some(chat_id.clone())),
                        "Open the run's thread"
                    }
                }
                if let Some(open) = detail.open_run.clone() {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        "data-tab": tab_attr(&open.intent),
                        onclick: move |_| send(open.intent.clone()),
                        "{open.label}"
                    }
                }
            }
            if let Some(reason) = &detail.reason {
                span { class: "caption", "{reason}" }
            }
            h4 { class: "se-section-title", "Headers" }
            if detail.headers.is_empty() {
                span { class: "caption", "No headers were kept." }
            } else {
                dl { class: "wh-headers",
                    for header in detail.headers.iter() {
                        dt { key: "{header.name}", "{header.name}" }
                        dd { "{header.value}" }
                    }
                }
            }
            h4 { class: "se-section-title", "Payload" }
            if let Some(payload) = &detail.payload {
                pre { class: "wh-prompt", "{payload}" }
            } else if let Some(note) = &detail.payload_note {
                span { class: "caption", "{note}" }
            }
            // A command has neither: it reads the delivery itself.
            if let Some(prompt) = &detail.prompt {
                h4 { class: "se-section-title", "Prompt" }
                pre { class: "wh-prompt", "{prompt}" }
            } else if let Some(note) = &detail.prompt_note {
                h4 { class: "se-section-title", "Prompt" }
                span { class: "caption", "{note}" }
            }
        }
    }
}
