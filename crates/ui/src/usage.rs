//! Usage: what the agents cost and how many tokens they used, drawn from `UsageScreenView`.
//!
//! The chart is inline SVG of the unit viewport of `ot-charts`, every coordinate times [`VIEW`]
//! (non-scaling strokes), so the geometry is the chart model's and only its unit changes here. Y
//! labels sit beside it as text so they stay crisp.
//!
//! Hover is the view model's too: the pointer's x becomes a fraction of the plot's width, the
//! chart turns that into a bucket (`nearest_index`), and the view hands back the hairline, the dots
//! and the tooltip with the side it opens on. Every overlay ignores the pointer, so the plot frame
//! is always the event's target and its offset is the pointer's x across the plot.

use std::fmt::Write as _;

use dioxus::prelude::*;
use ot_app_core::charts::{PathCommand, ProportionBar, TimeSeriesChart, TooltipSide};
use ot_app_core::{
    Intent, UnderlineTabView, UsageChartTooltipView, UsageCostLegendView, UsageCostTooltipView,
    UsageHoverStep, UsageMachinesView, UsageProviderRowView, UsageScreenView,
};

use crate::common::{Empty, ICON_REFRESH, Icon, Wide, now_ms, relative_time, send};
use crate::inspector::DetailLayout;
use crate::popover_list::UnderlineTabs;
use crate::shell::ScreenBanner;
use crate::subscription_limits::{LimitsMain, LimitsRefresh, Note, UsageViewSwitch};
use crate::usage_consent::UsageConsentCard;
use crate::usage_prices::{ModelPrices, open_prices};

/// The side of the chart's `viewBox`. Never 1: in a unit `viewBox` WKWebView does not draw the chart
/// again under a hairline or dot that moved, and a hole stays (`verify-app usage-hover-dark`). Most
/// likely it keeps the area to repaint in the SVG's own units, in steps of 1/64, where so thin a
/// strip becomes empty; a `transform` inside the SVG would then bring the holes back.
pub(crate) const VIEW: f64 = 1000.0;

/// SVG path data for plain chart commands, from the unit viewport to the `viewBox`.
pub(crate) fn path_data(commands: &[PathCommand]) -> String {
    let mut d = String::new();
    for command in commands {
        let _ = match command {
            PathCommand::MoveTo { x, y } => write!(d, "M{:.2} {:.2}", x * VIEW, y * VIEW),
            PathCommand::LineTo { x, y } => write!(d, "L{:.2} {:.2}", x * VIEW, y * VIEW),
            PathCommand::CubicTo {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => write!(
                d,
                "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                c1x * VIEW,
                c1y * VIEW,
                c2x * VIEW,
                c2y * VIEW,
                x * VIEW,
                y * VIEW
            ),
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
    let wide: Wide = use_context();
    let wide = wide.0();
    // The narrow window's inspector sheet: Providers and Cost by type.
    let mut sheet_open = use_signal(|| false);
    if let Some(limits) = &view.limits {
        return rsx! {
            div { class: "usage",
                div { class: "issues-head usage-head",
                    UsageViewSwitch { limits: true }
                    LimitsRefresh { view: limits.clone() }
                }
                LimitsMain { view: limits.clone() }
            }
        };
    }
    let has_data = view.empty_message.is_none();
    let inspector_open = has_data && (wide || sheet_open());
    rsx! {
        div { class: "usage",
            UsageHead { view: view.clone(), wide, onsheet: move |()| sheet_open.set(true) }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            DetailLayout {
                open: inspector_open,
                onclose: move |()| sheet_open.set(false),
                dock: rsx! {},
                inspector: rsx! {
                    UsageInspector { view: view.clone() }
                },
                UsageMain { view: view.clone() }
            }
            if let Some(prices) = &view.prices {
                ModelPrices { view: prices.clone() }
            }
        }
    }
}

/// The route header: range and metric, the provider filter, when the transcripts were last
/// scanned and Rescan.
#[component]
fn UsageHead(view: UsageScreenView, wide: bool, onsheet: EventHandler<()>) -> Element {
    let refresh_tip = if view.can_refresh {
        "Scan the agents' transcripts again".to_owned()
    } else {
        view.refresh_disabled_reason.clone().unwrap_or_default()
    };
    let has_data = view.empty_message.is_none();
    rsx! {
        div { class: "issues-head usage-head",
            UsageViewSwitch { limits: false }
            if let Some(machines) = &view.machines {
                MachinePicker { view: machines.clone() }
            }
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
                class: "field usage-provider",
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
            div { class: "plans-toolbar-actions",
                if view.loading {
                    span { class: "issues-synced", role: "status", "Scanning…" }
                } else if let Some(ms) = view.last_scanned_at_ms {
                    span { class: "issues-synced", "Scanned {relative_time(ms, now_ms())}" }
                }
                if !wide && has_data {
                    button {
                        r#type: "button",
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        aria_haspopup: "dialog",
                        onclick: move |_| onsheet.call(()),
                        "Providers"
                    }
                }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn usage-prices-open",
                    "data-slot": "button",
                    aria_haspopup: "dialog",
                    onclick: move |_| open_prices(None),
                    "Model prices"
                }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn usage-rescan",
                    "data-slot": "button",
                    disabled: !view.can_refresh || view.loading,
                    "data-tip": "{refresh_tip}",
                    aria_label: "Rescan",
                    onclick: move |_| send(Intent::RefreshUsage),
                    Icon { d: ICON_REFRESH }
                    span { class: "usage-rescan-label", "Rescan" }
                }
            }
        }
    }
}

/// Whose usage the page shows, when a machine is linked.
#[component]
fn MachinePicker(view: UsageMachinesView) -> Element {
    rsx! {
        select {
            class: "field usage-provider usage-machine",
            aria_label: "Machine",
            aria_describedby: "usage-machine-help",
            "data-tip": "{view.help}",
            onchange: move |event| send(Intent::SetUsageMachine { key: event.value() }),
            for choice in view.choices.iter() {
                option {
                    key: "{choice.key}",
                    value: "{choice.key}",
                    selected: choice.selected,
                    "{choice.label}"
                }
            }
        }
        span { id: "usage-machine-help", class: "visually-hidden", "{view.help}" }
    }
}

/// The main column: the headline and its stat strip, the chart, and the breakdown under its tabs.
#[component]
fn UsageMain(view: UsageScreenView) -> Element {
    let mut show_estimate = use_signal(|| false);
    let breakdowns: Vec<_> = view.breakdowns.iter().map(|c| c.breakdown).collect();
    let tabs: Vec<UnderlineTabView> = view
        .breakdowns
        .iter()
        .map(|c| {
            UnderlineTabView::new(
                format!("By {}", c.label.to_lowercase()),
                Some(c.count),
                c.selected,
            )
        })
        .collect();
    let metric = view
        .metrics
        .iter()
        .find(|c| c.selected)
        .map_or_else(String::new, |c| c.label.clone());
    let range = view
        .ranges
        .iter()
        .find(|c| c.selected)
        .map_or_else(String::new, |c| c.label.clone());
    rsx! {
        div { class: "screen usage-main",
            for card in view.consent.iter() {
                UsageConsentCard { key: "{card.agent}", view: card.clone() }
            }
            if !view.machine_notes.is_empty() {
                div { class: "limits-machines", role: "status",
                    for note in view.machine_notes.iter() {
                        Note { key: "{note.text}", note: note.clone() }
                    }
                }
            }
            if view.stale && view.empty_message.is_none() {
                div {
                    class: "caption usage-stale",
                    role: "status",
                    "Offline: showing the last scan. Reconnect to rescan."
                }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            } else {
                section { class: "usage-summary", aria_label: "Totals",
                    div { class: "usage-headline",
                        div { class: "field-label", "{metric} · {range}" }
                        div { class: "usage-total",
                            span { class: "usage-value", "{view.headline}" }
                            if view.estimated {
                                button {
                                    class: "usage-estimate",
                                    "data-tip": view.estimate_note.clone().unwrap_or_default(),
                                    aria_label: "Estimated cost",
                                    aria_expanded: "{show_estimate()}",
                                    onclick: move |_| show_estimate.toggle(),
                                    "est."
                                }
                            }
                        }
                        div { class: "caption", "{view.sessions_label}" }
                        if let Some(note) = &view.headline_note {
                            div { class: "caption warn", "{note}" }
                        }
                        if !view.unpriced.is_empty() {
                            ul { class: "usage-unpriced", aria_label: "Models without a price",
                                for unpriced in view.unpriced.iter() {
                                    li { key: "{unpriced.model.provider}/{unpriced.model.model}",
                                        span { class: "usage-label", "{unpriced.model.model}" }
                                        if unpriced.can_price {
                                            button {
                                                r#type: "button",
                                                class: "field-link usage-set-price",
                                                aria_haspopup: "dialog",
                                                aria_label: "{unpriced.action_label}",
                                                onclick: {
                                                    let model = unpriced.model.clone();
                                                    move |_| open_prices(Some(model.clone()))
                                                },
                                                "Set price"
                                            }
                                        }
                                    }
                                }
                                if let Some(more) = &view.unpriced_more {
                                    li {
                                        button {
                                            r#type: "button",
                                            class: "field-link",
                                            aria_haspopup: "dialog",
                                            onclick: move |_| open_prices(None),
                                            "{more}"
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(note) = &view.approximate_note {
                            div { class: "caption", "{note}" }
                        }
                        if show_estimate() && let Some(note) = &view.estimate_note {
                            div { class: "caption", "{note}" }
                        }
                    }
                    if !view.tiles.is_empty() {
                        dl { class: "usage-tiles",
                            for tile in view.tiles.iter() {
                                div { key: "{tile.key}", class: "usage-tile",
                                    dt { class: "field-label", "{tile.label}" }
                                    dd { class: "usage-tile-value", "{tile.value}" }
                                }
                            }
                        }
                    }
                }
                section { class: "usage-card", aria_label: "{view.chart_title}",
                    h2 { class: "usage-card-title", "{view.chart_title}" }
                    if let Some(note) = &view.chart_note {
                        div { class: "caption warn", "{note}" }
                    }
                    if view.chart_note.is_none() || !view.chart.series.is_empty() {
                        Chart {
                            chart: view.chart.clone(),
                            providers: view.providers.clone(),
                            tooltip: view.chart_tooltip.clone(),
                        }
                    }
                }
                section { class: "usage-card usage-breakdown", aria_label: "{view.breakdown_title}",
                    div { class: "usage-tabs",
                        UnderlineTabs {
                            label: "Breakdown",
                            tabs,
                            onpick: move |index: usize| {
                                if let Some(breakdown) = breakdowns.get(index) {
                                    send(Intent::SetUsageBreakdown { breakdown: *breakdown });
                                }
                            },
                        }
                    }
                    div { class: "usage-table-wrap",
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
                                        td { class: "usage-label",
                                            "{row.label}"
                                            if row.custom_price {
                                                span { class: "tag", "Custom price" }
                                            }
                                            if let Some(note) = &row.merged_note {
                                                div { class: "caption", "{note}" }
                                            }
                                        }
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
}

/// The right column: the providers (click to filter) and cost by type.
#[component]
fn UsageInspector(view: UsageScreenView) -> Element {
    rsx! {
        if !view.providers.is_empty() {
            section { class: "props", aria_label: "Providers",
                h2 { class: "props-title", "Providers" }
                ul { class: "list usage-providers",
                    for row in view.providers.iter() {
                        ProviderRow { key: "{row.key}", row: row.clone() }
                    }
                }
            }
        }
        if let Some(bar) = &view.cost_bar {
            section { class: "props", aria_label: "Cost by type",
                h2 { class: "props-title", "Cost by type" }
                CostBar {
                    bar: bar.clone(),
                    tooltip: view.cost_tooltip.clone(),
                    legend: view.cost_legend.clone(),
                }
            }
        }
    }
}

/// The time-series chart: grid and series as SVG, y labels beside it, x labels under it, and the
/// hovered bucket's hairline, dots and tooltip over the plot.
#[component]
fn Chart(
    chart: TimeSeriesChart,
    providers: Vec<UsageProviderRowView>,
    tooltip: Option<UsageChartTooltipView>,
) -> Element {
    // The plot's width in CSS pixels, from its resize events, to turn the pointer into a fraction.
    let mut width = use_signal(|| 0.0_f64);
    if chart.series.iter().all(|series| series.line.is_empty()) {
        return rsx! {};
    }
    let hover_chart = chart.clone();
    let hover_at = move |x: f64| {
        let plot = width();
        if plot <= 0.0 {
            return;
        }
        let index = hover_chart
            .nearest_index(x / plot)
            .and_then(|index| u32::try_from(index).ok());
        send(Intent::HoverUsageChart { index });
    };
    let on_move = hover_at.clone();
    let on_down = hover_at;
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
                div {
                    class: "usage-plot-area",
                    tabindex: "0",
                    role: "group",
                    aria_label: "Usage over time. Left and right arrows step through the buckets, Escape closes the details.",
                    onresize: move |event| {
                        if let Ok(size) = event.get_border_box_size() {
                            width.set(size.width);
                        }
                    },
                    onmounted: move |event| async move {
                        if let Ok(rect) = event.get_client_rect().await {
                            width.set(rect.size.width);
                        }
                    },
                    onpointermove: move |event| on_move(event.element_coordinates().x),
                    onpointerdown: move |event| on_down(event.element_coordinates().x),
                    onpointerleave: move |_| send(Intent::HoverUsageChart { index: None }),
                    onblur: move |_| send(Intent::HoverUsageChart { index: None }),
                    onkeydown: move |event| {
                        let step = match event.key() {
                            Key::ArrowLeft => Some(UsageHoverStep::Previous),
                            Key::ArrowRight => Some(UsageHoverStep::Next),
                            Key::Escape => {
                                event.stop_propagation();
                                send(Intent::HoverUsageChart { index: None });
                                None
                            }
                            _ => None,
                        };
                        if let Some(step) = step {
                            event.prevent_default();
                            event.stop_propagation();
                            send(Intent::StepUsageChartHover { step });
                        }
                    },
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
                    if let Some(tip) = &tooltip {
                        div { class: "usage-hairline", left: "{tip.x * 100.0}%" }
                        for point in tip.points.iter() {
                            span {
                                key: "{point.key}",
                                class: "usage-dot",
                                left: "{point.point.x * 100.0}%",
                                top: "{point.point.y * 100.0}%",
                                background: "{series_color(&providers, &point.key)}",
                            }
                        }
                    }
                    div { class: "usage-tip-region", role: "status", aria_live: "polite",
                        if let Some(tip) = &tooltip {
                            ChartTooltip { tip: tip.clone() }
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

/// The hovered bucket's card: its date or hour, sessions, a row per provider and the total. It
/// opens on the side the view says, and CSS keeps it inside the plot at either edge.
#[component]
fn ChartTooltip(tip: UsageChartTooltipView) -> Element {
    let side = match tip.side {
        TooltipSide::Right => "right",
        TooltipSide::Left => "left",
    };
    rsx! {
        div {
            class: "usage-tip usage-tip-chart {side}",
            style: "--usage-tip-x: {tip.x * 100.0}%",
            div { class: "usage-tip-head",
                span { class: "usage-tip-title", "{tip.label}" }
                span { class: "usage-tip-muted", "{tip.sessions}" }
            }
            for row in tip.rows.iter() {
                div { key: "{row.key}", class: "usage-tip-row",
                    span { class: "usage-swatch", background: "{token_color(&row.color_token)}" }
                    span { class: "usage-tip-label", "{row.label}" }
                    span { class: "usage-tip-value", "{row.value}" }
                    span { class: "usage-tip-muted usage-tip-share",
                        "{row.share_label.clone().unwrap_or_default()}"
                    }
                }
            }
            div { class: "usage-tip-row usage-tip-total",
                span { class: "usage-tip-label", "Total" }
                span { class: "usage-tip-value", "{tip.total}" }
            }
        }
    }
}

/// Cost by token kind: one flex row of segments and a legend. Hovering or focusing a segment shows
/// its tooltip and dims the others.
#[component]
fn CostBar(
    bar: ProportionBar,
    tooltip: Option<UsageCostTooltipView>,
    legend: Vec<UsageCostLegendView>,
) -> Element {
    let hovered = tooltip
        .as_ref()
        .and_then(|tip| usize::try_from(tip.index).ok());
    let anchor = hovered
        .and_then(|index| bar.segments.get(index))
        .map_or(0.0, |segment| segment.offset + segment.width / 2.0);
    rsx! {
        div { class: "usage-costbar",
            div {
                class: if hovered.is_some() { "usage-bar hovering" } else { "usage-bar" },
                onpointerleave: move |_| send(Intent::HoverUsageCostSegment { index: None }),
                for (index, segment) in bar.segments.iter().enumerate().filter(|(_, segment)| segment.width > 0.0) {
                    {
                        let at = u32::try_from(index).ok();
                        rsx! {
                            div {
                                key: "{segment.key}",
                                class: if hovered == Some(index) { "usage-segment active" } else { "usage-segment" },
                                tabindex: "0",
                                aria_label: "{segment.label}",
                                flex_grow: "{segment.width}",
                                background: "{segment_color(&segment.key)}",
                                onpointerenter: move |_| send(Intent::HoverUsageCostSegment { index: at }),
                                onfocus: move |_| send(Intent::HoverUsageCostSegment { index: at }),
                                onblur: move |_| send(Intent::HoverUsageCostSegment { index: None }),
                                onkeydown: move |event| {
                                    if event.key() == Key::Escape {
                                        event.stop_propagation();
                                        send(Intent::HoverUsageCostSegment { index: None });
                                    }
                                },
                            }
                        }
                    }
                }
            }
            div { class: "usage-costbar-tip", role: "status", aria_live: "polite",
                if let Some(tip) = &tooltip {
                    div {
                        class: "usage-tip usage-tip-cost",
                        style: "--usage-tip-x: {anchor * 100.0}%",
                        div { class: "usage-tip-head",
                            span { class: "usage-swatch", background: "{segment_color(&tip.key)}" }
                            span { class: "usage-tip-title", "{tip.label}" }
                        }
                        div { class: "usage-tip-row",
                            span { class: "usage-tip-label", "Cost" }
                            span { class: "usage-tip-value", "{tip.cost}" }
                            span { class: "usage-tip-muted usage-tip-share", "{tip.share_label}" }
                        }
                        div { class: "usage-tip-row",
                            span { class: "usage-tip-label", "Tokens" }
                            span { class: "usage-tip-value", "{tip.tokens}" }
                        }
                    }
                }
            }
            ul { class: "usage-legend",
                for entry in legend.iter() {
                    li { key: "{entry.key}", class: "usage-legend-item",
                        span { class: "usage-swatch", background: "{segment_color(&entry.key)}" }
                        span { class: "usage-legend-label", "{entry.label}" }
                        span { class: "usage-legend-value", "{entry.value}" }
                        span { class: "usage-legend-share", "{entry.share_label}" }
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
