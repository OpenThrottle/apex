//! The run: a facts strip, the shared task rail and the output grouped by task. The title-bar
//! toolbar (breadcrumb, Copy output, Open worktree, Resume or Cancel) comes from app-core's
//! `AppView::toolbar`, so this screen draws only its body.

use dioxus::prelude::*;
use ot_app_core::agent_preview::AgentTabsSlot;
use ot_app_core::{
    BlockNoticeView, FactView, Intent, OutputBlockView, OutputLineView, RacesView, RecoverView,
    RunView, Tone,
};

use crate::agent_preview::{AgentTabsWatch, DockedPreview};
use crate::common::{Dot, Modal, Pill, Wide, send};
use crate::open_in_tab::tab_attr;
use crate::shell::ScreenBanner;
use crate::task_rail::TaskRail;

/// How far from the bottom (in pixels) the output may be and still count as "at the bottom".
const BOTTOM_SLACK: f64 = 24.0;

#[component]
pub fn RunScreen(view: RunView) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    let (live_label, live_tone) = if view.is_live {
        ("Live", Tone::Success)
    } else {
        ("Offline", Tone::Warning)
    };
    rsx! {
        div { class: "screen run", "data-text-menu": "true",
            div { class: "run-status",
                Pill { label: view.run_status_label.clone(), tone: view.run_tone }
                Pill { label: live_label, tone: live_tone }
                if view.loading {
                    span { class: "run-status-note", "Loading…" }
                }
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            Facts { facts: view.facts.clone() }
            // A running run's agent tabs (plan 01a27bad), docked here: never floating.
            if let Some(run_id) = view.run_id.clone().filter(|_| view.is_running) {
                AgentTabsWatch {
                    key: "{run_id}",
                    slot: AgentTabsSlot::Run,
                    owner_id: run_id.clone(),
                    pane_shown: true,
                }
                if let Some(agent) = view.agent_tabs.docked.clone() {
                    div { class: "run-agent-tabs",
                        DockedPreview { view: agent, slot: AgentTabsSlot::Run, owner_id: run_id.clone() }
                    }
                }
            }
            div { class: "run-body",
                TaskRail {
                    inline: None,
                    view: view.rail.clone(),
                    title: "Tasks",
                    open: view.rail_open,
                    onclose: move |()| send(Intent::SetRunRailOpen { open: false }),
                    onselect: move |task_id: String| send(Intent::SelectRunTask { task_id }),
                    head: None,
                }
                Output { view: view.clone(), wide }
            }
        }
        if let Some(close_out) = &view.close_out {
            Modal {
                title: close_out.heading.clone(),
                small: true,
                onclose: move |()| send(Intent::CancelCloseOutRun),
                footer: rsx! {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: close_out.closing,
                        onclick: move |_| send(Intent::CancelCloseOutRun),
                        "{close_out.cancel_label}"
                    }
                    for choice in close_out.choices.iter() {
                        {
                            let intent = choice.intent.clone();
                            rsx! {
                                button {
                                    key: "{choice.label}",
                                    class: "btn",
                                    "data-slot": "button",
                                    disabled: !choice.enabled(),
                                    "data-tip": choice.disabled_reason.clone().unwrap_or_default(),
                                    onclick: move |_| send(intent.clone()),
                                    "{choice.label}"
                                }
                            }
                        }
                    }
                },
                p { class: "para", "{close_out.message}" }
            }
        }
        if let Some(recover) = &view.recover {
            RecoverDialog { recover: recover.clone() }
        }
    }
}

/// "Mark recovered": asks for the pull request a failed run's work shipped as, then settles the
/// run Completed. The number is checked in app-core; Return confirms.
#[component]
fn RecoverDialog(recover: RecoverView) -> Element {
    let tip = recover.confirm_disabled_reason.clone().unwrap_or_default();
    rsx! {
        Modal {
            title: recover.heading.clone(),
            small: true,
            onclose: move |()| send(Intent::CancelMarkRunRecovered),
            footer: rsx! {
                if recover.recovering {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: recover.recovering,
                    onclick: move |_| send(Intent::CancelMarkRunRecovered),
                    "{recover.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !recover.can_confirm,
                    "data-tip": "{tip}",
                    onclick: move |_| send(Intent::ConfirmMarkRunRecovered),
                    "{recover.confirm_label}"
                }
            },
            div { class: "form",
                p { class: "para", "{recover.message}" }
                label { class: "form-field",
                    span { class: "field-label", "{recover.label}" }
                    input {
                        r#type: "text",
                        class: "field",
                        inputmode: "numeric",
                        placeholder: "{recover.placeholder}",
                        initial_value: "{recover.draft}",
                        disabled: recover.recovering,
                        spellcheck: false,
                        onmounted: move |event| async move {
                            let _ = event.set_focus(true).await;
                        },
                        oninput: move |event| send(Intent::SetRecoverPrNumber { text: event.value() }),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                send(Intent::ConfirmMarkRunRecovered);
                            }
                        },
                    }
                }
                if let Some(error) = &recover.error {
                    div { class: "caption danger", "{error}" }
                }
            }
        }
    }
}

/// The strip of facts under the toolbar.
#[component]
fn Facts(facts: Vec<FactView>) -> Element {
    rsx! {
        dl { class: "run-facts",
            for fact in facts.iter() {
                div { key: "{fact.label}", class: "run-fact",
                    dt { class: "run-fact-label", "{fact.label}" }
                    dd {
                        class: if fact.tone != Tone::Neutral { "run-fact-value {crate::common::tone(fact.tone)} toned" } else if fact.muted { "run-fact-value muted" } else if fact.mono { "run-fact-value mono" } else { "run-fact-value" },
                        if let Some(url) = &fact.url {
                            {
                                let url = url.clone();
                                rsx! {
                                    button {
                                        class: "link run-fact-link",
                                        onclick: move |_| send(Intent::OpenUrl { url: url.clone() }),
                                        "{fact.value}"
                                    }
                                }
                            }
                        } else {
                            "{fact.value}"
                        }
                    }
                    if let Some(detail) = &fact.detail {
                        dd { class: "run-fact-detail", "{detail}" }
                    }
                }
            }
        }
    }
}

/// The output pane: its controls, then a block per task.
#[component]
fn Output(view: RunView, wide: bool) -> Element {
    let follow = view.follow;
    let shown = view.log_lines.len();
    // Keep the newest line in view while Follow is on: after every render that changes the lines,
    // and when Follow is switched on.
    use_effect(use_reactive!(|follow, shown| {
        if follow {
            document::eval(
                "const el = document.getElementById('run-output'); if (el) el.scrollTop = el.scrollHeight;",
            );
        }
        let _ = shown;
    }));
    let plan_id = view.plan_id.clone();
    rsx! {
        section { class: "run-output", aria_label: "Run output",
            div { class: "run-output-bar",
                if !wide {
                    button {
                        class: "btn run-bar-btn",
                        "data-slot": "button",
                        onclick: move |_| send(Intent::SetRunRailOpen { open: true }),
                        "Tasks"
                    }
                }
                span { class: "run-output-title", "Output" }
                div { class: "segmented run-scope", role: "group", aria_label: "Output of",
                    button {
                        class: if view.task_only { "seg" } else { "seg selected" },
                        aria_pressed: "{!view.task_only}",
                        onclick: move |_| send(Intent::SetRunTaskOnly { task_only: false }),
                        "All tasks"
                    }
                    button {
                        class: if view.task_only { "seg selected" } else { "seg" },
                        aria_pressed: "{view.task_only}",
                        disabled: !view.can_scope_task,
                        "data-tip": if view.can_scope_task { "" } else { "Select a task in the list" },
                        onclick: move |_| send(Intent::SetRunTaskOnly { task_only: true }),
                        "{view.task_scope_label}"
                    }
                }
                label { class: "run-find",
                    input {
                        class: "run-find-input",
                        r#type: "search",
                        aria_label: "Find in output",
                        placeholder: "Find in output",
                        value: "{view.find}",
                        oninput: move |e| send(Intent::SetRunFind { query: e.value() }),
                    }
                    if !view.find.is_empty() {
                        span { class: "run-find-count", "{view.find_matches}" }
                    }
                }
                button {
                    class: if follow { "btn run-bar-btn pressed" } else { "btn run-bar-btn" },
                    "data-slot": "button",
                    aria_pressed: "{follow}",
                    onclick: move |_| send(Intent::SetRunFollow { follow: !follow }),
                    "Follow"
                }
            }
            div {
                id: "run-output",
                class: "run-output-scroll",
                onscroll: move |e| {
                    let data = e.data();
                    let from_bottom = f64::from(data.scroll_height()) - f64::from(data.client_height())
                        - data.scroll_top();
                    // Scrolling up leaves Follow; only a user's scroll can move away from the bottom.
                    if follow && from_bottom > BOTTOM_SLACK {
                        send(Intent::SetRunFollow { follow: false });
                    }
                },
                if view.log_hidden > 0 {
                    div { class: "run-hidden", "… {view.log_hidden} earlier lines" }
                }
                if !view.races.is_empty() {
                    RacePanel { races: view.races.clone(), plan_id: plan_id.clone() }
                }
                for block in view.blocks.iter() {
                    Block {
                        key: "{block.task_id.clone().unwrap_or_default()}{block.heading}",
                        plan_id: plan_id.clone(),
                        block: block.clone(),
                    }
                }
                if let Some(message) = &view.output_message {
                    div { class: "empty", "{message}" }
                }
            }
        }
    }
}

/// The plan's races: per driver/model win rate and cost, then each raced task's candidates, their
/// scores and the pick.
#[component]
fn RacePanel(races: RacesView, plan_id: String) -> Element {
    rsx! {
        section { class: "race-panel", aria_label: "Races",
            header { class: "race-head",
                span { class: "race-title", "Races" }
                span { class: "race-summary", "{races.summary}" }
            }
            table { class: "race-table", aria_label: "Win rate and cost per driver",
                thead {
                    tr {
                        th { "Driver / model" }
                        th { class: "num", "Raced" }
                        th { class: "num", "Won" }
                        th { class: "num", "Win rate" }
                        th { class: "num", "Cost" }
                        th { class: "num", "Avg per run" }
                    }
                }
                tbody {
                    for driver in races.drivers.iter() {
                        tr { key: "{driver.label}",
                            td { class: "race-label", "{driver.label}" }
                            td { class: "num", "{driver.entered}" }
                            td { class: "num", "{driver.wins}" }
                            td { class: "num", "{driver.win_rate}" }
                            td { class: "num", "{driver.cost}" }
                            td { class: "num", "{driver.average_cost}" }
                        }
                    }
                }
            }
            for (at , race) in races.races.iter().enumerate() {
                article { key: "{at}", class: "race-card",
                    header { class: "race-card-head",
                        {
                            let task_id = race.task_id.clone();
                            let plan_id = plan_id.clone();
                            rsx! {
                                if let Some(task_id) = task_id {
                                    button {
                                        class: "run-block-title",
                                        "data-tab": tab_attr(&Intent::OpenTask { plan_id: plan_id.clone(), task_id: task_id.clone() }),
                                        onclick: move |_| send(Intent::OpenTask {
                                            plan_id: plan_id.clone(),
                                            task_id: task_id.clone(),
                                        }),
                                        "{race.heading}"
                                    }
                                } else {
                                    span { class: "run-block-title plain", "{race.heading}" }
                                }
                            }
                        }
                        span { class: "race-verdict {crate::common::tone(race.verdict_tone)}", "{race.verdict}" }
                        span { class: "race-cost", "{race.cost}" }
                    }
                    if let Some(detail) = &race.detail {
                        div { class: "race-detail", "{detail}" }
                    }
                    for candidate in race.candidates.iter() {
                        div {
                            key: "{candidate.label}",
                            class: if candidate.winner { "race-candidate winner" } else { "race-candidate" },
                            span { class: "race-label", "{candidate.label}" }
                            if candidate.winner {
                                span { class: "race-badge", "Winner" }
                            }
                            span { class: "race-fact {crate::common::tone(candidate.outcome_tone)}", "{candidate.outcome}" }
                            span { class: "race-fact {crate::common::tone(candidate.validation_tone)}", "{candidate.validation}" }
                            span { class: "race-fact", "{candidate.diff}" }
                            span { class: "race-fact", "{candidate.cost}" }
                            span { class: "race-fact", "{candidate.time}" }
                        }
                    }
                }
            }
        }
    }
}

/// One task's output under its header; a task with none says so in the header.
#[component]
fn Block(plan_id: String, block: OutputBlockView) -> Element {
    let stalled = block.notice.is_some();
    rsx! {
        article { class: if stalled { "run-block stalled" } else { "run-block" },
            header { class: "run-block-head",
                if block.task_id.is_some() {
                    Dot { tone: block.tone, active: block.is_active }
                }
                if let Some(task_id) = &block.task_id {
                    {
                        let task_id = task_id.clone();
                        rsx! {
                            button {
                                class: "run-block-title",
                                "data-tab": tab_attr(&Intent::OpenTask { plan_id: plan_id.clone(), task_id: task_id.clone() }),
                                onclick: move |_| send(Intent::OpenTask {
                                    plan_id: plan_id.clone(),
                                    task_id: task_id.clone(),
                                }),
                                "{block.heading}"
                            }
                        }
                    }
                } else {
                    span { class: "run-block-title plain", "{block.heading}" }
                }
                if let Some(empty) = &block.empty_label {
                    span { class: "run-block-empty", "{empty}" }
                }
                if let Some(status) = &block.status_label {
                    span { class: "run-block-status {crate::common::tone(block.tone)}", "{status}" }
                }
            }
            if let Some(notice) = &block.notice {
                Notice { notice: notice.clone() }
            }
            if !block.lines.is_empty() {
                div { class: "run-block-lines",
                    for (at , line) in block.lines.iter().enumerate() {
                        Line { key: "{at}", line: line.clone() }
                    }
                }
            }
        }
    }
}

#[component]
pub(crate) fn Line(line: OutputLineView) -> Element {
    rsx! {
        div { class: "run-line",
            for (at , segment) in line.segments.iter().enumerate() {
                if segment.hit {
                    mark { key: "{at}", "{segment.text}" }
                } else {
                    span { key: "{at}", "{segment.text}" }
                }
            }
        }
    }
}

/// The stalled task's reason and the way to resume it.
#[component]
fn Notice(notice: BlockNoticeView) -> Element {
    rsx! {
        div { class: "run-notice {crate::common::tone(notice.tone)}",
            div { class: "run-notice-text",
                span { class: "run-notice-title", "{notice.title}" }
                span { class: "run-notice-message", "{notice.message}" }
            }
            if let Some(action) = &notice.action {
                {
                    let intent = action.intent.clone();
                    rsx! {
                        button {
                            class: "btn",
                            "data-slot": "button",
                            disabled: !action.enabled(),
                            "data-tip": action.disabled_reason.clone().unwrap_or_default(),
                            onclick: move |_| send(intent.clone()),
                            "{action.label}"
                        }
                    }
                }
            }
        }
    }
}
