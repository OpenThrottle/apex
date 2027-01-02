//! The usage screen headless: the driver over the in-memory daemon, reachable and unreachable.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use crate::common::{Frames, usage};
use ot_app_core::domain::UsageRange;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, ConnectionStatus, Intent, OFFLINE_REASON, Tab, UsageBreakdown, UsageMetric,
};

fn demo() -> Demo {
    Demo {
        tasks: 3,
        lines_per_second: 500,
        task_duration: Duration::from_millis(150),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    }
}

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        poll_interval: Duration::from_millis(20),
        debounce: Duration::from_millis(10),
        ..AppConfig::default()
    };
    let options = Options {
        cache_dir: None,
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        dictation: None,
        notifier: None,
        default_browser: None,
        platform: None,
        start_window: None,
        window: None,
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    (controller, frames)
}

/// The app with the Usage tab open and its first summary loaded.
async fn opened(daemon: &MemoryDaemon) -> anyhow::Result<(Controller, Arc<Frames>)> {
    let (controller, frames) = start(daemon);
    frames.until("online", |v| v.connection.online).await?;
    controller.intent(Intent::OpenTab { tab: Tab::Usage });
    frames
        .until("the usage summary", |v| {
            v.tab == Tab::Usage && usage(v).is_some_and(|u| !u.loading && !u.providers.is_empty())
        })
        .await?;
    Ok((controller, frames))
}

#[tokio::test]
async fn the_usage_tab_loads_thirty_days_for_every_provider() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(demo());
    let (_controller, frames) = opened(&daemon).await?;
    let view = frames.last().ok_or_else(|| anyhow::anyhow!("a frame"))?;
    let usage = common::usage(&view).ok_or_else(|| anyhow::anyhow!("usage"))?;
    assert_eq!(view.title, "Usage");
    assert_eq!(usage.range, UsageRange::Month);
    assert_eq!(usage.provider, None);
    let providers: Vec<_> = usage.providers.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(providers, ["claude", "codex"]);
    assert!(usage.headline.starts_with('$'), "{}", usage.headline);
    assert!(usage.sessions_label.ends_with("sessions"));
    assert!(usage.estimated, "the demo's claude cost is estimated");
    let series: Vec<_> = usage.chart.series.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(
        series,
        ["claude"],
        "codex has no price, so draws no cost line"
    );
    assert_eq!(usage.chart.series[0].points.len(), 30);
    assert!(usage.cost_bar.is_some());
    assert_eq!(usage.tiles.len(), 5);
    assert_eq!(usage.empty_message, None);
    assert!(!usage.stale);
    assert_eq!(daemon.usage_summaries(), 1);
    Ok(())
}

#[tokio::test]
async fn a_range_fetches_again_and_reshapes_the_chart() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(demo());
    let (controller, frames) = opened(&daemon).await?;
    controller.intent(Intent::SetUsageRange {
        range: UsageRange::Week,
    });
    let view = frames
        .until("seven days", |v| {
            usage(v).is_some_and(|u| {
                !u.loading && u.range == UsageRange::Week && u.chart.series[0].points.len() == 7
            })
        })
        .await?;
    assert_eq!(daemon.usage_summaries(), 2);
    let ranges = usage(&view).map(|u| u.ranges.iter().filter(|r| r.selected).count());
    assert_eq!(ranges, Some(1));

    controller.intent(Intent::SetUsageRange {
        range: UsageRange::Day,
    });
    frames
        .until("hourly buckets", |v| {
            usage(v).is_some_and(|u| {
                !u.loading
                    && u.range == UsageRange::Day
                    && u.chart.series[0].points.len() == 24
                    && u.chart_title == "Cost per hour"
            })
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn switching_the_metric_or_the_breakdown_does_not_ask_the_daemon_again() -> anyhow::Result<()>
{
    let daemon = MemoryDaemon::new(demo());
    let (controller, frames) = opened(&daemon).await?;
    let cost = frames
        .last()
        .and_then(|v| usage(&v).map(|u| u.chart.clone()))
        .ok_or_else(|| anyhow::anyhow!("a chart"))?;

    controller.intent(Intent::SetUsageMetric {
        metric: UsageMetric::Tokens,
    });
    let view = frames
        .until("the token chart", |v| {
            usage(v).is_some_and(|u| u.metric == UsageMetric::Tokens)
        })
        .await?;
    let tokens = usage(&view).ok_or_else(|| anyhow::anyhow!("usage"))?;
    assert_ne!(tokens.chart, cost, "the chart was rebuilt");
    assert!(tokens.headline.ends_with("tokens"), "{}", tokens.headline);
    assert_eq!(tokens.chart_title, "Tokens per day");
    // Codex has no price, but it has tokens.
    assert!(tokens.providers.iter().all(|p| p.share > 0.0));

    controller.intent(Intent::SetUsageBreakdown {
        breakdown: UsageBreakdown::Day,
    });
    let view = frames
        .until("the day breakdown", |v| {
            usage(v).is_some_and(|u| u.breakdown == UsageBreakdown::Day)
        })
        .await?;
    let by_day = usage(&view).ok_or_else(|| anyhow::anyhow!("usage"))?;
    assert_eq!(by_day.breakdown_title, "By day");
    assert!(by_day.breakdown_rows.len() > 5);
    assert_eq!(daemon.usage_summaries(), 1, "nothing was refetched");
    Ok(())
}

#[tokio::test]
async fn clicking_a_provider_filters_to_it_and_clicking_again_clears_it() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(demo());
    let (controller, frames) = opened(&daemon).await?;
    controller.intent(Intent::SetUsageProvider {
        provider: Some("codex".to_owned()),
    });
    let view = frames
        .until("codex only", |v| {
            usage(v).is_some_and(|u| !u.loading && u.provider.as_deref() == Some("codex"))
        })
        .await?;
    let codex = usage(&view).ok_or_else(|| anyhow::anyhow!("usage"))?;
    assert!(codex.chart.series.is_empty(), "unpriced: no $0 cost line");
    assert!(codex.chart_note.is_some(), "an empty chart says why");
    assert_eq!(codex.provider.as_deref(), Some("codex"));
    assert_eq!(
        codex.providers.len(),
        2,
        "the list keeps every provider so another can be picked"
    );
    assert!(
        codex
            .providers
            .iter()
            .any(|p| p.key == "codex" && p.selected)
    );
    assert_eq!(codex.headline, "Unpriced", "codex has no price: never $0");
    assert_eq!(codex.cost_bar, None);
    assert!(!codex.estimated);
    controller.intent(Intent::SetUsageMetric {
        metric: UsageMetric::Tokens,
    });
    let view = frames
        .until("codex tokens", |v| {
            usage(v).is_some_and(|u| u.chart.series.len() == 1)
        })
        .await?;
    let tokens = usage(&view).ok_or_else(|| anyhow::anyhow!("usage"))?;
    assert_eq!(tokens.chart.series[0].key, "codex");
    assert_eq!(tokens.chart_note, None);

    controller.intent(Intent::SetUsageProvider { provider: None });
    frames
        .until("every provider again", |v| {
            usage(v)
                .is_some_and(|u| !u.loading && u.chart.series.len() == 2 && u.provider.is_none())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn refreshing_scans_the_transcripts_then_loads_again() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(demo());
    let (controller, frames) = opened(&daemon).await?;
    assert_eq!(daemon.usage_refreshes(), 0);
    controller.intent(Intent::RefreshUsage);
    frames
        .until("the rescan", |v| {
            usage(v).is_some_and(|u| !u.loading) && daemon.usage_refreshes() == 1
        })
        .await?;
    assert_eq!(daemon.usage_summaries(), 2);
    Ok(())
}

#[tokio::test]
async fn an_unreachable_daemon_keeps_the_numbers_stale_and_reconnecting_reloads()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(demo());
    let (controller, frames) = opened(&daemon).await?;
    let before = frames
        .last()
        .and_then(|v| usage(&v).map(|u| u.headline.clone()))
        .ok_or_else(|| anyhow::anyhow!("a headline"))?;

    daemon.set_reachable(false);
    let view = frames
        .until("offline", |v| {
            v.connection.status == ConnectionStatus::Offline
        })
        .await?;
    let stale = usage(&view).ok_or_else(|| anyhow::anyhow!("usage"))?;
    assert!(stale.stale);
    assert_eq!(stale.headline, before, "the last known numbers stay");
    assert!(!stale.can_refresh);
    assert_eq!(
        stale.refresh_disabled_reason.as_deref(),
        Some(OFFLINE_REASON)
    );
    assert_eq!(
        stale.chart.series.len(),
        1,
        "claude's cost line; codex is unpriced"
    );
    // Metric and breakdown need no daemon, so they still work while stale.
    controller.intent(Intent::SetUsageMetric {
        metric: UsageMetric::Tokens,
    });
    frames
        .until("tokens while stale", |v| {
            usage(v).is_some_and(|u| u.stale && u.metric == UsageMetric::Tokens)
        })
        .await?;

    daemon.set_reachable(true);
    frames
        .until("fresh again", |v| {
            v.connection.online && usage(v).is_some_and(|u| !u.stale && !u.loading)
        })
        .await?;
    assert!(
        daemon.usage_summaries() >= 2,
        "reconnecting reloads the tab"
    );
    Ok(())
}

#[tokio::test]
async fn a_new_app_with_the_daemon_down_says_usage_has_not_loaded() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(demo());
    daemon.set_reachable(false);
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Usage });
    let view = frames
        .until("the empty offline screen", |v| {
            usage(v).is_some_and(|u| u.stale && u.empty_message.is_some())
        })
        .await?;
    let usage = usage(&view).ok_or_else(|| anyhow::anyhow!("usage"))?;
    assert_eq!(
        usage.empty_message.as_deref(),
        Some("Offline: usage has not loaded yet")
    );
    assert!(usage.providers.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_page_asks_about_each_agent_and_scans_once_one_is_allowed() -> anyhow::Result<()> {
    use ot_app_core::domain::UsageConsentKind;
    use ot_app_core::usage_consent::UsageConsentInput;
    let daemon = MemoryDaemon::new(demo());
    daemon.forget_usage_consents();
    let (controller, frames) = opened(&daemon).await?;
    let asked = |v: &ot_app_core::AppView| -> Vec<String> {
        usage(v).map_or_else(Vec::new, |u| {
            u.consent.iter().map(|card| card.agent.clone()).collect()
        })
    };
    frames
        .until("both questions", |v| asked(v) == ["claude", "codex"])
        .await?;
    let answer = |agent: &str, allowed: bool| {
        controller.intent(Intent::UsageConsent {
            input: UsageConsentInput::Answered {
                agent: agent.to_owned(),
                kind: UsageConsentKind::History,
                allowed,
            },
        });
    };
    answer("codex", false);
    frames
        .until("codex put off", |v| asked(v) == ["claude"])
        .await?;
    assert_eq!(daemon.usage_refreshes(), 0);
    answer("claude", true);
    frames
        .until("the scan", |v| {
            asked(v).is_empty() && daemon.usage_refreshes() == 1
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_price_and_a_mapping_change_the_total_without_a_scan() -> anyhow::Result<()> {
    use ot_app_core::usage_prices::{UsagePricesInput, UsageRate};
    let daemon = MemoryDaemon::new(demo());
    let (controller, frames) = opened(&daemon).await?;
    let input = |input: UsagePricesInput| controller.intent(Intent::UsagePrices { input });
    let first = |v: &ot_app_core::AppView| usage(v).and_then(|u| u.unpriced.first().cloned());
    let before = frames.last().ok_or_else(|| anyhow::anyhow!("a frame"))?;
    let unpriced = first(&before).ok_or_else(|| anyhow::anyhow!("an unpriced model"))?;
    let headline = usage(&before).map(|u| u.headline.clone());
    input(UsagePricesInput::Open {
        model: Some(unpriced.model.clone()),
    });
    let has_editor = |v: &ot_app_core::AppView| {
        usage(v).and_then(|u| u.prices.clone()).is_some_and(|p| {
            p.groups
                .iter()
                .flat_map(|g| &g.rows)
                .any(|r| r.model == unpriced.model && r.editor.is_some())
        })
    };
    frames.until("the sheet on the model", has_editor).await?;
    for rate in UsageRate::ALL {
        let text = "2".to_owned();
        input(UsagePricesInput::SetRate { rate, text });
    }
    input(UsagePricesInput::Save);
    let row = |v: &ot_app_core::AppView| {
        usage(v).and_then(|u| {
            let mut rows = u.breakdown_rows.iter();
            rows.find(|r| r.label == unpriced.model.model).cloned()
        })
    };
    frames
        .until("the priced total", |v| {
            usage(v).map(|u| u.headline.clone()) != headline
                && row(v).is_some_and(|r| r.custom_price && r.cost.starts_with('$'))
                && first(v).is_some_and(|next| next.model != unpriced.model)
        })
        .await?;

    input(UsagePricesInput::Reset);
    frames
        .until("unpriced again", |v| {
            usage(v).map(|u| u.headline.clone()) == headline
                && row(v).is_some_and(|r| !r.custom_price && r.cost == "Unpriced")
        })
        .await?;
    assert_eq!(daemon.usage_refreshes(), 0);
    Ok(())
}
