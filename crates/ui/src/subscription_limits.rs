//! What is left of each subscription (plan 01a2d21c): the Usage page's Limits view, and the card
//! `/usage-limits` opens above the composer. app-core (`ot_app_core::subscription_limits`) decides every
//! word.

use dioxus::prelude::*;
use ot_app_core::subscription_limits::{
    LimitWindowView, LimitsAccountView, LimitsGroupView, LimitsNoteView, LimitsQuestionView,
    SubscriptionLimitsInput, SubscriptionLimitsView,
};
use ot_app_core::{Intent, LimitsCardView};

use crate::common::{Empty, ICON_REFRESH, Icon, send, tone};
use crate::composer::focus_field;
use crate::settings_rows::{RowButton, RowButtonKind};

fn input(input: SubscriptionLimitsInput) {
    send(Intent::SubscriptionLimits { input });
}

/// History or Limits: what the Usage page shows.
#[component]
pub(crate) fn UsageViewSwitch(limits: bool) -> Element {
    rsx! {
        div { class: "segmented usage-view", role: "radiogroup", aria_label: "View",
            for (label , on) in [("History", false), ("Limits", true)] {
                button {
                    key: "{label}",
                    r#type: "button",
                    class: if on == limits { "seg selected" } else { "seg" },
                    role: "radio",
                    aria_checked: "{on == limits}",
                    onclick: move |_| input(SubscriptionLimitsInput::Show { limits: on }),
                    "{label}"
                }
            }
        }
    }
}

/// Refresh, and whether something is being read.
#[component]
pub(crate) fn LimitsRefresh(view: SubscriptionLimitsView) -> Element {
    let tip = view
        .refresh_disabled_reason
        .clone()
        .unwrap_or_else(|| "Ask again. Each agent is asked at most every 5 minutes".to_owned());
    rsx! {
        div { class: "plans-toolbar-actions",
            span { class: "issues-synced", role: "status",
                if let Some(label) = &view.reading_label {
                    "{label}"
                }
            }
            button {
                r#type: "button",
                class: "btn toolbar-btn limits-refresh",
                "data-slot": "button",
                // Never `disabled`: the press itself would drop the keyboard.
                aria_disabled: "{!view.can_refresh}",
                "data-tip": "{tip}",
                aria_label: "Refresh limits",
                onclick: move |_| {
                    if view.can_refresh {
                        input(SubscriptionLimitsInput::Refresh);
                    }
                },
                Icon { d: ICON_REFRESH }
                span { class: "usage-rescan-label", "Refresh" }
            }
        }
    }
}

/// The Limits view under the page's header.
#[component]
pub(crate) fn LimitsMain(view: SubscriptionLimitsView) -> Element {
    rsx! {
        div { class: "screen usage-main limits",
            for question in view.questions.iter() {
                Question { key: "{question.id}", view: question.clone() }
            }
            if !view.machines.is_empty() {
                div { class: "limits-machines", role: "status",
                    for note in view.machines.iter() {
                        Note { key: "{note.text}", note: note.clone() }
                    }
                }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            }
            for group in view.groups.iter() {
                Group { key: "{group.id}", group: group.clone() }
            }
            if let Some(note) = &view.silent_note {
                p { class: "caption limits-silent", "{note}" }
            }
        }
    }
}

#[component]
pub(crate) fn Note(note: LimitsNoteView) -> Element {
    rsx! {
        p { class: "limits-note {tone(note.tone)}", "{note.text}" }
    }
}

#[component]
fn Question(view: LimitsQuestionView) -> Element {
    let answer = |allowed: bool| {
        let (machine, agent) = (view.machine.clone(), view.agent.clone());
        move |()| {
            input(SubscriptionLimitsInput::Answered {
                machine: machine.clone(),
                agent: agent.clone(),
                allowed,
            });
        }
    };
    rsx! {
        section {
            class: "usage-card usage-consent",
            aria_label: "{view.title}",
            "data-limits": "{view.id}",
            h2 { class: "usage-card-title", "{view.title}" }
            p { class: "usage-consent-message", "{view.message}" }
            if let Some(error) = &view.error {
                div { role: "alert", span { class: "ws-error", "{error}" } }
            }
            div { class: "usage-consent-actions",
                RowButton {
                    label: view.allow_label.clone(),
                    kind: RowButtonKind::Primary,
                    enabled: view.enabled,
                    reason: view.disabled_reason.clone(),
                    onclick: answer(true),
                }
                RowButton {
                    label: view.deny_label.clone(),
                    enabled: view.enabled,
                    reason: view.disabled_reason.clone(),
                    onclick: answer(false),
                }
            }
        }
    }
}

#[component]
fn Group(group: LimitsGroupView) -> Element {
    rsx! {
        section { class: "limits-group", aria_label: "{group.label}", "data-group": "{group.id}",
            h2 { class: "usage-card-title", "{group.label}" }
            if !group.accounts.is_empty() {
                ul { class: "limits-accounts",
                    for account in group.accounts.iter() {
                        li { key: "{account.id}", class: "usage-card limits-account",
                            Account { account: account.clone(), machines: true }
                        }
                    }
                }
            }
            for note in group.notes.iter() {
                Note { key: "{note.text}", note: note.clone() }
            }
        }
    }
}

/// One account: who it is, a bar per window, and when that was read.
#[component]
fn Account(account: LimitsAccountView, machines: bool) -> Element {
    rsx! {
        div { class: "limits-who",
            h3 { class: "limits-title", "{account.title}" }
            if let Some(plan) = &account.plan {
                span { class: "tag", "{plan}" }
            }
        }
        if machines {
            p { class: "caption",
                "{account.machines}"
                if let Some(source) = &account.source {
                    " · {source}"
                }
            }
        } else if let Some(source) = &account.source {
            p { class: "caption", "{source}" }
        }
        if !account.windows.is_empty() {
            ul { class: "limits-windows",
                for window in account.windows.iter() {
                    li { key: "{window.id}", Window { window: window.clone() } }
                }
            }
        }
        if let Some(credits) = &account.credits {
            div { class: "limits-window",
                p { class: "limits-credits", "{credits}" }
                if let Some(note) = &account.credits_note {
                    p { class: "caption", "{note}" }
                }
            }
        }
        if let Some(problem) = &account.problem {
            p { class: "limits-note t-warning", "{problem}" }
        }
        if let Some(read) = &account.read_label {
            p { class: "caption", "{read}" }
        }
    }
}

/// One window. The bar reads out everything beside it, so the words are hidden from a screen reader.
#[component]
fn Window(window: LimitWindowView) -> Element {
    let now = window.percent_left.map(|left| format!("{left:.0}"));
    let width = window.percent_left.unwrap_or_default();
    rsx! {
        div { class: "limits-window {tone(window.tone)}",
            div { class: "limits-window-head", aria_hidden: "true",
                span { class: "limits-window-label", "{window.label}" }
                if let Some(state) = &window.state_label {
                    span { class: "limits-state", "{state}" }
                }
                span { class: "limits-left", "{window.left_label}" }
            }
            if window.percent_left.is_some() {
                div {
                    class: "limits-bar",
                    role: "meter",
                    aria_label: "{window.label}",
                    aria_valuemin: "0",
                    aria_valuemax: "100",
                    aria_valuenow: now,
                    aria_valuetext: "{window.spoken}",
                    div { class: "limits-bar-fill", width: "{width}%" }
                }
            } else {
                span { class: "visually-hidden", "{window.label}: {window.spoken}" }
            }
            if let Some(reset) = &window.reset_label {
                div {
                    class: "caption limits-reset",
                    aria_hidden: "true",
                    title: window.reset_at_label.clone().unwrap_or_default(),
                    "{reset}"
                }
            }
        }
    }
}

/// `/usage-limits`: the limits of the thread's agent, above the composer.
#[component]
pub(crate) fn LimitsCard(card: LimitsCardView) -> Element {
    let can_refresh = card.can_refresh;
    let close = move || {
        input(SubscriptionLimitsInput::CloseCard);
        focus_field();
    };
    rsx! {
        section {
            class: "limits-card",
            aria_label: "{card.title}",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    close();
                }
            },
            div { class: "limits-card-head",
                h2 { class: "limits-card-title", "{card.title}" }
                button {
                    r#type: "button",
                    class: "link limits-card-refresh",
                    aria_disabled: "{!can_refresh}",
                    onclick: move |_| {
                        if can_refresh {
                            input(SubscriptionLimitsInput::RefreshCard);
                        }
                    },
                    "Refresh"
                }
                button {
                    r#type: "button",
                    class: "link limits-card-close",
                    onclick: move |_| close(),
                    "Close"
                }
            }
            // Always here, so that a screen reader hears what arrives in it.
            div { role: "status", class: "limits-card-status",
                if let Some(label) = &card.reading_label {
                    span { class: "caption", "{label}" }
                }
                if let Some(note) = &card.note {
                    Note { note: note.clone() }
                }
            }
            for account in card.accounts.iter() {
                div { key: "{account.id}", class: "limits-account",
                    Account { account: account.clone(), machines: false }
                }
            }
        }
    }
}
