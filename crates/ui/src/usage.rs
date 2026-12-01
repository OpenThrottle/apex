//! Usage: what the agents cost and how many tokens they used, drawn from `UsageScreenView`.
//!
//! The chart is inline SVG in the unit viewport of `ot-charts`: the path commands are written out
//! as SVG path data as they are (`viewBox="0 0 1 1"`, non-scaling strokes), so the geometry is the
//! chart model's and nothing is computed here. Y labels sit beside it as text so they stay crisp.

use std::fmt::Write as _;

use dioxus::prelude::*;
use ot_app_core::charts::{PathCommand, ProportionBar, TimeSeriesChart};
use ot_app_core::{Intent, UsageProviderRowView, UsageScreenView};

use crate::common::{Empty, now_ms, relative_time, send};
use crate::shell::ScreenBanner;

/// SVG path data for plain chart commands in the unit viewport.
fn path_data(commands: &[PathCommand]) -> String {
    let mut d = String::new();
    for command in commands {
        let _ = match command {
            PathCommand::MoveTo { x, y } => write!(d, "M{x:.5} {y:.5}"),
            PathCommand::LineTo { x, y } => write!(d, "L{x:.5} {y:.5}"),
            PathCommand::CubicTo {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => write!(d, "C{c1x:.5} {c1y:.5} {c2x:.5} {c2y:.5} {x:.5} {y:.5}"),
            PathCommand::Close => write!(d, "Z"),
        };
        d.push(' ');
    }
    d
}

/// The CSS colour of a design token such as `chart-claude`.
fn token_color(token: &str) -> String {
    format!("var(--ot-color-{token})")
}

/// A series' colour: its provider's token, else the neutral "other" one.
fn series_color(providers: &[UsageProviderRowView], key: &str) -> String {
    providers.iter().find(|row| row.key == key).map_or_else(
        || token_color("chart-other"),
        |row| token_color(&row.color_token),
    )
}

/// The tone variable of a cost-by-type segment.
fn segment_color(key: &str) -> &'static str {
    match key {
        "input" => "var(--ot-color-tone-active)",
        "cacheRead" => "var(--ot-color-tone-success)",
        "cacheWrite" => "var(--ot-color-tone-warning)",
        _ => "var(--ot-color-tone-neutral)",
    }
}

#[component]
pub fn UsageScreen(view: UsageScreenView) -> Element {
    let mut show_estimate = use_signal(|| false);
    let refresh_tip = if view.can_refresh {
        "Scan the agents' transcripts again".to_owned()
    } else {
        view.refresh_disabled_reason.clone().unwrap_or_default()
    };
    let has_data = view.empty_message.is_none();
    rsx! {
        div { class: "screen usage",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "usage-controls",
                div { class: "segmented", role: "radiogroup", aria_label: "Range",
                    for choice in view.ranges.iter() {
                        {
                            let range = choice.range;
                            rsx! {
                                button {
                                    key: "{choice.label}",
                                    class: if choice.selected { "seg selected" } else { "seg" },
                                    role: "radio",
                                    aria_checked: "{choice.selected}",
                                    onclick: move |_| send(Intent::SetUsageRange { range }),
                                    "{choice.label}"
                                }
                            }
                        }
                    }
                }
                div { class: "segmented", role: "radiogroup", aria_label: "Metric",
                    for choice in view.metrics.iter() {
                        {
                            let metric = choice.metric;
                            rsx! {
                                button {
                                    key: "{choice.label}",
                                    class: if choice.selected { "seg selected" } else { "seg" },
                                    role: "radio",
                                    aria_checked: "{choice.selected}",
                                    onclick: move |_| send(Intent::SetUsageMetric { metric }),
                                    "{choice.label}"
                                }
                            }
                        }
                    }
                }
                select {
                    class: "input usage-provider",
                    aria_label: "Provider",
                    onchange: move |e| {
                        let value = e.value();
                        send(Intent::SetUsageProvider {
                            provider: (!value.is_empty()).then_some(value),
                        });
                    },
                    option { value: "", selected: view.provider.is_none(), "All providers" }
                    for row in view.providers.iter() {
                        option {
                            key: "{row.key}",
                            value: "{row.key}",
                            selected: view.provider.as_deref() == Some(row.key.as_str()),
                            "{row.label}"
                        }
                    }
                }
                button {
                    class: "btn",
                    disabled: !view.can_refresh,
                    title: "{refresh_tip}",
                    onclick: move |_| send(Intent::RefreshUsage),
                    if view.loading { "Scanning…" } else { "Refresh" }
                }
            }
            if !view.can_refresh && let Some(reason) = &view.refresh_disabled_reason {
                div { class: "caption", "{reason}" }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            }
            if has_data {
                section { class: "card pad usage-headline",
                    div { class: "usage-total",
                        span { class: "usage-value", "{view.headline}" }
                        if view.estimated {
                            button {
                                class: "usage-estimate",
                                title: view.estimate_note.clone().unwrap_or_default(),
                                aria_label: "Estimated from list prices",
                                aria_expanded: "{show_estimate()}",
                                onclick: move |_| show_estimate.toggle(),
                                "est."
                            }
                        }
                    }
                    div { class: "caption", "{view.sessions_label}" }
                    if let Some(note) = &view.headline_note {
                        div { class: "caption", "{note}" }
                    }
                    if show_estimate() && let Some(note) = &view.estimate_note {
                        div { class: "caption", "{note}" }
                    }
                    if let Some(ms) = view.last_scanned_at_ms {
                        div { class: "caption", "Scanned {relative_time(ms, now_ms())}" }
                    }
                }
                h3 { class: "section", "{view.chart_title}" }
                section { class: "card pad",
                    if let Some(note) = &view.chart_note {
                        div { class: "caption", "{note}" }
                    } else {
                        Chart { chart: view.chart.clone(), providers: view.providers.clone() }
                    }
                    if let Some(bar) = &view.cost_bar {
                        CostBar { bar: bar.clone() }
                    }
                }
                if !view.providers.is_empty() {
                    h3 { class: "section", "Providers" }
                    ul { class: "card list",
                        for row in view.providers.iter() {
                            ProviderRow { row: row.clone() }
                        }
                    }
                }
                if !view.tiles.is_empty() {
                    div { class: "usage-tiles",
                        for tile in view.tiles.iter() {
                            div { key: "{tile.key}", class: "card usage-tile",
                                div { class: "field-label", "{tile.label}" }
                                div { class: "usage-tile-value", "{tile.value}" }
                            }
                        }
                    }
                }
                div { class: "usage-breakdown-head",
                    h3 { class: "section", "{view.breakdown_title}" }
                    div { class: "segmented", role: "radiogroup", aria_label: "Breakdown",
                        for choice in view.breakdowns.iter() {
                            {
                                let breakdown = choice.breakdown;
                                rsx! {
                                    button {
                                        key: "{choice.label}",
                                        class: if choice.selected { "seg selected" } else { "seg" },
                                        role: "radio",
                                        aria_checked: "{choice.selected}",
                                        onclick: move |_| send(Intent::SetUsageBreakdown { breakdown }),
                                        "{choice.label}"
                                    }
                                }
                            }
                        }
                    }
                }
                section { class: "card usage-table-wrap",
                    table { class: "usage-table",
                        thead {
                            tr {
                                th { "" }
                                th { class: "num", "Input" }
                                th { class: "num", "Output" }
                                th { class: "num", "Cache" }
                                th { class: "num", "Cost" }
                                th { class: "num", "Sessions" }
                            }
                        }
                        tbody {
                            for row in view.breakdown_rows.iter() {
                                tr { key: "{row.id}",
                                    td { class: "usage-label", "{row.label}" }
                                    td { class: "num", "{row.input}" }
                                    td { class: "num", "{row.output}" }
                                    td { class: "num", "{row.cache}" }
                                    td { class: "num", "{row.cost}" }
                                    td { class: "num muted", "{row.sessions}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The time-series chart: grid and series as SVG, y labels beside it, x labels under it.
#[component]
fn Chart(chart: TimeSeriesChart, providers: Vec<UsageProviderRowView>) -> Element {
    if chart.series.iter().all(|series| series.line.is_empty()) {
        return rsx! {};
    }
    rsx! {
        div { class: "usage-chart",
            div { class: "usage-yaxis",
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
                svg {
                    view_box: "0 0 1 1",
                    preserve_aspect_ratio: "none",
                    role: "img",
                    "aria-label": "Usage over time",
                    for tick in chart.y_ticks.iter() {
                        line {
                            key: "{tick.label}",
                            class: "usage-grid",
                            x1: "0",
                            x2: "1",
                            y1: "{tick.y}",
                            y2: "{tick.y}",
                        }
                    }
                    for series in chart.series.iter() {
                        {
                            let color = series_color(&providers, &series.key);
                            rsx! {
                                g { key: "{series.key}", color: "{color}",
                                    if !series.area.is_empty() {
                                        path { class: "usage-area", d: "{path_data(&series.area)}" }
                                    }
                                    path { class: "usage-line", d: "{path_data(&series.line)}" }
                                }
                            }
                        }
                    }
                }
                div { class: "usage-xaxis",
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

/// Cost by token kind: one flex row of segments and a legend.
#[component]
fn CostBar(bar: ProportionBar) -> Element {
    rsx! {
        div { class: "usage-costbar",
            div { class: "field-label", "Cost by type" }
            div { class: "usage-bar",
                for segment in bar.segments.iter().filter(|segment| segment.width > 0.0) {
                    div {
                        key: "{segment.key}",
                        class: "usage-segment",
                        flex_grow: "{segment.width}",
                        background: "{segment_color(&segment.key)}",
                        title: "{segment.label}",
                    }
                }
            }
            div { class: "usage-legend",
                for segment in bar.segments.iter() {
                    span { key: "{segment.key}", class: "usage-legend-item",
                        span { class: "usage-swatch", background: "{segment_color(&segment.key)}" }
                        "{segment.label}"
                    }
                }
            }
        }
    }
}

/// One provider: clicking it filters to it, or clears the filter when it already is.
#[component]
fn ProviderRow(row: UsageProviderRowView) -> Element {
    let key = row.key.clone();
    let selected = row.selected;
    let color = token_color(&row.color_token);
    rsx! {
        li {
            button {
                class: if selected { "row compact selected" } else { "row compact" },
                aria_pressed: "{selected}",
                onclick: move |_| {
                    send(Intent::SetUsageProvider {
                        provider: if selected { None } else { Some(key.clone()) },
                    });
                },
                span { class: "usage-swatch", background: "{color}" }
                div { class: "row-main",
                    div { class: "row-title", "{row.label}" }
                    div { class: "usage-share",
                        div { class: "usage-share-fill", width: "{row.share * 100.0}%", background: "{color}" }
                    }
                    div { class: "row-sub", "{row.sessions} · {row.tokens}" }
                }
                div { class: "usage-row-value",
                    div { "{row.value}" }
                    div { class: "row-sub", "{row.share_label}" }
                }
            }
        }
    }
}
