//! Settings › Diagnostics (OT plan 01a2d21b), over app-core's `diagnostics` model: resources,
//! processes, recent failures, the live log, traces and the trace export.

use dioxus::prelude::*;
use ot_app_core::charts::TimeSeriesChart;
use ot_app_core::{
    AgentFeedbackPanelView, DiagnosticsExportView, DiagnosticsInput, DiagnosticsLevel,
    DiagnosticsRange, DiagnosticsView, Intent,
};

use crate::agent_feedback::AgentFeedbackSection;
use crate::common::{Banner, Modal, Pill, Segmented, send, tone};
use crate::settings_rows::{RowButton, RowButtonKind, SettingsSection};
use crate::usage::{VIEW, path_data};

fn diagnostics(input: DiagnosticsInput) {
    send(Intent::Diagnostics { input });
}

#[component]
pub fn DiagnosticsPage(
    view: DiagnosticsView,
    agent_feedback: Option<AgentFeedbackPanelView>,
) -> Element {
    if let Some(why) = &view.unavailable {
        return rsx! {
            Privacy {}
            SettingsSection { title: "Diagnostics".to_owned(), padded: true,
                p { class: "para", role: "status", "{why}" }
            }
            if let Some(feedback) = agent_feedback {
                AgentFeedbackSection { view: feedback }
            }
        };
    }
    rsx! {
        if let Some(notice) = &view.notice {
            Banner { text: notice.clone(), tone: ot_app_core::Tone::Warning }
        }
        Privacy {}
        Resources { view: view.clone() }
        Processes { view: view.clone() }
        Failures { view: view.clone() }
        Logs { view: view.clone() }
        Traces { view: view.clone() }
        Export { view: view.export.clone() }
        if let Some(feedback) = agent_feedback {
            AgentFeedbackSection { view: feedback }
        }
        if let Some(confirm) = &view.confirm_stop {
            Modal {
                title: confirm.title.clone(),
                small: true,
                onclose: |()| diagnostics(DiagnosticsInput::CancelStop),
                footer: rsx! {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: |_| diagnostics(DiagnosticsInput::CancelStop),
                        "Cancel"
                    }
                    button {
                        class: "btn danger",
                        "data-slot": "button",
                        "data-action": "confirm-stop-process",
                        onclick: |_| diagnostics(DiagnosticsInput::ConfirmStop),
                        "Stop"
                    }
                },
                p { class: "para", "{confirm.message}" }
            }
        }
    }
}

/// What leaves this computer for OpenThrottle's makers. docs/diagnostics.md lists what `otd` does
/// contact; keep the two true.
#[component]
fn Privacy() -> Element {
    rsx! {
        SettingsSection { title: "Privacy".to_owned(), padded: true,
            p { class: "para",
                "OpenThrottle sends no usage data, crash reports or logs to its makers. Traces are exported only to an address you give, here or in OpenTelemetry's environment variables. A report an agent writes about OpenThrottle is filed, as a public GitHub issue, only when you approve it."
            }
            p { class: "para muted",
                "It still connects to other services, such as GitHub for updates and your agents' providers. docs/diagnostics.md in OpenThrottle's repository lists them."
            }
        }
    }
}

/// One series over time. The summary beside it says what the picture shows.
#[component]
fn LoadChart(chart: TimeSeriesChart, label: String, summary: String) -> Element {
    let drawn = chart.series.iter().any(|series| !series.line.is_empty());
    rsx! {
        div { class: "diag-chart",
            div { class: "diag-chart-head",
                span { class: "ws-row-title", "{label}" }
                span { class: "muted", "{summary}" }
            }
            if drawn {
                div { class: "usage-chart",
                    div { class: "usage-yaxis diag-yaxis", "aria-hidden": "true",
                        for tick in chart.y_ticks.iter() {
                            span {
                                key: "{tick.label}",
                                class: "usage-ytick",
                                top: "{tick.y * 100.0}%",
                                "{tick.label}"
                            }
                        }
                    }
                    div { class: "usage-plot",
                        div { class: "usage-plot-area diag-plot", role: "img", aria_label: "{summary}",
                            svg {
                                view_box: "0 0 {VIEW} {VIEW}",
                                preserve_aspect_ratio: "none",
                                "aria-hidden": "true",
                                for tick in chart.y_ticks.iter() {
                                    line {
                                        key: "{tick.label}",
                                        class: "usage-grid",
                                        x1: "0",
                                        x2: "{VIEW}",
                                        y1: "{tick.y * VIEW}",
                                        y2: "{tick.y * VIEW}",
                                    }
                                }
                                for series in chart.series.iter() {
                                    g { key: "{series.key}", class: "diag-series",
                                        if !series.area.is_empty() {
                                            path { class: "usage-area", d: "{path_data(&series.area)}" }
                                        }
                                        path { class: "usage-line", d: "{path_data(&series.line)}" }
                                    }
                                }
                            }
                        }
                        div { class: "usage-xaxis", "aria-hidden": "true",
                            for label in chart.x_labels.iter() {
                                span {
                                    key: "{label.index}",
                                    class: "usage-xtick",
                                    left: "{label.x * 100.0}%",
                                    "{label.label}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Resources(view: DiagnosticsView) -> Element {
    let items = view
        .ranges
        .iter()
        .zip(DiagnosticsRange::ALL)
        .map(|(label, range)| (label.clone(), range == view.range))
        .collect::<Vec<_>>();
    rsx! {
        SettingsSection {
            title: "Resources".to_owned(),
            description: "Kept for a day, and starts again when OpenThrottle restarts.".to_owned(),
            padded: true,
            action: rsx! {
                Segmented {
                    label: "Time range",
                    items,
                    onpick: |index: usize| {
                        if let Some(range) = DiagnosticsRange::ALL.get(index) {
                            diagnostics(DiagnosticsInput::SetRange { range: *range });
                        }
                    },
                }
            },
            LoadChart {
                chart: view.cpu_chart.clone(),
                label: "CPU",
                summary: view.cpu_summary.clone(),
            }
            LoadChart {
                chart: view.memory_chart.clone(),
                label: "Memory",
                summary: view.memory_summary.clone(),
            }
        }
    }
}

#[component]
fn Processes(view: DiagnosticsView) -> Element {
    rsx! {
        SettingsSection { title: "Processes".to_owned(), padded: true,
            if let Some(note) = &view.processes_note {
                p { class: "para muted", "{note}" }
            }
            if !view.processes.is_empty() {
                div { class: "usage-table-wrap",
                    table { class: "usage-table", aria_label: "Processes, heaviest first",
                        thead {
                            tr {
                                th { scope: "col", "Program" }
                                th { scope: "col", class: "num", "CPU" }
                                th { scope: "col", class: "num", "Memory" }
                                th { scope: "col", span { class: "visually-hidden", "Stop" } }
                            }
                        }
                        tbody {
                            for row in view.processes.iter() {
                                {
                                    let (pid, started_at_ms) = (row.pid, row.started_at_ms);
                                    rsx! {
                                        tr { key: "{pid}-{started_at_ms}",
                                            td {
                                                "{row.program}"
                                                div { class: "caption muted", "{row.purpose}" }
                                            }
                                            td { class: "num", "{row.cpu}" }
                                            td { class: "num", "{row.memory}" }
                                            td { class: "num",
                                                button {
                                                    r#type: "button",
                                                    class: "btn danger",
                                                    "data-slot": "button",
                                                    "data-action": "stop-process",
                                                    aria_label: "{row.stop_label}",
                                                    disabled: !view.can_stop,
                                                    title: view.stop_disabled_reason.clone().unwrap_or_default(),
                                                    onclick: move |_| diagnostics(DiagnosticsInput::AskStop { pid, started_at_ms }),
                                                    "Stop"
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

#[component]
fn Failures(view: DiagnosticsView) -> Element {
    rsx! {
        SettingsSection { title: "Recent failures".to_owned(), padded: true,
            if let Some(note) = &view.failures_note {
                p { class: "para muted", "{note}" }
            }
            ul { class: "diag-list diag-failures", aria_label: "Recent failures",
                for (index, row) in view.failures.iter().enumerate() {
                    li {
                        key: "{row.kind}-{row.name}",
                        "data-source": if row.from_log { "log" } else { "span" },
                        button {
                            r#type: "button",
                            class: "diag-failure",
                            "data-action": "show-failure",
                            title: "{row.action_label}",
                            onclick: move |_| {
                                diagnostics(DiagnosticsInput::ShowFailure {
                                    index: u32::try_from(index).unwrap_or(u32::MAX),
                                });
                            },
                            Pill { label: row.kind.clone(), tone: row.tone }
                            span { class: "diag-failure-name", "{row.name}" }
                            span { class: "muted", "{row.count} · {row.last_seen}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Logs(view: DiagnosticsView) -> Element {
    let levels = view
        .levels
        .iter()
        .zip(DiagnosticsLevel::ALL_LEVELS)
        .map(|(label, level)| (label.clone(), level == view.level))
        .collect::<Vec<_>>();
    // The filter's text, sent as it is typed; a failure pressed above fills it.
    let mut draft = use_signal(|| view.text.clone());
    let text = view.text.clone();
    use_effect(use_reactive!(|text| {
        if *draft.peek() != text {
            draft.set(text);
        }
    }));
    rsx! {
        SettingsSection { title: "Logs".to_owned(), padded: true,
            div { class: "diag-toolbar",
                Segmented {
                    label: "Log level",
                    items: levels,
                    onpick: |index: usize| {
                        if let Some(level) = DiagnosticsLevel::ALL_LEVELS.get(index) {
                            diagnostics(DiagnosticsInput::SetLevel { level: *level });
                        }
                    },
                }
                input {
                    r#type: "search",
                    class: "field",
                    "data-action": "log-filter",
                    aria_label: "Filter log lines by text",
                    placeholder: "Filter by text, then press Return",
                    spellcheck: false,
                    autocomplete: "off",
                    value: "{draft}",
                    oninput: move |event| {
                        draft.set(event.value());
                        // Clearing the field needs no Return.
                        if event.value().is_empty() {
                            diagnostics(DiagnosticsInput::SetText { text: String::new() });
                        }
                    },
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            diagnostics(DiagnosticsInput::SetText { text: draft() });
                        }
                    },
                    onblur: move |_| diagnostics(DiagnosticsInput::SetText { text: draft() }),
                }
            }
            div { class: "diag-toolbar",
                span { class: "muted diag-status", role: "status", "{view.logs_status}" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    "data-action": "pause-log",
                    aria_pressed: "{view.paused}",
                    onclick: |_| diagnostics(DiagnosticsInput::TogglePause),
                    if view.paused { "Resume" } else { "Pause" }
                }
                RowButton {
                    label: "Copy",
                    enabled: !view.logs.is_empty(),
                    onclick: |()| diagnostics(DiagnosticsInput::Copy),
                }
                if view.can_reveal {
                    RowButton {
                        label: "Show in Finder",
                        onclick: |()| diagnostics(DiagnosticsInput::Reveal),
                    }
                }
            }
            div { class: "diag-log", role: "region", tabindex: "0", aria_label: "Log lines, newest first",
                ul { class: "diag-list",
                    for (index, line) in view.logs.iter().enumerate() {
                        li { key: "{view.logs.len() - index}", class: "diag-line {tone(line.tone)}",
                            span { class: "muted", "{line.time} " }
                            span { class: "diag-level", "{line.level} " }
                            span { class: "muted", "{line.target}: " }
                            "{line.message}"
                        }
                    }
                }
                if view.can_older {
                    div { class: "actions",
                        RowButton {
                            label: "Show older",
                            onclick: |()| diagnostics(DiagnosticsInput::Older),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Traces(view: DiagnosticsView) -> Element {
    rsx! {
        SettingsSection {
            title: "Traces".to_owned(),
            description: "Over the time range chosen under Resources.".to_owned(),
            padded: true,
            if let Some(note) = &view.traces_note {
                p { class: "para muted", "{note}" }
            }
            if !view.traces.is_empty() {
                div { class: "usage-table-wrap",
                    table { class: "usage-table", aria_label: "Latency and failure rate by kind of work",
                        thead {
                            tr {
                                th { scope: "col", "Span" }
                                th { scope: "col", class: "num", "Count" }
                                th { scope: "col", class: "num", "Failed" }
                                th { scope: "col", class: "num", "p50" }
                                th { scope: "col", class: "num", "p95" }
                                th { scope: "col", class: "num", "Max" }
                            }
                        }
                        tbody {
                            for row in view.traces.iter() {
                                tr { key: "{row.name}",
                                    td { "{row.name}" }
                                    td { class: "num", "{row.count}" }
                                    td { class: "num", "{row.failed}" }
                                    td { class: "num", "{row.p50}" }
                                    td { class: "num", "{row.p95}" }
                                    td { class: "num", "{row.max}" }
                                }
                            }
                        }
                    }
                }
            }
            if !view.slowest.is_empty() {
                h4 { class: "diag-subhead", "Slowest spans" }
                div { class: "usage-table-wrap",
                    table { class: "usage-table", aria_label: "Slowest spans",
                        thead {
                            tr {
                                th { scope: "col", "Span" }
                                th { scope: "col", "Started" }
                                th { scope: "col", "Outcome" }
                                th { scope: "col", class: "num", "Took" }
                            }
                        }
                        tbody {
                            for (index, row) in view.slowest.iter().enumerate() {
                                tr { key: "{index}",
                                    td {
                                        "{row.name}"
                                        div { class: "caption muted", "{row.detail}" }
                                    }
                                    td { "{row.time}" }
                                    td { Pill { label: row.outcome.clone(), tone: row.tone } }
                                    td { class: "num", "{row.duration}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Export(view: DiagnosticsExportView) -> Element {
    let url = view.url.clone();
    let mut draft = use_signal(|| url.clone());
    use_effect(use_reactive!(|url| draft.set(url)));
    rsx! {
        SettingsSection {
            title: "OpenTelemetry export".to_owned(),
            description: "Send traces to your own OTLP receiver. Nothing is sent to us.".to_owned(),
            padded: true,
            label { class: "field-label", r#for: "diag-export-url", "Address" }
            div { class: "diag-toolbar diag-export",
                input {
                    id: "diag-export-url",
                    r#type: "text",
                    class: "field",
                    placeholder: "http://localhost:4318",
                    spellcheck: false,
                    autocomplete: "off",
                    value: "{draft}",
                    disabled: !view.can_edit,
                    aria_describedby: "diag-export-status",
                    aria_invalid: view.error.is_some(),
                    oninput: move |event| draft.set(event.value()),
                    // Return, or leaving the field after changing it.
                    onchange: move |event| {
                        diagnostics(DiagnosticsInput::SetExportUrl { url: event.value() });
                    },
                }
                RowButton {
                    label: if view.testing { "Testing…" } else { "Test" },
                    kind: RowButtonKind::Primary,
                    enabled: view.can_test,
                    reason: "Enter an address first.".to_owned(),
                    onclick: |()| diagnostics(DiagnosticsInput::TestExport),
                }
            }
            if let Some(variable) = &view.locked_by {
                p { class: "para muted", "Set by {variable} in OpenThrottle's environment." }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: ot_app_core::Tone::Danger }
            }
            p { id: "diag-export-status", class: "para {tone(view.status_tone)}", role: "status",
                "{view.status}"
            }
            if let Some(result) = &view.result {
                Banner { text: result.clone(), tone: view.result_tone }
            }
        }
    }
}
