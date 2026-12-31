//! One command run of an automation (plan 735b50a9), drawn in place of its automation's detail: its
//! status, trigger and duration, why it ended as it did, its questions, its steps with what each
//! printed, its log as it grows, the threads its script started and the event that started it.
//! Cancel, Resume and Start over ride in the shell's route toolbar. [`RunQuestionCard`] is also the
//! Needs-you panel's. Every label, flag and reason comes from the model.

use dioxus::prelude::*;
use ot_app_core::{
    CommandQuestionView, CommandRunInput, CommandRunView, CommandStepView, Intent, Tone,
};

use crate::chat_list::open_chat;
use crate::common::{Dot, Empty, Pill, send, tone};
use crate::open_in_tab::tab_attr;
use crate::request_card::Ticked;
use crate::shell::ScreenBanner;

/// How far from its end (in pixels) the log may be scrolled and still follow new output.
const BOTTOM_SLACK: f64 = 24.0;

fn input(input: CommandRunInput) {
    send(Intent::CommandRun { input });
}

#[component]
pub(crate) fn CommandRunScreen(view: CommandRunView) -> Element {
    if view.not_found {
        return rsx! { Empty { text: "That run no longer exists." } };
    }
    if view.loading {
        return rsx! {
            div { class: "screen", span { class: "spinner", "Loading…" } }
        };
    }
    rsx! {
        div { class: "screen sched-detail crun", "data-text-menu": "true",
            ScreenBanner { banner: view.banner.clone(), tone: Tone::Danger }
            Head { view: view.clone() }
            if let Some(notice) = &view.notice {
                div { class: "sched-warning {tone(notice.tone)}", role: "status",
                    div { class: "sched-warning-text",
                        div { class: "sched-warning-title", "{notice.title}" }
                        if !notice.message.is_empty() {
                            div { class: "crun-message", "{notice.message}" }
                        }
                    }
                }
            }
            if let Some(note) = &view.blocked_note {
                div { class: "caption muted", role: "note", "{note}" }
            }
            for question in view.questions.iter() {
                RunQuestionCard { key: "{question.name}", view: question.clone() }
            }
            section { class: "crun-section", aria_label: "Steps",
                h3 { class: "crun-title", "Steps" }
                if let Some(note) = &view.steps_note {
                    div { class: "caption muted", Ticked { text: note.clone() } }
                } else {
                    ol { class: "crun-list",
                        for step in view.steps.iter() {
                            Step { key: "{step.name}", step: step.clone() }
                        }
                    }
                }
            }
            Log { view: view.clone() }
            if !view.threads.is_empty() {
                section { class: "crun-section", aria_label: "Threads it started",
                    h3 { class: "crun-title", "Threads it started" }
                    ul { class: "crun-list",
                        for thread in view.threads.iter() {
                            li { key: "{thread.chat_id}", class: "crun-item",
                                button {
                                    class: "crun-row",
                                    "data-tab": tab_attr(&Intent::OpenChat { chat_id: Some(thread.chat_id.clone()) }),
                                    onclick: {
                                        let chat_id = thread.chat_id.clone();
                                        move |_| open_chat(Some(chat_id.clone()))
                                    },
                                    Dot { tone: thread.tone, active: thread.tone == Tone::Active }
                                    span { class: "crun-name", "{thread.title}" }
                                    span { class: "row-status {tone(thread.tone)}", "{thread.state_label}" }
                                    span { class: "caption crun-when", "{thread.when_label}" }
                                }
                            }
                        }
                    }
                }
            }
            section { class: "crun-section", aria_label: "Event",
                h3 { class: "crun-title", "Event" }
                if let Some(note) = &view.event_note {
                    div { class: "caption muted", Ticked { text: note.clone() } }
                }
                if let Some(event) = &view.event {
                    pre { class: "wh-prompt selectable", "{event}" }
                }
            }
        }
    }
}

#[component]
fn Head(view: CommandRunView) -> Element {
    let facts: Vec<String> = [
        Some(view.trigger_label.clone()),
        Some(view.when_label.clone()),
        view.duration_label.as_ref().map(|d| format!("Ran {d}")),
        view.exit_label.clone(),
    ]
    .into_iter()
    .flatten()
    .filter(|fact| !fact.is_empty())
    .collect();
    rsx! {
        section { class: "plan-head sched-detail-head",
            div { class: "title-row",
                h2 { class: "h2 plan-title", title: "{view.automation_name}", "{view.automation_name}" }
                Pill { label: view.status_label.clone(), tone: view.tone }
            }
            div { class: "plan-meta", {facts.join(" · ")} }
            pre { class: "sched-command selectable", "{view.command}" }
            if let Some(path) = &view.checkout_path {
                div { class: "caption mono muted crun-path", "{path}" }
            }
        }
    }
}

/// One step; one that finished and printed something opens to what it printed.
#[component]
fn Step(step: CommandStepView) -> Element {
    let name = step.name.clone();
    let cells = rsx! {
        Dot { tone: step.tone, active: step.running }
        span { class: "crun-name",
            span { "{step.name}" }
            if let Some(command) = &step.command {
                span { class: "caption mono crun-command", title: "{command}", "{command}" }
            }
        }
        span { class: "row-status {tone(step.tone)}", "{step.state_label}" }
        span { class: "caption crun-when", "{step.when_label}" }
    };
    rsx! {
        li { class: "crun-item",
            if step.can_open {
                button {
                    class: "crun-row",
                    aria_expanded: "{step.open}",
                    "data-tip": if step.open { "Hide its output" } else { "Show its output" },
                    onclick: move |_| input(CommandRunInput::ToggleStep { name: name.clone() }),
                    {cells}
                }
            } else {
                div { class: "crun-row", {cells} }
            }
            if step.open {
                div { class: "crun-output",
                    if let Some(note) = &step.output_note {
                        div { class: "caption muted", Ticked { text: note.clone() } }
                    }
                    if let Some(output) = &step.output {
                        pre { class: "wh-prompt selectable", "{output}" }
                    }
                }
            }
        }
    }
}

/// Scroll the log to its end, now and once more a moment later: the page may take up the new text
/// only after this script has run, and an ended run's log never grows again to correct it.
fn scroll_log_to_end() {
    document::eval(
        "const end = () => { const el = document.getElementById('crun-log'); if (el) el.scrollTop = el.scrollHeight; };
         end(); setTimeout(end, 60);",
    );
}

/// The log. It stays at its end while it grows, until the user scrolls up; scrolling back down, or
/// Follow, takes it up again.
#[component]
fn Log(view: CommandRunView) -> Element {
    let mut follow = use_signal(|| true);
    let length = view.log.len();
    use_effect(use_reactive!(|length| {
        if length > 0 && follow() {
            scroll_log_to_end();
        }
    }));
    rsx! {
        section { class: "crun-section", aria_label: "Log",
            div { class: "crun-log-head",
                h3 { class: "crun-title", "Log" }
                if view.log_live {
                    Pill { label: "Live", tone: Tone::Success }
                }
                span { class: "spacer" }
                if view.can_load_earlier_log {
                    button {
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        onclick: move |_| {
                            follow.set(false);
                            input(CommandRunInput::LoadEarlierLog);
                        },
                        "Load earlier"
                    }
                }
                if view.log_live && !follow() {
                    button {
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        onclick: move |_| follow.set(true),
                        "Follow"
                    }
                }
            }
            if let Some(note) = &view.log_note {
                div { class: "caption muted", Ticked { text: note.clone() } }
            }
            if !view.log.is_empty() {
                pre {
                    id: "crun-log",
                    class: "crun-log selectable",
                    tabindex: "0",
                    aria_label: "The command's output",
                    onmounted: move |_| {
                        if *follow.peek() {
                            scroll_log_to_end();
                        }
                    },
                    onscroll: move |event| {
                        let data = event.data();
                        let from_end = f64::from(data.scroll_height()) - f64::from(data.client_height())
                            - data.scroll_top();
                        let at_end = from_end <= BOTTOM_SLACK;
                        if at_end != *follow.peek() {
                            follow.set(at_end);
                        }
                    },
                    "{view.log}"
                }
            }
        }
    }
}

/// A run's question: its choices, by number key too, with an optional note; once it is over, the
/// answer. In the run's own view and in the Needs-you panel.
#[component]
pub(crate) fn RunQuestionCard(view: CommandQuestionView) -> Element {
    let mut note = use_signal(String::new);
    if !view.open {
        return rsx! {
            div { class: "crun-answered", role: "group", aria_label: "Question from the command",
                div { class: "question-text", "{view.question}" }
                if let Some(outcome) = &view.outcome {
                    div { class: "caption muted", "{outcome}" }
                }
                if let Some(note) = &view.answer_note {
                    div { class: "crun-message", "{note}" }
                }
            }
        };
    }
    rsx! {
        div { class: "perm-card question-card", role: "group", aria_label: "Question from the command",
            div { class: "perm-title",
                span { "{view.heading}" }
                span { class: "spacer" }
                if !view.waiting_label.is_empty() {
                    span { class: "caption perm-waiting", role: "timer", "{view.waiting_label}" }
                }
            }
            div { class: "question-text", "{view.question}" }
            label { class: "ny-reply caption crun-note", "{view.note_label}",
                textarea {
                    class: "field ny-reply-field",
                    rows: "2",
                    placeholder: "{view.note_placeholder}",
                    disabled: !view.can_answer,
                    value: "{note}",
                    oninput: move |event| note.set(event.value()),
                    // The page's own keys stay out of the field, the number keys among them.
                    onkeydown: move |event| event.stop_propagation(),
                }
            }
            div { class: "ny-options", role: "group", aria_label: "Answers",
                for option in view.options.iter() {
                    button {
                        key: "{option.index}",
                        class: "ny-option",
                        disabled: !view.can_answer,
                        "data-key": option.key_hint.clone().unwrap_or_default(),
                        onclick: {
                            let (run_id, name, choice) =
                                (view.run_id.clone(), view.name.clone(), option.label.clone());
                            move |_| {
                                let text = note.peek().trim().to_owned();
                                send(Intent::AnswerRunQuestion {
                                    run_id: run_id.clone(),
                                    name: name.clone(),
                                    choice: choice.clone(),
                                    note: (!text.is_empty()).then_some(text),
                                });
                            }
                        },
                        if let Some(key) = &option.key_hint {
                            kbd { class: "key-hint", "{key}" }
                        }
                        span { class: "ny-option-label", "{option.label}" }
                    }
                }
            }
            if let Some(reason) = &view.disabled_reason {
                span { class: "caption perm-sending", "{reason}" }
            } else {
                span { class: "caption perm-keys",
                    "{view.key_hint}"
                    if let Some(deadline) = &view.deadline_label {
                        " · {deadline}"
                    }
                }
            }
        }
    }
}
