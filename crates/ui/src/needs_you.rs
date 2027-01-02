//! The Needs-you panel of the threads list: one thread, or one command run's question, that waits
//! on the user at a time, with its
//! question and numbered options or its permission request, what the agent did before it asked,
//! a free-text reply and Open thread. Which thread, every label, key and disabled reason come from
//! the `NeedsYouView`; this file draws it and sends the intents. The number keys are the request
//! card's own (`data-key` on the buttons inside a `.perm-card`, pressed by the page's key
//! listener), and `N` steps to the next thread (the same listener, only while this panel is on
//! the page).

use dioxus::prelude::*;
use ot_app_core::{
    Intent, NeedsYouAutomationView, NeedsYouOptionView, NeedsYouPermissionView,
    NeedsYouQuestionView, NeedsYouReplyView, NeedsYouRequestView, NeedsYouView, StepDirection,
};

use crate::command_run::RunQuestionCard;
use crate::common::{Icon, send};
use crate::open_in_tab::tab_attr;
use crate::request_card::Ticked;

const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";
const ICON_CHEVRON: &str = "M9 5l7 7-7 7";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";

/// The panel. `sheet`: it is the body of a sheet on a narrow window and carries a close button;
/// `onhide` collapses the column or closes the sheet.
#[component]
pub(crate) fn NeedsYouPanel(panel: NeedsYouView, sheet: bool, onhide: EventHandler<()>) -> Element {
    // A run's question opens the run; a delegated chat's request opens it beside its parent (plan
    // 01a29ab9).
    let open_thread = match (panel.run.clone(), panel.parent_chat_id.clone()) {
        (Some(run), _) => Intent::OpenAutomationRun {
            automation_id: run.automation_id,
            run_id: run.run_id,
        },
        (None, Some(parent)) => Intent::OpenChatBeside {
            chat_id: panel.chat_id.clone(),
            parent_chat_id: Some(parent),
        },
        (None, None) => Intent::OpenChat {
            chat_id: Some(panel.chat_id.clone()),
        },
    };
    let open_title = open_thread.clone();
    rsx! {
        div { class: "ny-panel", aria_label: "{panel.title}",
            div { class: "ny-head",
                h2 { class: "h2", "{panel.title}" }
                span { class: "caption ny-position", aria_live: "polite", "{panel.position}" }
                div { class: "ny-step", role: "group", aria_label: "Step through what needs you",
                    button {
                        class: "icon-btn",
                        disabled: !panel.can_step,
                        aria_label: "{panel.previous_label}",
                        "data-tip": "{panel.previous_label}",
                        onclick: move |_| send(Intent::NeedsYouStep { direction: StepDirection::Previous }),
                        Icon { d: ICON_UP }
                    }
                    button {
                        class: "icon-btn",
                        disabled: !panel.can_step,
                        aria_label: "{panel.next_label}",
                        aria_keyshortcuts: "{panel.next_key}",
                        "data-tip": "{panel.next_label} ({panel.next_key})",
                        onclick: move |_| send(Intent::NeedsYouStep { direction: StepDirection::Next }),
                        Icon { d: ICON_DOWN }
                    }
                }
                button {
                    class: "icon-btn ny-hide",
                    aria_label: if sheet { "Close" } else { "Hide the panel" },
                    "data-tip": if sheet { "Close" } else { "Hide the panel" },
                    onclick: move |_| onhide.call(()),
                    if sheet {
                        Icon { d: ICON_CLOSE }
                    } else {
                        Icon { d: ICON_CHEVRON }
                    }
                }
            }
            div { class: "ny-body",
                div { class: "ny-thread",
                    button {
                        class: "link ny-title",
                        "data-tip": "{panel.open_label}",
                        "data-tab": tab_attr(&open_title),
                        onclick: move |_| send(open_title.clone()),
                        "{panel.thread_title}"
                    }
                    span { class: "caption",
                        {
                            [panel.project.clone(), Some(panel.agent.clone())]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" \u{b7} ")
                        }
                    }
                    if let Some(branch) = &panel.branch {
                        span { class: "caption mono", "{branch}" }
                    }
                }
                match &panel.request {
                    NeedsYouRequestView::Loading => rsx! {
                        div { class: "spinner caption", "Loading\u{2026}" }
                    },
                    NeedsYouRequestView::Question { view } => rsx! {
                        QuestionRequest { key: "{view.request_id}", view: view.clone() }
                    },
                    NeedsYouRequestView::Permission { view } => rsx! {
                        PermissionRequest { key: "{view.request_id}", view: view.clone() }
                    },
                    NeedsYouRequestView::RunQuestion { view } => rsx! {
                        RunQuestionCard { key: "{view.run_id}/{view.name}", view: view.clone() }
                    },
                    NeedsYouRequestView::OpenToAnswer { text, reason } => rsx! {
                        div { class: "ny-open",
                            if !text.is_empty() {
                                div { "{text}" }
                            }
                            div { class: "caption", "{reason}" }
                        }
                    },
                }
                if let Some(before) = &panel.before {
                    div { class: "ny-before",
                        span { class: "ny-before-title", "Before it asked" }
                        span { class: "caption", "{before}" }
                    }
                }
            }
            div { class: "ny-foot",
                if let Some(reply) = &panel.reply {
                    Reply { key: "{reply.request_id}", reply: reply.clone() }
                }
                div { class: "ny-actions",
                    button {
                        class: "btn",
                        "data-slot": "button",
                        "data-tab": tab_attr(&open_thread),
                        onclick: move |_| send(open_thread.clone()),
                        "{panel.open_label}"
                    }
                }
            }
        }
    }
}

#[component]
fn QuestionRequest(view: NeedsYouQuestionView) -> Element {
    let request_id = view.request_id.clone();
    let numbered = view.options.iter().any(|o| o.key_hint.is_some());
    rsx! {
        div { class: "perm-card question-card", role: "group", aria_label: "Question from the agent",
            div { class: "perm-title",
                span { "{view.title}" }
                span { class: "spacer" }
                if !view.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{view.waiting_label}" }
                }
            }
            if let Some(header) = &view.header {
                span { class: "caption", "{header}" }
            }
            div { class: "question-text", "{view.question}" }
            div { class: "ny-options", role: "group", aria_label: "Options",
                for option in view.options.iter() {
                    QuestionOption {
                        key: "{option.index}",
                        request_id: request_id.clone(),
                        option: option.clone(),
                        enabled: view.can_answer,
                    }
                }
            }
            if numbered {
                span { class: "caption perm-keys", "{view.key_hint}" }
            }
            if let Some(reason) = &view.disabled_reason {
                span { class: "caption perm-sending", "{reason}" }
            }
        }
    }
}

#[component]
fn QuestionOption(request_id: String, option: NeedsYouOptionView, enabled: bool) -> Element {
    let index = option.index;
    rsx! {
        button {
            class: "ny-option",
            disabled: !enabled,
            "data-tip": option.description.clone().unwrap_or_default(),
            "data-key": option.key_hint.clone().unwrap_or_default(),
            onclick: move |_| send(Intent::NeedsYouPick { request_id: request_id.clone(), index }),
            if let Some(key) = &option.key_hint {
                kbd { class: "key-hint", "{key}" }
            }
            span { class: "ny-option-label", "{option.label}" }
        }
    }
}

#[component]
fn PermissionRequest(view: NeedsYouPermissionView) -> Element {
    let (allow_id, always_id, deny_id, automation_id) = (
        view.request_id.clone(),
        view.request_id.clone(),
        view.request_id.clone(),
        view.request_id.clone(),
    );
    let repository_id = view.request_id.clone();
    rsx! {
        div { class: "perm-card", role: "group", aria_label: "Permission request",
            div { class: "perm-title",
                span { "{view.title}" }
                span { class: "spacer" }
                if !view.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{view.waiting_label}" }
                }
            }
            if !view.tool_name.is_empty() {
                crate::chat::RawToolName { name: view.tool_name.clone() }
            }
            if !view.command.is_empty() {
                pre { class: "perm-summary mono", "{view.command}" }
            }
            if !view.why.is_empty() {
                div { class: "caption perm-note", "{view.why}" }
            }
            if !view.push_hooks.is_empty() {
                div { class: "caption warn", "{view.push_hooks}" }
            }
            div { class: "perm-actions",
                if let Some(reason) = &view.disabled_reason {
                    span { class: "caption perm-sending", "{reason}" }
                }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !view.can_answer,
                    "data-key": "{view.allow_key}",
                    onclick: move |_| send(Intent::NeedsYouAllow { request_id: allow_id.clone() }),
                    "{view.allow_label}"
                    kbd { class: "key-hint", "{view.allow_key}" }
                }
                if !view.always_label.is_empty() {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !view.can_answer,
                        "data-key": "{view.always_key}",
                        onclick: move |_| send(Intent::NeedsYouAlwaysAllow { request_id: always_id.clone() }),
                        "{view.always_label}"
                        kbd { class: "key-hint", "{view.always_key}" }
                    }
                }
                if !view.repository_label.is_empty() {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !view.can_answer,
                        "data-key": "{view.repository_key}",
                        onclick: move |_| send(Intent::NeedsYouAlwaysAllowInRepository { request_id: repository_id.clone() }),
                        "{view.repository_label}"
                        kbd { class: "key-hint", "{view.repository_key}" }
                    }
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: !view.can_answer,
                    "data-key": "{view.deny_key}",
                    onclick: move |_| send(Intent::NeedsYouDeny { request_id: deny_id.clone() }),
                    "{view.deny_label}"
                    kbd { class: "key-hint", "{view.deny_key}" }
                }
            }
            if let Some(automation) = &view.automation {
                AutomationButton {
                    request_id: automation_id,
                    automation: automation.clone(),
                    can_answer: view.can_answer,
                }
            }
        }
    }
}

/// "Allow on every run of <automation>" (plan 01a2804e): one button with the entry it adds, no
/// picker. A full list shows it disabled with why; a command no entry can be made of shows only
/// the quiet reason.
#[component]
fn AutomationButton(
    request_id: String,
    automation: NeedsYouAutomationView,
    can_answer: bool,
) -> Element {
    if let Some(reason) = &automation.refused_reason {
        return rsx! {
            div { class: "caption perm-automation-refused", role: "note", "{reason}" }
        };
    }
    let enabled = can_answer && automation.can_choose;
    let tip = automation.disabled_reason.clone().unwrap_or_else(|| {
        format!(
            "Add {} to the automation's allowed commands",
            automation.entry
        )
    });
    rsx! {
        div { class: "ny-automation",
            button {
                class: "btn ny-automation-btn",
                "data-slot": "button",
                disabled: !enabled,
                "data-key": if enabled { automation.key.clone() } else { String::new() },
                "data-tip": "{tip}",
                onclick: move |_| send(Intent::NeedsYouAllowOnAutomation { request_id: request_id.clone() }),
                span { class: "ny-automation-label", "{automation.label}" }
                if !automation.entry.is_empty() {
                    code { class: "scope-pattern", "{automation.entry}" }
                }
                if !automation.key.is_empty() {
                    kbd { class: "key-hint", "{automation.key}" }
                }
            }
            if let Some(reason) = &automation.disabled_reason {
                span { class: "caption", "{reason}" }
            } else if let Some(widened) = &automation.widened {
                span { class: "caption", Ticked { text: widened.clone() } }
            }
        }
    }
}

/// The free-text reply. Its text is kept here until it is sent; a new request is a new
/// component (its key), so an old draft never answers the next request.
#[component]
fn Reply(reply: NeedsYouReplyView) -> Element {
    let mut text = use_signal(String::new);
    let request_id = reply.request_id.clone();
    let can_send = reply.can_send && !text().trim().is_empty();
    let mut submit = move || {
        let value = text.peek().trim().to_owned();
        if reply.can_send && !value.is_empty() {
            send(Intent::NeedsYouReply {
                request_id: request_id.clone(),
                text: value,
            });
            text.set(String::new());
        }
    };
    let mut on_key = submit.clone();
    rsx! {
        label { class: "ny-reply caption", "{reply.label}",
            textarea {
                class: "field ny-reply-field",
                rows: "3",
                aria_label: "Reply to the thread",
                placeholder: "{reply.placeholder}",
                disabled: !reply.can_send,
                "data-tip": reply.disabled_reason.clone().unwrap_or_default(),
                value: "{text}",
                oninput: move |event| text.set(event.value()),
                onkeydown: move |event| {
                    // The page's own keys stay out of the field; Cmd/Ctrl+Enter sends.
                    event.stop_propagation();
                    let mods = event.modifiers();
                    if event.key() == Key::Enter && (mods.meta() || mods.ctrl()) {
                        event.prevent_default();
                        on_key();
                    }
                },
            }
        }
        div { class: "ny-send",
            button {
                class: "btn primary",
                "data-slot": "button",
                disabled: !can_send,
                onclick: move |_| submit(),
                "{reply.send_label}"
            }
        }
    }
}
