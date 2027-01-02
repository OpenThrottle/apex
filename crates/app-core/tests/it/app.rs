//! The whole app headless: the driver over the in-memory daemon, through navigation, search,
//! running and cancelling, going offline and coming back, and the offline cache.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use crate::common::{Frames, detail, plans, run, search};
use ot_app_core::client::AppClient;
use ot_app_core::domain::{PlanId, PlanSort, RunStatus, WorkStatus};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, ConnectionStatus, Intent, ModelDownloadState, OFFLINE_REASON, PlanFilter,
    RepositoriesInput, RepositoriesTab, ScreenView, SettingsPage, Tab, Tone,
};

fn quick_demo() -> Demo {
    Demo {
        tasks: 3,
        lines_per_second: 500,
        task_duration: Duration::from_millis(150),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    }
}

pub(crate) fn options(cache_dir: Option<std::path::PathBuf>) -> Options {
    Options {
        cache_dir,
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    }
}

pub(crate) fn start(daemon: &MemoryDaemon, opts: Options) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        poll_interval: Duration::from_millis(20),
        debounce: Duration::from_millis(10),
        ..AppConfig::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), config, opts, sink, None);
    (controller, frames)
}

/// The start the banner is for (plan 1859ca43), through the real driver: a daemon that does not
/// answer is "starting" for the grace period and only then unreachable, "Try again" starts over,
/// and once it answers the fast retry finds it without waiting out a backoff.
#[tokio::test]
async fn a_daemon_that_is_slow_to_start_is_starting_then_offline_then_found() -> anyhow::Result<()>
{
    let daemon = MemoryDaemon::new(quick_demo());
    daemon.set_reachable(false);
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        starting_grace: Duration::from_millis(150),
        ..AppConfig::default()
    };
    let opts = Options {
        // Long, so only the starting pace can explain a quick connect below.
        reconnect_delay: Duration::from_secs(20),
        ..options(None)
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), config, opts, sink, None);

    let view = frames
        .until("starting", |v| {
            v.connection.status == ConnectionStatus::Starting
        })
        .await?;
    assert_eq!(view.connection.tone, ot_app_core::Tone::Active);

    let view = frames
        .until("offline after the grace period", |v| {
            v.connection.status == ConnectionStatus::Offline
        })
        .await?;
    let banner = view
        .connection
        .banner
        .ok_or_else(|| anyhow::anyhow!("no banner"))?;
    assert!(
        banner
            .actions
            .iter()
            .any(|a| a.action == ot_app_core::ConnectionAction::TryAgain),
        "{banner:?}"
    );

    // The daemon comes up; "Try again" finds it at once, not after the 20 s backoff.
    daemon.set_reachable(true);
    controller.intent(Intent::RetryConnection);
    let asked = std::time::Instant::now();
    frames.until("online", |v| v.connection.online).await?;
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "found after {:?}",
        asked.elapsed()
    );
    Ok(())
}

fn plan_id_titled(view: &ot_app_core::PlansView, title: &str) -> anyhow::Result<String> {
    view.rows
        .iter()
        .find(|r| r.title == title)
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("no plan {title}"))
}

/// The list opens on Active plans by last update: show every plan by creation instead, which is
/// what these tests count and order. Sent before the connection is up, it only sets the list.
fn show_every_plan_newest_first(controller: &Controller) {
    controller.intent(Intent::SetPlanFilter {
        filter: PlanFilter::All,
    });
    controller.intent(Intent::SetPlanSort {
        sort: PlanSort::Created,
    });
}

#[tokio::test]
async fn browse_plans_open_a_plan_start_its_run_and_watch_it_finish() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    show_every_plan_newest_first(&controller);

    let view = frames
        .until("the plans list", |v| {
            v.connection.online && plans(v).is_some_and(|p| p.total >= 6 && !p.stale)
        })
        .await?;
    let list = plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?;
    assert_eq!(view.title, "Plans");
    assert!(
        list.rows
            .windows(2)
            .all(|w| w[0].created_at_ms >= w[1].created_at_ms),
        "newest first"
    );
    let done = list.rows.iter().find(|r| r.title == "Search quality pass");
    assert_eq!(
        done.map(|r| r.progress_label.as_str()),
        Some("2 of 2 tasks done")
    );

    // The filter.
    controller.intent(Intent::SetPlanFilter {
        filter: PlanFilter::Blocked,
    });
    let view = frames
        .until("the blocked filter", |v| {
            plans(v).is_some_and(|p| p.filter == PlanFilter::Blocked)
        })
        .await?;
    assert_eq!(plans(&view).map(|p| p.rows.len()), Some(1));
    controller.intent(Intent::SetPlanFilter {
        filter: PlanFilter::All,
    });

    // Open the benchmark plan and start it from the detail.
    let bench = plan_id_titled(list, "Rust-native rebuild: spikes")?;
    controller.intent(Intent::OpenPlan {
        plan_id: bench.clone(),
    });
    let view = frames
        .until("the plan detail", |v| {
            detail(v).is_some_and(|d| d.can_start_run && d.tasks.len() == 3)
        })
        .await?;
    assert!(view.can_go_back);
    assert_eq!(view.tab, Tab::Plans);
    controller.intent(Intent::StartRun);

    // It opens the live run, which streams and then completes.
    frames
        .until("the live run", |v| run(v).is_some_and(|r| r.is_running))
        .await?;
    let view = frames
        .until("the run to complete", |v| {
            run(v).is_some_and(|r| {
                r.run_status_label == "Completed" && r.subtitle == "3 of 3 tasks done"
            })
        })
        .await?;
    let finished = run(&view).ok_or_else(|| anyhow::anyhow!("run"))?;
    assert_eq!(finished.banner.as_deref(), Some("Run complete"));
    assert!(!finished.log_lines.is_empty());
    let done_blocks = finished
        .blocks
        .iter()
        .filter(|b| b.task_id.is_some() && b.status_label.as_deref() == Some("Done"))
        .count();
    assert_eq!(
        done_blocks, 3,
        "each task's block header carries its status"
    );

    // Back to the list: the plan is completed and its progress is full.
    controller.intent(Intent::OpenTab { tab: Tab::Plans });
    let view = frames
        .until("the plan completed in the list", |v| {
            plans(v).is_some_and(|p| {
                p.rows.iter().any(|r| {
                    r.title == "Rust-native rebuild: spikes"
                        && r.status_label == "Done"
                        && r.done == 3
                })
            })
        })
        .await?;
    assert!(!view.can_go_back);
    Ok(())
}

#[tokio::test]
async fn the_list_loads_a_page_at_a_time_and_a_filter_pages_on_the_daemon() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    show_every_plan_newest_first(&controller);

    let view = frames
        .until("the first page", |v| {
            v.connection.online && plans(v).is_some_and(|p| !p.stale && !p.loading)
        })
        .await?;
    let list = plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?;
    assert_eq!(list.rows.len(), 100, "one page");
    assert_eq!(
        daemon.plan_page_calls(),
        2,
        "the first open is one plan.page call for the list and one for the sidebar's live plans"
    );
    assert_eq!(list.total, 350, "the total is every plan");
    assert!(list.has_more && list.can_load_more);

    // Load more until the last page: every plan once, newest first.
    let mut pages = 1;
    let mut shown = list.rows.len();
    let all = loop {
        controller.intent(Intent::LoadMorePlans);
        pages += 1;
        let view = frames
            .until("the next page", |v| {
                plans(v).is_some_and(|p| p.rows.len() > shown && !p.loading_more)
            })
            .await?;
        let list = plans(&view)
            .ok_or_else(|| anyhow::anyhow!("plans"))?
            .clone();
        shown = list.rows.len();
        if !list.has_more {
            break list;
        }
    };
    assert_eq!(pages, 4);
    assert_eq!(all.rows.len(), 350);
    let mut ids: Vec<_> = all.rows.iter().map(|r| r.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 350, "no plan twice");
    assert!(
        all.rows
            .windows(2)
            .all(|w| w[0].created_at_ms >= w[1].created_at_ms),
        "newest first across pages"
    );
    assert_eq!(daemon.plan_page_calls(), 5, "one call a page");

    // A plan created mid-scroll leaves the loaded pages as they are and appears on refresh.
    let now = ot_app_core::domain::UnixMillis::now();
    daemon.insert_plan(
        ot_app_core::domain::Plan {
            id: PlanId::new_v7(),
            title: "Created mid-scroll".to_owned(),
            description: None,
            status: WorkStatus::Pending,
            author: "matt".to_owned(),
            category: "feature".to_owned(),
            summary: None,
            created_at: now,
            updated_at: now,
            completed_at: None,
            assignee: None,
            run_config: None,
            job_run_hooks: None,
            repository_id: None,
            project_id: None,
        },
        Vec::new(),
    );
    let still =
        plans(&*frames.last().ok_or_else(|| anyhow::anyhow!("a frame"))?).map(|p| p.rows.len());
    assert_eq!(still, Some(350), "the loaded pages are untouched");
    controller.intent(Intent::Refresh);
    let view = frames
        .until("the new plan on top", |v| {
            plans(v).is_some_and(|p| {
                p.rows
                    .first()
                    .is_some_and(|r| r.title == "Created mid-scroll")
            })
        })
        .await?;
    let refreshed = plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?;
    assert_eq!(refreshed.rows.len(), 100, "refresh goes back to page one");
    assert_eq!(refreshed.total, 351);

    // A filter loads its own first page from the daemon; chips count every plan.
    controller.intent(Intent::SetPlanFilter {
        filter: PlanFilter::Closed,
    });
    let view = frames
        .until("the closed filter's first page", |v| {
            plans(v).is_some_and(|p| p.filter == PlanFilter::Closed && !p.loading)
        })
        .await?;
    let closed = plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?;
    assert_eq!(closed.rows.len(), 100);
    assert!(closed.rows.iter().all(|r| r.tone != Tone::Active));
    let chip = |f: PlanFilter| {
        closed
            .filters
            .iter()
            .find(|c| c.filter == f)
            .map(|c| c.count)
    };
    assert_eq!(chip(PlanFilter::All), Some(351));
    // The archive's 344 are half completed, a quarter canceled, a quarter skipped; the seeds add
    // one completed and one canceled.
    assert_eq!(chip(PlanFilter::Closed), Some(172 + 1));
    assert_eq!(chip(PlanFilter::Completed), Some(172 + 1));
    assert!(closed.has_more);
    drop(controller);
    Ok(())
}

#[tokio::test]
async fn cancelling_a_run_stops_it() -> anyhow::Result<()> {
    let demo = Demo {
        task_duration: Duration::from_secs(30),
        ..quick_demo()
    };
    let daemon = MemoryDaemon::new(demo);
    let (controller, frames) = start(&daemon, options(None));
    frames
        .until("plans", |v| {
            v.connection.online && plans(v).is_some_and(|p| p.total > 0 && !p.stale)
        })
        .await?;
    controller.intent(Intent::OpenRun {
        plan_id: daemon.bench_plan_id().to_string(),
        run_id: None,
    });
    let view = frames
        .until("the run screen ready", |v| {
            run(v).is_some_and(|r| r.can_start)
        })
        .await?;
    assert!(!run(&view).is_some_and(|r| r.can_cancel));
    controller.intent(Intent::StartRun);
    frames
        .until("a running run", |v| {
            run(v).is_some_and(|r| r.is_running && r.can_cancel)
        })
        .await?;
    controller.intent(Intent::CancelRun);
    let view = frames
        .until("the run cancelled", |v| {
            run(v).is_some_and(|r| r.run_status_label == "Cancelled")
        })
        .await?;
    let cancelled = run(&view).ok_or_else(|| anyhow::anyhow!("run"))?;
    assert_eq!(cancelled.banner_tone, Tone::Warning);
    assert!(cancelled.can_start, "a cancelled run can be run again");
    Ok(())
}

#[tokio::test]
async fn search_debounces_groups_hits_and_flags_the_lexical_fallback() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    frames.until("online", |v| v.connection.online).await?;
    controller.intent(Intent::OpenTab { tab: Tab::Search });
    for query in ["s", "se", "search"] {
        controller.intent(Intent::SetQuery {
            query: query.to_owned(),
        });
    }
    let view = frames
        .until("results", |v| search(v).is_some_and(|s| s.hit_count > 0))
        .await?;
    let results = search(&view).ok_or_else(|| anyhow::anyhow!("search"))?;
    assert_eq!(results.query, "search");
    assert!(results.groups.iter().any(|g| g.label == "Plans"));
    assert_eq!(results.lexical_notice, None);

    daemon.set_lexical(Some("the embedding model is still loading".to_owned()));
    controller.intent(Intent::SetQuery {
        query: "search quality".to_owned(),
    });
    let view = frames
        .until("the lexical banner", |v| {
            search(v).is_some_and(|s| s.lexical_notice.is_some())
        })
        .await?;
    assert_eq!(
        search(&view).and_then(|s| s.lexical_notice.as_deref()),
        Some("Showing keyword matches only: the embedding model is still loading")
    );

    // Settings shows how the last search was answered, and that there are no devices yet.
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
    let view = frames
        .until(
            "settings pinged",
            |v| matches!(&v.screen, ScreenView::Settings { view } if view.latency_ms.is_some()),
        )
        .await?;
    let ScreenView::Settings { view: settings } = view.screen else {
        anyhow::bail!("settings");
    };
    assert_eq!(settings.search_mode.as_deref(), Some("Keyword only"));
    assert!(settings.devices.is_empty());
    assert_eq!(settings.socket_path, "memory");
    Ok(())
}

/// The download the keyword-only notice offers, through the real driver: missing, then a download
/// with progress, then installed, after which the notice is gone and Settings says so.
#[tokio::test]
async fn the_model_downloads_from_the_keyword_only_notice() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    daemon.set_model_present(false);
    daemon.set_lexical(Some("the embedding model is not installed".to_owned()));
    let (controller, frames) = start(&daemon, options(None));
    frames.until("online", |v| v.connection.online).await?;
    controller.intent(Intent::OpenTab { tab: Tab::Search });
    controller.intent(Intent::SetQuery {
        query: "search".to_owned(),
    });
    let download = |v: &ot_app_core::AppView| search(v).and_then(|s| s.model_download.clone());
    let view = frames
        .until("the offer", |v| {
            download(v).is_some_and(|m| m.state == ModelDownloadState::Missing)
        })
        .await?;
    let offer = download(&view).ok_or_else(|| anyhow::anyhow!("offer"))?;
    assert!(offer.can_download);
    assert_eq!(offer.download_label, "Download model (138 MB)");

    controller.intent(Intent::DownloadModel);
    frames
        .until("downloading", |v| {
            download(v).is_some_and(|m| m.state == ModelDownloadState::Downloading)
        })
        .await?;
    while daemon.model_fetch_calls() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    daemon.model_progress("downloading", 69_000_000, 138_000_000);
    let view = frames
        .until("half way", |v| {
            download(v).is_some_and(|m| m.percent == Some(50))
        })
        .await?;
    let running = download(&view).ok_or_else(|| anyhow::anyhow!("running"))?;
    assert_eq!(running.status_label, "Downloading 50%");
    assert_eq!(running.detail.as_deref(), Some("69.0 MB of 138.0 MB"));
    assert!(running.can_cancel);

    daemon.set_lexical(None);
    daemon.finish_model_fetch();
    frames
        .until("the notice gone", |v| {
            search(v).is_some_and(|s| s.lexical_notice.is_none() && s.model_download.is_none())
        })
        .await?;
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
    let view = frames
        .until("installed in settings", |v| {
            matches!(&v.screen, ScreenView::Settings { view }
                if view.model.state == ModelDownloadState::Present)
        })
        .await?;
    let ScreenView::Settings { view: settings } = view.screen else {
        anyhow::bail!("settings");
    };
    assert_eq!(settings.model.status_label, "Installed · 138.4 MB");
    Ok(())
}

/// A download that fails shows why and a Retry, which starts it again.
#[tokio::test]
async fn a_failed_model_download_can_be_retried() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    daemon.set_model_present(false);
    let (controller, frames) = start(&daemon, options(None));
    frames.until("online", |v| v.connection.online).await?;
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
    let model = |v: &ot_app_core::AppView| match &v.screen {
        ScreenView::Settings { view } => Some(view.model.clone()),
        _ => None,
    };
    frames
        .until("missing", |v| {
            model(v).is_some_and(|m| m.state == ModelDownloadState::Missing)
        })
        .await?;
    controller.intent(Intent::DownloadModel);
    while daemon.model_fetch_calls() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    daemon.fail_model_fetch("could not reach huggingface.co");
    let view = frames
        .until("failed", |v| {
            model(v).is_some_and(|m| m.state == ModelDownloadState::Failed)
        })
        .await?;
    let failed = model(&view).ok_or_else(|| anyhow::anyhow!("model"))?;
    assert_eq!(
        failed.detail.as_deref(),
        Some("could not reach huggingface.co")
    );
    assert_eq!(failed.download_label, "Retry");
    controller.intent(Intent::DownloadModel);
    while daemon.model_fetch_calls() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    daemon.finish_model_fetch();
    frames
        .until("installed", |v| {
            model(v).is_some_and(|m| m.state == ModelDownloadState::Present)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn going_offline_keeps_the_views_stale_and_disables_writes_then_resumes_from_the_cursor()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    let view = frames
        .until("plans", |v| {
            v.connection.online && plans(v).is_some_and(|p| p.total > 0 && !p.stale)
        })
        .await?;
    let bench = plan_id_titled(
        plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?,
        "Rust-native rebuild: spikes",
    )?;
    controller.intent(Intent::OpenPlan {
        plan_id: bench.clone(),
    });
    frames
        .until("detail", |v| detail(v).is_some_and(|d| d.can_start_run))
        .await?;

    // One event while online, so the app holds a cursor.
    let plan_id: PlanId = bench.parse()?;
    let tasks = daemon.task_list_by_plan(plan_id).await?;
    daemon.set_task_status(tasks[0].id, WorkStatus::InProgress);
    frames
        .until("the status event", |v| {
            detail(v).is_some_and(|d| d.tasks[0].status_label == "Running")
        })
        .await?;

    // The daemon goes away.
    daemon.set_reachable(false);
    let view = frames
        .until("offline", |v| {
            v.connection.status == ConnectionStatus::Offline
        })
        .await?;
    let offline = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert!(offline.stale);
    assert_eq!(offline.tasks.len(), 3, "the last known state stays");
    assert!(!offline.can_start_run);
    assert_eq!(
        offline.start_disabled_reason.as_deref(),
        Some(OFFLINE_REASON)
    );
    controller.intent(Intent::StartRun);
    controller.intent(Intent::OpenTab { tab: Tab::Plans });
    let view = frames
        .until("the stale list", |v| {
            plans(v).is_some_and(|p| p.stale && p.total >= 6)
        })
        .await?;
    assert_eq!(
        view.connection.label,
        "Offline: showing the last known state"
    );

    // A change happens while we are away; the daemon comes back.
    daemon.set_task_status(tasks[0].id, WorkStatus::Completed);
    daemon.set_reachable(true);
    let view = frames
        .until("back online with fresh data", |v| {
            v.connection.online
                && plans(v).is_some_and(|p| {
                    !p.stale
                        && p.rows
                            .iter()
                            .any(|r| r.title == "Rust-native rebuild: spikes" && r.done == 1)
                })
        })
        .await?;
    assert_eq!(view.connection.status, ConnectionStatus::Online);
    let subscriptions = daemon.subscriptions();
    assert_eq!(
        subscriptions.first(),
        Some(&None),
        "the first subscription starts from now"
    );
    assert_eq!(
        subscriptions.last(),
        Some(&Some(1)),
        "the reconnect resumes from the stored cursor: {subscriptions:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_cursor_the_daemon_no_longer_holds_falls_back_to_a_full_reload() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (_controller, frames) = start(&daemon, options(None));
    let view = frames
        .until("plans", |v| {
            v.connection.online && plans(v).is_some_and(|p| p.total > 0 && !p.stale)
        })
        .await?;
    let bench: PlanId = plan_id_titled(
        plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?,
        "Rust-native rebuild: spikes",
    )?
    .parse()?;
    let tasks = daemon.task_list_by_plan(bench).await?;
    // Both streams are up (status first, then entities), so the event below is delivered live.
    while daemon.entity_subscriptions().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    daemon.set_task_status(tasks[0].id, WorkStatus::Completed);
    frames
        .until("one event seen", |v| {
            plans(v).is_some_and(|p| p.rows.iter().any(|r| r.done == 1))
        })
        .await?;

    daemon.set_reachable(false);
    frames
        .until("offline", |v| {
            v.connection.status == ConnectionStatus::Offline
        })
        .await?;
    daemon.set_task_status(tasks[1].id, WorkStatus::Completed);
    daemon.compact_events();
    daemon.set_reachable(true);
    frames
        .until("a full reload", |v| {
            v.connection.online
                && plans(v).is_some_and(|p| {
                    p.rows
                        .iter()
                        .any(|r| r.title == "Rust-native rebuild: spikes" && r.done == 2)
                })
        })
        .await?;
    assert_eq!(
        daemon.subscriptions(),
        [None, Some(1), None],
        "too old: subscribe again from now"
    );
    Ok(())
}

#[tokio::test]
async fn the_offline_cache_shows_the_last_views_at_startup_with_the_daemon_down()
-> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("ot-app-cache-{}", uuid::Uuid::now_v7()));
    {
        let daemon = MemoryDaemon::new(quick_demo());
        let (controller, frames) = start(&daemon, options(Some(dir.clone())));
        frames
            .until("plans", |v| {
                v.connection.online && plans(v).is_some_and(|p| p.total > 0 && !p.stale)
            })
            .await?;
        controller.intent(Intent::OpenRun {
            plan_id: daemon.bench_plan_id().to_string(),
            run_id: None,
        });
        frames
            .until("the run screen", |v| {
                run(v).is_some_and(|r| r.tasks.len() == 3 && !r.stale)
            })
            .await?;
        // Wait for the debounced write to land, however slow the machine, then stop the app.
        // The tabs too: the run screen is the tab the next launch opens on.
        let on_run = |saved: ot_app_core::window_tabs_file::SavedWindows| {
            saved.windows.first().is_some_and(|w| {
                w.tabs.get(w.active).is_some_and(|t| {
                    matches!(
                        t.stack.last(),
                        Some(ot_app_core::window_tabs_file::SavedRoute::Run { .. })
                    )
                })
            })
        };
        let saved = || {
            ot_app_core::cache::load(&dir)
                .is_some_and(|data| data.runs.iter().any(|run| run.tasks.len() == 3))
                && ot_app_core::window_tabs_file::load(&dir).is_some_and(on_run)
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            while !saved() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
    }

    // A new app, the daemon unreachable from the start.
    let down = MemoryDaemon::empty();
    down.set_reachable(false);
    let (controller, frames) = start(&down, options(Some(dir.clone())));
    // The tab the app quit on comes back: the cached run screen, with its writes disabled.
    let view = frames
        .until("the cached run", |v| {
            run(v).is_some_and(|r| r.tasks.len() == 3)
        })
        .await?;
    let cached = run(&view).ok_or_else(|| anyhow::anyhow!("run"))?;
    assert!(cached.stale && !cached.can_start);
    assert_eq!(
        cached.start_disabled_reason.as_deref(),
        Some(OFFLINE_REASON)
    );

    controller.intent(Intent::OpenTab { tab: Tab::Plans });
    let view = frames
        .until("cached plans", |v| plans(v).is_some_and(|p| p.total >= 6))
        .await?;
    assert!(
        plans(&view).is_some_and(|p| p.stale),
        "cached data is stale"
    );
    // Not reached yet is "starting", not "down": the saved data shows under a calm banner.
    let view = frames
        .until("starting", |v| {
            v.connection.status == ConnectionStatus::Starting
        })
        .await?;
    assert!(plans(&view).is_some_and(|p| p.stale && p.total >= 6));
    let banner = view
        .connection
        .banner
        .ok_or_else(|| anyhow::anyhow!("no banner"))?;
    assert!(banner.busy && banner.actions.is_empty(), "{banner:?}");
    let _ = RunStatus::Completed;
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

/// A second window (New Window, plan 01a2785b) starts on the one tab it is given, not on the
/// saved tabs, and leaves the first window's tabs file alone however it moves.
#[tokio::test]
async fn another_window_starts_on_its_own_tab_and_never_writes_the_tabs_file() -> anyhow::Result<()>
{
    use ot_app_core::window_tabs_file::{self, SavedRoute, SavedTab, SavedWindow, SavedWindows};
    let dir = std::env::temp_dir().join(format!("ot-app-window-{}", uuid::Uuid::now_v7()));
    let first = SavedWindows {
        version: window_tabs_file::VERSION,
        windows: vec![SavedWindow {
            tabs: vec![SavedTab {
                stack: vec![SavedRoute::Plans],
                ..SavedTab::default()
            }],
            active: 0,
            ..SavedWindow::default()
        }],
        last_used: 0,
    };
    window_tabs_file::save(&dir, &first)?;
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(
        &daemon,
        Options {
            start_window: Some(SavedWindow {
                tabs: vec![SavedTab {
                    stack: vec![SavedRoute::Automations],
                    ..SavedTab::default()
                }],
                active: 0,
                ..SavedWindow::default()
            }),
            ..options(Some(dir.clone()))
        },
    );
    frames
        .until("on the tab it was given", |v| {
            v.connection.online && v.tab == Tab::Automations && v.open_tabs.count == 1
        })
        .await?;
    assert_eq!(
        controller.active_tab().map(|tab| tab.stack),
        Some(vec![SavedRoute::Automations]),
        "what a window opened from this one would start on"
    );
    controller.intent(Intent::WindowTab {
        input: ot_app_core::WindowTabInput::New,
    });
    controller.intent(Intent::OpenTab { tab: Tab::Usage });
    frames
        .until("two tabs, on Usage", |v| {
            v.tab == Tab::Usage && v.open_tabs.count == 2
        })
        .await?;
    // Past the tabs' save delay: a first window would have written by now.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(window_tabs_file::load(&dir), Some(first));
    drop(controller);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn settings(view: &ot_app_core::AppView) -> Option<&ot_app_core::SettingsView> {
    match &view.screen {
        ScreenView::Settings { view } => Some(view),
        _ => None,
    }
}

#[tokio::test]
async fn pairing_a_phone_from_settings_shows_a_code_until_the_phone_appears_then_revokes_it()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::PairedDevices,
    });
    let view = frames
        .until("settings ready", |v| {
            settings(v).is_some_and(|s| s.online && s.can_pair)
        })
        .await?;
    assert!(settings(&view).is_some_and(|s| s.devices.is_empty() && s.pairing.is_none()));

    // "Pair a phone": the daemon's one-time code appears, with where it points.
    controller.intent(Intent::StartPairing);
    let view = frames
        .until("a code", |v| {
            settings(v).is_some_and(|s| s.pairing.is_some())
        })
        .await?;
    let shown = settings(&view)
        .and_then(|s| s.pairing.clone())
        .ok_or_else(|| anyhow::anyhow!("no code"))?;
    assert!(shown.payload.starts_with("ot-pair://"), "{shown:?}");
    assert_eq!(shown.addresses, ["192.168.1.20:7420"]);

    // The phone scans it: the screen notices the new device and drops the code.
    daemon.add_device("Matt's iPhone");
    let view = frames
        .until("the phone paired", |v| {
            settings(v).is_some_and(|s| s.pairing.is_none() && s.devices.len() == 1)
        })
        .await?;
    let paired = settings(&view).ok_or_else(|| anyhow::anyhow!("settings"))?;
    assert_eq!(
        paired.devices_notice.as_deref(),
        Some("Paired Matt's iPhone.")
    );
    assert!(paired.devices[0].can_revoke);

    // Revoke it.
    controller.intent(Intent::RevokeDevice {
        device_id: paired.devices[0].id.clone(),
    });
    let view = frames
        .until("revoked", |v| {
            settings(v).is_some_and(|s| s.devices.is_empty())
        })
        .await?;
    assert_eq!(
        settings(&view).and_then(|s| s.devices_notice.as_deref()),
        Some("Revoked Matt's iPhone.")
    );
    // A made-up id is ignored.
    controller.intent(Intent::RevokeDevice {
        device_id: "nonsense".to_owned(),
    });
    Ok(())
}

#[tokio::test]
async fn pairing_needs_phone_access_and_settings_offers_the_switch() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    daemon.set_pairing_on(false);
    let (controller, frames) = start(&daemon, options(None));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::PairedDevices,
    });
    let view = frames
        .until("phone access is known to be off", |v| {
            settings(v).is_some_and(|s| s.online && s.pair_needs_phone_access)
        })
        .await?;
    let shown = settings(&view).ok_or_else(|| anyhow::anyhow!("settings"))?;
    assert!(!shown.can_pair);
    assert!(
        shown
            .pair_disabled_reason
            .as_deref()
            .is_some_and(|r| r.contains("Phone access is off"))
    );
    let section = shown
        .phone_access
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no phone access section"))?;
    assert!(!section.enabled && section.can_change);

    // Flip the switch: the daemon turns it on, and pairing works with no other step.
    controller.intent(Intent::SetPhoneAccess { enabled: true });
    let view = frames
        .until("phone access on", |v| {
            settings(v)
                .is_some_and(|s| s.can_pair && s.phone_access.as_ref().is_some_and(|p| p.enabled))
        })
        .await?;
    assert!(daemon.phone_access_now().listening.is_some());
    let section = settings(&view).and_then(|s| s.phone_access.clone());
    assert_eq!(
        section.and_then(|p| p.notice).as_deref(),
        Some("Phone access is on.")
    );
    controller.intent(Intent::StartPairing);
    frames
        .until("a code", |v| {
            settings(v).is_some_and(|s| s.pairing.is_some())
        })
        .await?;

    // Turning it off takes the code away with it.
    controller.intent(Intent::SetPhoneAccess { enabled: false });
    let view = frames
        .until("phone access off", |v| {
            settings(v).is_some_and(|s| s.pairing.is_none() && s.pair_needs_phone_access)
        })
        .await?;
    assert!(daemon.phone_access_now().listening.is_none());
    assert!(settings(&view).is_some_and(|s| !s.can_pair));

    // A change the daemon refuses (a phone, or `--tcp` deciding) is reported, not swallowed.
    daemon.refuse_phone_access_changes(Some(
        "not allowed: only a local client may change phone access".to_owned(),
    ));
    controller.intent(Intent::SetPhoneAccess { enabled: true });
    let view = frames
        .until("the refusal", |v| {
            settings(v).is_some_and(|s| s.phone_access.as_ref().is_some_and(|p| p.error.is_some()))
        })
        .await?;
    let section = settings(&view).and_then(|s| s.phone_access.clone());
    assert!(section.is_some_and(|p| !p.enabled && !p.busy && p.can_change));

    // Offline, the switch is disabled with the usual reason.
    daemon.set_reachable(false);
    let view = frames
        .until("offline", |v| settings(v).is_some_and(|s| !s.online))
        .await?;
    let offline = settings(&view).ok_or_else(|| anyhow::anyhow!("settings"))?;
    assert!(!offline.can_pair);
    assert_eq!(
        offline.pair_disabled_reason.as_deref(),
        Some(OFFLINE_REASON)
    );
    assert!(offline.phone_access.as_ref().is_some_and(|p| !p.can_change));
    Ok(())
}

#[tokio::test]
async fn keep_awake_is_set_on_the_daemon_and_a_refusal_is_shown() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::empty();
    let (controller, frames) = start(&daemon, options(None));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::General,
    });
    let keep_awake = |v: &ot_app_core::AppView| settings(v).and_then(|s| s.keep_awake.clone());
    frames
        .until("keep awake read, off", |v| {
            keep_awake(v).is_some_and(|k| k.can_change && !k.enabled)
        })
        .await?;

    controller.intent(Intent::SetKeepAwake { enabled: true });
    frames
        .until("keep awake on", |v| {
            keep_awake(v).is_some_and(|k| k.enabled && !k.busy && k.status == "On")
        })
        .await?;
    assert!(daemon.keep_awake_now().enabled);

    daemon.refuse_keep_awake(Some("not allowed".to_owned()));
    controller.intent(Intent::SetKeepAwake { enabled: false });
    let view = frames
        .until("the refusal", |v| {
            keep_awake(v).is_some_and(|k| k.error.is_some())
        })
        .await?;
    assert!(keep_awake(&view).is_some_and(|k| k.enabled && !k.busy && k.can_change));
    assert!(daemon.keep_awake_now().enabled);
    Ok(())
}

#[tokio::test]
async fn the_power_section_follows_the_daemons_state_and_saves_to_it() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::empty();
    let (controller, frames) = start(&daemon, options(None));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::General,
    });
    let power = |v: &ot_app_core::AppView| settings(v).and_then(|s| s.power.clone());
    frames
        .until("the state read", |v| {
            power(v).is_some_and(|p| p.state == "On mains power: background work is running")
        })
        .await?;

    let mut status = daemon.power_now();
    status.on_battery = Some(true);
    status.profile = "batterySaver".to_owned();
    status.paused = true;
    daemon.set_power_status(status);
    frames
        .until("the state read again", |v| {
            power(v).is_some_and(|p| p.state == "On battery: background work is paused")
        })
        .await?;

    controller.intent(Intent::PowerSettings {
        input: ot_app_core::PowerInput::SetDuringTurns { on: false },
    });
    frames
        .until("the switch off", |v| {
            power(v).is_some_and(|p| !p.busy && p.turns.is_some_and(|t| !t.on))
        })
        .await?;
    assert!(!daemon.keep_awake_now().during_turns);
    Ok(())
}

#[tokio::test]
async fn worktree_settings_save_refresh_on_another_clients_change_and_go_read_only_offline()
-> anyhow::Result<()> {
    use ot_app_core::domain::{Patch, SettingsScope, WorktreeSettingsPatch};
    use ot_app_core::{WorktreeInput, WorktreeSourceKind};

    let daemon = MemoryDaemon::empty();
    let repository = daemon.add_repository("apex", None);
    let (controller, frames) = start(&daemon, options(None));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::Worktrees,
    });
    let view = frames
        .until("worktree settings loaded", |v| {
            settings(v)
                .is_some_and(|s| s.worktrees.can_change && s.worktrees.scope_groups.len() > 1)
        })
        .await?;
    let section = settings(&view)
        .ok_or_else(|| anyhow::anyhow!("settings"))?
        .worktrees
        .clone();
    assert_eq!(section.location.placeholder, "~/.openthrottle/worktrees");

    // A toggle saves at once; a text field only when committed.
    controller.intent(Intent::Worktrees {
        input: WorktreeInput::DeleteMergedToggled { on: true },
    });
    frames
        .until("the toggle saved", |v| {
            settings(v).is_some_and(|s| s.worktrees.delete_merged.on)
        })
        .await?;
    assert_eq!(daemon.worktree_writes(), 1);
    controller.intent(Intent::Worktrees {
        input: WorktreeInput::LocationCommitted {
            text: "nope".to_owned(),
        },
    });
    let view = frames
        .until("the refused location", |v| {
            settings(v).is_some_and(|s| s.worktrees.location.info.error.is_some())
        })
        .await?;
    let section = settings(&view)
        .ok_or_else(|| anyhow::anyhow!("settings"))?
        .worktrees
        .clone();
    assert_eq!(section.location.value, "");
    assert_eq!(daemon.worktree_writes(), 1, "a refused value is not stored");

    // The repository inherits, and another client's change to All repositories reaches it.
    controller.intent(Intent::Worktrees {
        input: WorktreeInput::ScopeChanged {
            repository_id: Some(repository.to_string()),
        },
    });
    frames
        .until("the repository's settings", |v| {
            settings(v).is_some_and(|s| {
                s.worktrees.scope_repository_id.is_some()
                    && s.worktrees.delete_merged.info.source == WorktreeSourceKind::Inherited
            })
        })
        .await?;
    daemon.edit_worktree_settings(
        SettingsScope::Global,
        WorktreeSettingsPatch {
            dry_run: Patch::Set(true),
            ..WorktreeSettingsPatch::default()
        },
    )?;
    frames
        .until("the inherited change", |v| {
            settings(v).is_some_and(|s| s.worktrees.dry_run.on)
        })
        .await?;

    // Offline, the values stay and every control is disabled.
    daemon.set_reachable(false);
    let view = frames
        .until("offline", |v| settings(v).is_some_and(|s| !s.online))
        .await?;
    let section = settings(&view)
        .ok_or_else(|| anyhow::anyhow!("settings"))?
        .worktrees
        .clone();
    assert!(section.loaded && section.stale && !section.can_change);
    assert!(section.dry_run.on && !section.dry_run.info.enabled);
    assert_eq!(section.disabled_reason.as_deref(), Some(OFFLINE_REASON));
    Ok(())
}

/// The settings on screen once `ready`; boxed, since a view held across every wait of a long test
/// overflows the test thread's stack.
pub(crate) async fn when_settings(
    frames: &Frames,
    what: &str,
    ready: impl Fn(&ot_app_core::SettingsView) -> bool,
) -> anyhow::Result<Box<ot_app_core::SettingsView>> {
    let view = Box::pin(frames.until(what, |v| settings(v).is_some_and(&ready))).await?;
    settings(&view)
        .map(|s| Box::new(s.clone()))
        .ok_or_else(|| anyhow::anyhow!("settings"))
}

/// OT plan 01a2bf4f: a project's link opens the scoped pages on it, each page is edited there, its
/// repository shows the values as the project's, and a reset clears only the page it is on.
#[tokio::test]
async fn every_scoped_page_is_edited_for_a_project_its_repositories_follow() -> anyhow::Result<()> {
    use ot_app_core::thread_settings::ThreadSettingsInput;
    use ot_app_core::{
        IssueSettingsInput, PermissionSettingsInput, SourceControlInput, WorktreeInput,
    };
    const FROM: &str = "From project Apex";

    let daemon = MemoryDaemon::empty();
    let repository = daemon.add_repository("apex-core", None);
    let project = daemon.add_project("Apex", &[repository]);
    let (controller, frames) = start(&daemon, options(None));
    let id = Some(project.to_string());
    let open = |page| controller.intent(Intent::OpenSettingsPage { page });

    controller.intent(Intent::OpenProjectSettings {
        project_id: project.to_string(),
    });
    let view = when_settings(&frames, "the project's worktree settings", |s| {
        let page = &s.worktrees;
        page.scope_project_id == id && page.can_change && page.scope_selected_label == "Apex"
    })
    .await?;
    assert!(view.worktrees.commands.is_none() && !view.worktrees.scope_can_reset);
    controller.intent(Intent::Worktrees {
        input: WorktreeInput::DeleteMergedToggled { on: true },
    });
    when_settings(&frames, "the project's own worktree setting", |s| {
        s.worktrees.delete_merged.info.source_label == "Set for this project"
    })
    .await?;

    // The next pages open on the same project.
    open(SettingsPage::SourceControl);
    let view = when_settings(&frames, "the project's source control", |s| {
        s.source_control.scope_project_id == id && s.source_control.can_change
    })
    .await?;
    assert!(view.source_control.forge_kind.is_none());
    controller.intent(Intent::SourceControl {
        input: SourceControlInput::RemoteCommitted {
            text: "upstream".to_owned(),
        },
    });
    when_settings(&frames, "the project's remote", |s| {
        s.source_control.remote.value == "upstream"
    })
    .await?;

    open(SettingsPage::Issues);
    when_settings(&frames, "the project's issues", |s| {
        s.issues.scope_project_id == id && s.issues.can_change
    })
    .await?;
    controller.intent(Intent::IssueSettings {
        input: IssueSettingsInput::TrackerChosen {
            tracker: "linear".to_owned(),
        },
    });
    let view = when_settings(&frames, "the project's tracker", |s| {
        s.issues.linear.is_some()
    })
    .await?;
    let login = view.issues.linear.as_ref().map(|l| l.api_key.can_edit);
    assert_eq!(login, Some(false), "a project has no login of its own");

    open(SettingsPage::Permissions);
    when_settings(&frames, "the project's permissions", |s| {
        let page = &s.thread_permissions;
        page.scope_project_id == id && page.default_access.enabled && !page.show_rules
    })
    .await?;
    controller.intent(Intent::PermissionSettings {
        input: PermissionSettingsInput::DefaultAccessChosen {
            id: "auto".to_owned(),
        },
    });
    when_settings(&frames, "the project's mode", |s| {
        s.thread_permissions.selected == "auto"
    })
    .await?;

    open(SettingsPage::Threads);
    let view = when_settings(&frames, "the project's thread settings", |s| {
        let page = &s.threads;
        page.scope_project_id == id && page.enabled && page.agent_options.len() > 1
    })
    .await?;
    assert!(!view.threads.show_device_rows);
    let agent = view.threads.agent_options[1].id.clone();
    controller.intent(Intent::ThreadSettings {
        input: ThreadSettingsInput::DefaultAgentChosen { id: agent.clone() },
    });
    when_settings(&frames, "the project's agent", |s| {
        s.threads.enabled && s.threads.agent_selected == agent && s.threads.scope_can_reset
    })
    .await?;

    // Its repository, on every page.
    controller.intent(Intent::ChooseSettingsScope {
        key: format!("repository:{repository}"),
    });
    let view = when_settings(&frames, "the repository's inherited agent", |s| {
        s.threads.default_agent.source_label == FROM
    })
    .await?;
    assert!(view.threads.agent_options[0].label.starts_with("Inherit ("));
    open(SettingsPage::Permissions);
    let view = when_settings(&frames, "the repository's inherited mode", |s| {
        s.thread_permissions.default_access.source_label == FROM
    })
    .await?;
    assert_eq!(
        view.thread_permissions.options[0].label,
        "Inherit from project Apex (Auto)"
    );
    open(SettingsPage::Worktrees);
    when_settings(
        &frames,
        "the repository's inherited worktree setting",
        |s| {
            let row = &s.worktrees.delete_merged;
            row.on && row.info.source_label == FROM
        },
    )
    .await?;
    open(SettingsPage::Issues);
    when_settings(&frames, "the repository's inherited tracker", |s| {
        s.issues.tracker.info.source_label == FROM
    })
    .await?;
    open(SettingsPage::SourceControl);
    let view = when_settings(&frames, "the repository's inherited remote", |s| {
        s.source_control.remote.info.source_label == FROM
            && s.source_control
                .scope_status
                .starts_with("Same as project Apex · 1 project has")
    })
    .await?;
    assert_eq!(view.source_control.base_branch.info.source_label, "Default");

    // Resetting the project here leaves its other pages alone.
    controller.intent(Intent::ChooseSettingsScope {
        key: format!("project:{project}"),
    });
    let view = when_settings(&frames, "a reset to offer", |s| {
        s.source_control.scope_project_id == id && s.source_control.scope_can_reset
    })
    .await?;
    assert_eq!(
        view.source_control.scope_reset_note,
        "Resetting goes back to All repositories"
    );
    controller.intent(Intent::SourceControl {
        input: SourceControlInput::ResetScope,
    });
    when_settings(&frames, "the reset", |s| {
        s.source_control.remote.value == "origin" && !s.source_control.scope_can_reset
    })
    .await?;
    let left = daemon.settings_overrides_now().projects;
    assert_eq!(left.len(), 1);
    assert!(left[0].worktrees);
    assert_eq!(
        left[0].keys.len(),
        3,
        "issues, permissions and threads stay"
    );
    Ok(())
}

/// OT plan 01a2bf4f: the inspector shows each layer for a typed key and a worktree field, an
/// override's row moves the same page there, and Reset all clears that setting only.
#[tokio::test]
async fn the_inspector_shows_layers_moves_the_scope_and_resets_one_setting() -> anyhow::Result<()> {
    use ot_app_core::setting_inspector::SettingInspectorInput as Input;
    use ot_client::domain::{Patch, SettingKey, SettingsScope, WorktreeSettingsPatch};
    use serde_json::json;

    let daemon = MemoryDaemon::empty();
    let repository = daemon.add_repository("shared", None);
    let project = daemon.add_project("Apex", &[repository]);
    daemon.add_project("Zebra", &[repository]);
    let (remote, base) = (
        SettingKey::SourceControlRemote,
        SettingKey::SourceControlBaseBranch,
    );
    let scopes = [
        (SettingsScope::Global, "all"),
        (SettingsScope::Project(project), "team"),
        (SettingsScope::Repository(repository), "own"),
    ];
    for (scope, value) in scopes {
        daemon.set_setting_now(scope, remote, &json!(value))?;
        daemon.set_setting_now(scope, base, &json!(value))?;
        let patch = WorktreeSettingsPatch {
            dry_run: Patch::Set(value != "team"),
            delete_merged: Patch::Set(true),
            ..WorktreeSettingsPatch::default()
        };
        daemon.edit_worktree_settings(scope, patch)?;
    }
    let (controller, frames) = start(&daemon, options(None));
    let send = |input| controller.intent(Intent::SettingInspector { input });
    let inspect = |key: &str, label: &str| {
        send(Input::Open {
            key: key.to_owned(),
            label: label.to_owned(),
        });
    };
    let go = |key: String| controller.intent(Intent::ChooseSettingsScope { key });
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::SourceControl,
    });
    when_settings(&frames, "source control", |s| s.source_control.can_change).await?;
    go(format!("repository:{repository}"));
    when_settings(&frames, "the repository", |s| {
        s.source_control.scope_repository_id.is_some() && s.source_control.can_change
    })
    .await?;

    inspect("sourceControl.remote", "Remote");
    let loaded =
        |s: &ot_app_core::SettingsView| s.inspector.as_ref().is_some_and(|i| !i.layers.is_empty());
    let view = when_settings(&frames, "the layers", loaded).await?;
    let shown = view.inspector.as_ref().expect("open");
    let layers: Vec<_> = shown
        .layers
        .iter()
        .map(|l| (l.name.as_deref(), l.value.as_str(), l.in_effect))
        .collect();
    assert_eq!(
        layers,
        [
            (Some("shared"), "own", true),
            (Some("Apex"), "team", false),
            (None, "all", false),
            (None, "origin", false),
        ]
    );
    let note = shown.project_note.as_deref().unwrap_or_default();
    assert!(
        note.contains("Apex applies because it is first by name"),
        "{note}"
    );
    assert_eq!(
        shown.overrides_heading,
        "Set for 1 project and 1 repository"
    );
    assert!(shown.overrides[1].current);

    // The project's row moves this page to it and closes the popover.
    go(shown.overrides[0].key.clone());
    when_settings(&frames, "the project on the same page", |s| {
        s.page == SettingsPage::SourceControl
            && s.source_control.scope_project_id == Some(project.to_string())
            && s.source_control.remote.value == "team"
            && s.inspector.is_none()
    })
    .await?;

    inspect("sourceControl.remote", "Remote");
    when_settings(&frames, "a reset to offer", |s| {
        s.inspector.as_ref().is_some_and(|i| i.can_reset)
    })
    .await?;
    send(Input::ResetAll);
    let view = when_settings(&frames, "the question", |s| {
        s.inspector.as_ref().is_some_and(|i| i.confirm.is_some())
    })
    .await?;
    let ask = view.inspector.as_ref().and_then(|i| i.confirm.clone());
    let ask = ask.map(|c| c.message).unwrap_or_default();
    assert!(ask.contains("1 project and 1 repository"), "{ask}");
    send(Input::ConfirmReset);
    when_settings(&frames, "the page inheriting again", |s| {
        s.source_control.remote.value == "all"
            && s.inspector.as_ref().is_some_and(|i| i.overrides.is_empty())
    })
    .await?;
    for (scope, value) in scopes {
        let is_global = scope == SettingsScope::Global;
        assert_eq!(daemon.get_setting_now(scope, remote)?.is_set, is_global);
        assert_eq!(daemon.get_setting_now(scope, base)?.value, json!(value));
    }

    // A worktree setting, the same way.
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::Worktrees,
    });
    when_settings(&frames, "worktrees", |s| {
        s.worktrees.can_change && s.inspector.is_none()
    })
    .await?;
    inspect("worktrees.dryRun", "Dry run");
    let view = when_settings(&frames, "the worktree layers", loaded).await?;
    let shown = view.inspector.as_ref().expect("open");
    let layers: Vec<_> = shown
        .layers
        .iter()
        .map(|l| (l.value.as_str(), l.in_effect))
        .collect();
    assert_eq!(layers, [("Off", true), ("On", false), ("Off", false)]);
    send(Input::ResetAll);
    send(Input::ConfirmReset);
    when_settings(&frames, "the worktree page inheriting again", |s| {
        s.worktrees.dry_run.on && s.inspector.as_ref().is_some_and(|i| i.overrides.is_empty())
    })
    .await?;
    let kept = daemon.worktree_settings_now(SettingsScope::Repository(repository))?;
    assert_eq!(
        (kept.stored.dry_run, kept.stored.delete_merged),
        (None, Some(true))
    );
    Ok(())
}

#[tokio::test]
async fn plan_detail_carries_descriptions_parsed_as_markdown() -> anyhow::Result<()> {
    use ot_app_core::markdown::{Block, Document};

    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    let view = frames
        .until("plans", |v| plans(v).is_some_and(|p| p.total > 0))
        .await?;
    let screens = plan_id_titled(
        plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?,
        "App screens on macOS and iOS",
    )?;
    controller.intent(Intent::OpenPlan { plan_id: screens });
    let view = frames
        .until("the detail with its description", |v| {
            detail(v).is_some_and(|d| d.description_doc.is_some() && !d.tasks.is_empty())
        })
        .await?;
    let detail = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;

    // The demo description exercises every block type, so both UIs can be checked against it.
    let doc: &Document = detail
        .description_doc
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("doc"))?;
    let has = |want: fn(&Block) -> bool| doc.blocks.iter().any(want);
    assert!(has(|b| matches!(b, Block::Heading { .. })));
    assert!(has(|b| matches!(b, Block::Paragraph { .. })));
    assert!(has(|b| matches!(b, Block::List { start: None, .. })));
    assert!(has(|b| matches!(b, Block::List { start: Some(1), .. })));
    assert!(has(|b| matches!(b, Block::Quote { .. })));
    assert!(has(
        |b| matches!(b, Block::Code { language: Some(l), .. } if l == "rust")
    ));
    assert!(has(|b| matches!(b, Block::Table { .. })));
    assert!(has(|b| matches!(b, Block::Rule)));
    assert!(
        detail
            .description
            .as_deref()
            .is_some_and(|d| d.contains("## Goal"))
    );

    let task = &detail.tasks[0];
    assert!(
        task.description
            .as_deref()
            .is_some_and(|d| d.starts_with("**"))
    );
    // A row previews its task's description as plain text, without the Markdown.
    let excerpt = task.description_excerpt.as_deref().unwrap_or_default();
    assert!(excerpt.starts_with("Shared screen models in app-core. Done when cargo xtask ci"));
    assert!(!excerpt.contains("**") && !excerpt.contains('`'));
    Ok(())
}

// ----- projects and repositories (ADR-25) -----

async fn open_projects(
    controller: &Controller,
    frames: &Frames,
) -> anyhow::Result<Box<ot_app_core::AppView>> {
    controller.intent(Intent::OpenTab { tab: Tab::Projects });
    frames
        .until("the projects list", |v| {
            v.tab == Tab::Projects
                && common::projects(v).is_some_and(|p| !p.rows.is_empty() && !p.stale)
        })
        .await
}

fn project_id_named(view: &ot_app_core::ProjectsView, name: &str) -> anyhow::Result<String> {
    view.rows
        .iter()
        .find(|r| r.name == name)
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("no project {name}"))
}

#[tokio::test]
async fn the_projects_tab_lists_projects_with_badges_and_opens_a_detail() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    let view = open_projects(&controller, &frames).await?;
    assert_eq!(view.title, "Projects");
    let list = common::projects(&view).ok_or_else(|| anyhow::anyhow!("projects"))?;
    let apex = list
        .rows
        .iter()
        .find(|r| r.name == "OpenThrottle Apex")
        .ok_or_else(|| anyhow::anyhow!("apex"))?;
    assert_eq!(apex.badge.abbreviation, "OA");
    assert_eq!(apex.repositories_label, "1 repository");
    assert_eq!(apex.plans_label, "8 plans");

    controller.intent(Intent::OpenProject {
        project_id: apex.id.clone(),
    });
    let view = frames
        .until("the project detail", |v| {
            common::project_detail(v).is_some_and(|d| !d.plans.is_empty() && !d.loading)
        })
        .await?;
    assert_eq!((view.tab, view.can_go_back), (Tab::Projects, true));
    let detail = common::project_detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert_eq!(detail.repositories.len(), 1);
    assert_eq!(detail.repositories[0].name, "apex");
    assert_eq!(detail.plans.len(), 8, "the project's plans");
    // The link picker offers active repositories that are not linked yet.
    assert_eq!(
        detail
            .linkable_repositories
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["native-apps", "openthrottle", "typescript"]
    );

    // Link it and unlink it again: the plans run in apex, so apex itself cannot be unlinked.
    let linkable = detail.linkable_repositories[0].id.clone();
    controller.intent(Intent::LinkRepository {
        repository_id: linkable.clone(),
    });
    let view = frames
        .until("the repository linked", |v| {
            common::project_detail(v).is_some_and(|d| d.repositories.len() == 2)
        })
        .await?;
    let detail = common::project_detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    let in_use = detail
        .repositories
        .iter()
        .find(|r| r.name == "apex")
        .ok_or_else(|| anyhow::anyhow!("apex"))?;
    assert!(!in_use.can_unlink);
    controller.intent(Intent::UnlinkRepository {
        repository_id: linkable,
    });
    frames
        .until("the repository unlinked", |v| {
            common::project_detail(v).is_some_and(|d| d.repositories.len() == 1)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_new_project_with_an_avatar_reaches_the_daemon_and_the_avatar_cache() -> anyhow::Result<()>
{
    let dir = std::env::temp_dir().join(format!("ot-avatar-cache-{}", uuid::Uuid::now_v7()));
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(Some(dir.clone())));
    open_projects(&controller, &frames).await?;

    controller.intent(Intent::OpenProjectEditor {
        project_id: None,
        seed: 5,
    });
    let view = frames
        .until("the editor", |v| {
            common::editor(v).is_some_and(|e| e.is_new && e.can_set_avatar)
        })
        .await?;
    assert_eq!(view.title, "New project");
    controller.intent(Intent::SetProjectName {
        name: "Web platform 2".to_owned(),
    });
    controller.intent(Intent::ShuffleProjectColor { seed: 3 });
    // The view sends the image it has already downscaled; oversize is refused at once.
    controller.intent(Intent::SetProjectAvatar {
        mime: "image/png".to_owned(),
        bytes: vec![0; 600 * 1024],
    });
    let view = frames
        .until("an avatar error", |v| {
            common::editor(v).is_some_and(|e| e.avatar_error.is_some())
        })
        .await?;
    assert!(
        common::editor(&view)
            .and_then(|e| e.avatar_error.clone())
            .is_some_and(|e| e.contains("512 KB"))
    );
    let image = b"\x89PNG-avatar".to_vec();
    controller.intent(Intent::SetProjectAvatar {
        mime: "image/png".to_owned(),
        bytes: image.clone(),
    });
    frames
        .until("a pending avatar", |v| {
            common::editor(v)
                .is_some_and(|e| e.avatar == ot_app_core::AvatarState::Pending && e.can_save)
        })
        .await?;
    controller.intent(Intent::SaveProject);

    // The new project opens on its own detail, and its badge carries the avatar.
    let view = frames
        .until("the new project's detail", |v| {
            common::project_detail(v)
                .is_some_and(|d| d.name == "Web platform 2" && d.badge.avatar.is_some())
        })
        .await?;
    let badge = common::project_detail(&view)
        .map(|d| d.badge.clone())
        .ok_or_else(|| anyhow::anyhow!("detail"))?;
    let avatar = badge.avatar.ok_or_else(|| anyhow::anyhow!("avatar ref"))?;
    // view -> app-core -> API: the daemon holds it ...
    let project_id: ot_app_core::domain::ProjectId = avatar.project_id.parse()?;
    let stored = daemon
        .project_avatar(project_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no avatar on the daemon"))?;
    assert_eq!(stored.data.0, image);
    assert_eq!(stored.version, avatar.version);
    // ... and API -> cache: the view reads it from the avatar cache by (id, version).
    let started = std::time::Instant::now();
    let cached = loop {
        if let Some(image) = controller.avatar(&avatar.project_id, avatar.version) {
            break image;
        }
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(5),
            "avatar never cached"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert_eq!(
        (cached.mime.as_str(), cached.bytes),
        ("image/png", image.clone())
    );
    assert_eq!(
        controller.avatar(&avatar.project_id, avatar.version + 1),
        None
    );
    drop(controller);

    // A later start with the daemon down still has it: it is part of the offline cache.
    let offline = MemoryDaemon::new(quick_demo());
    offline.set_reachable(false);
    let (again, _frames) = start(&offline, options(Some(dir)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        again
            .avatar(&avatar.project_id, avatar.version)
            .map(|i| i.bytes),
        Some(image)
    );
    Ok(())
}

#[tokio::test]
async fn editing_a_project_changes_its_badge_everywhere_and_removing_the_avatar_clears_it()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    let view = open_projects(&controller, &frames).await?;
    let id = project_id_named(
        common::projects(&view).ok_or_else(|| anyhow::anyhow!("projects"))?,
        "Web platform",
    )?;
    controller.intent(Intent::OpenProjectEditor {
        project_id: Some(id.clone()),
        seed: 0,
    });
    frames
        .until("the editor on the project", |v| {
            common::editor(v).is_some_and(|e| e.name == "Web platform" && !e.is_new)
        })
        .await?;
    controller.intent(Intent::SetProjectAbbreviation {
        abbreviation: "wp".to_owned(),
    });
    controller.intent(Intent::SetProjectColor {
        hex: "#FFEB3B".to_owned(),
    });
    let view = frames
        .until("a custom color", |v| {
            common::editor(v).is_some_and(|e| e.custom_color && e.can_save)
        })
        .await?;
    assert_eq!(
        common::editor(&view)
            .map(|e| (e.badge.abbreviation.clone(), e.badge.text_color_hex.clone())),
        Some(("WP".to_owned(), "#000000".to_owned()))
    );
    controller.intent(Intent::SaveProject);
    let view = frames
        .until("back on the list with the new badge", |v| {
            common::projects(v).is_some_and(|p| {
                p.rows
                    .iter()
                    .any(|r| r.name == "Web platform" && r.badge.abbreviation == "WP")
            })
        })
        .await?;
    let row = common::projects(&view)
        .and_then(|p| p.rows.iter().find(|r| r.name == "Web platform"))
        .ok_or_else(|| anyhow::anyhow!("row"))?;
    assert_eq!(row.badge.color_hex, "#FFEB3B");

    // Removing an avatar: set one, then remove it.
    let project_id: ot_app_core::domain::ProjectId = id.parse()?;
    controller.intent(Intent::OpenProjectEditor {
        project_id: Some(id.clone()),
        seed: 0,
    });
    controller.intent(Intent::SetProjectAvatar {
        mime: "image/jpeg".to_owned(),
        bytes: vec![1, 2, 3],
    });
    controller.intent(Intent::SaveProject);
    frames
        .until("an avatar on the list", |v| {
            common::projects(v).is_some_and(|p| {
                p.rows
                    .iter()
                    .any(|r| r.name == "Web platform" && r.badge.avatar.is_some())
            })
        })
        .await?;
    controller.intent(Intent::OpenProjectEditor {
        project_id: Some(id),
        seed: 0,
    });
    frames
        .until("the editor with its avatar", |v| {
            common::editor(v).is_some_and(|e| e.avatar == ot_app_core::AvatarState::Current)
        })
        .await?;
    controller.intent(Intent::RemoveProjectAvatar);
    controller.intent(Intent::SaveProject);
    frames
        .until("no avatar", |v| {
            common::projects(v).is_some_and(|p| {
                p.rows
                    .iter()
                    .any(|r| r.name == "Web platform" && r.badge.avatar.is_none())
            })
        })
        .await?;
    assert_eq!(
        daemon
            .project_now(project_id)
            .map(|p| p.project.avatar_version),
        Some(None)
    );
    Ok(())
}

#[tokio::test]
async fn the_repositories_tab_hides_archived_ones_and_explains_a_refused_delete()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    let view = frames
        .until("the repositories", |v| {
            common::repositories(v).is_some_and(|r| !r.rows.is_empty() && !r.stale)
        })
        .await?;
    let list = common::repositories(&view).ok_or_else(|| anyhow::anyhow!("repositories"))?;
    assert_eq!(
        list.rows
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["apex", "openthrottle", "native-apps", "typescript"],
        "docs-site is archived"
    );
    assert_eq!(
        list.tabs
            .iter()
            .map(|t| (t.tab, t.count))
            .collect::<Vec<_>>(),
        [
            (RepositoriesTab::All, 4),
            (RepositoriesTab::InAProject, 3),
            (RepositoriesTab::NoProject, 1),
            (RepositoriesTab::Archived, 1),
        ]
    );
    controller.intent(Intent::Repositories {
        input: RepositoriesInput::SetTab {
            tab: RepositoriesTab::Archived,
        },
    });
    let view = frames
        .until("archived shown", |v| {
            common::repositories(v).is_some_and(|r| r.tab == RepositoriesTab::Archived)
        })
        .await?;
    let archived = common::repositories(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert_eq!(
        archived
            .rows
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["docs-site"]
    );
    controller.intent(Intent::Repositories {
        input: RepositoriesInput::SetTab {
            tab: RepositoriesTab::All,
        },
    });

    // A repository with only ledger history: the checkouts say it may go, the daemon says no.
    let ledger = daemon.add_repository("ledgered", None);
    daemon.add_ledger_rows(ledger, 12);
    let view = frames
        .until("the new repository (live)", |v| {
            common::repositories(v).is_some_and(|r| r.rows.iter().any(|row| row.name == "ledgered"))
        })
        .await?;
    let row = common::repositories(&view)
        .and_then(|r| r.rows.iter().find(|row| row.name == "ledgered"))
        .ok_or_else(|| anyhow::anyhow!("row"))?;
    controller.intent(Intent::OpenRepository {
        repository_id: row.id.clone(),
    });
    frames
        .until("a deletable repository", |v| {
            common::repository(v).is_some_and(|r| r.name == "ledgered" && r.can_delete)
        })
        .await?;
    controller.intent(Intent::DeleteRepository);
    let view = frames
        .until("the refusal", |v| !v.toasts.is_empty())
        .await?;
    // A refused delete leaves the screen as it was: an error toast, not a banner.
    assert_eq!(
        common::repository(&view).and_then(|r| r.banner.clone()),
        None
    );
    assert_eq!(view.toasts[0].title, "Could not delete the repository");
    assert_eq!(
        view.toasts[0].copy_text.as_deref(),
        Some("This repository has history (0 checkouts, 12 commits). Archive it instead.")
    );
    controller.intent(Intent::ArchiveRepository);
    frames
        .until("archived", |v| {
            common::repository(v).is_some_and(|r| r.archived)
        })
        .await?;
    controller.intent(Intent::Back);
    controller.intent(Intent::Repositories {
        input: RepositoriesInput::SetTab {
            tab: RepositoriesTab::All,
        },
    });
    frames
        .until("hidden again", |v| {
            common::repositories(v).is_some_and(|r| r.rows.iter().all(|row| row.name != "ledgered"))
        })
        .await?;

    // One with nothing at all is deleted, and the screen goes back to the list.
    let plain = daemon.add_repository("scratch", None);
    controller.intent(Intent::OpenRepository {
        repository_id: plain.to_string(),
    });
    frames
        .until("the scratch repository", |v| {
            common::repository(v).is_some_and(|r| r.name == "scratch" && r.can_delete)
        })
        .await?;
    controller.intent(Intent::DeleteRepository);
    frames
        .until("back on the list", |v| {
            common::repositories(v).is_some_and(|r| r.rows.iter().all(|row| row.name != "scratch"))
        })
        .await?;
    assert!(daemon.repository_now(plain).is_none());
    Ok(())
}

#[tokio::test]
async fn make_primary_swaps_a_clone_and_the_primary_and_waits_for_a_run() -> anyhow::Result<()> {
    use ot_app_core::domain::CheckoutKind;
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    let repository = daemon.add_repository("swap", None);
    daemon.add_checkout_of_kind(repository, CheckoutKind::Primary, "/code/swap", false);
    let clone = daemon.add_checkout_of_kind(repository, CheckoutKind::Clone, "/code/swap-2", false);
    let busy_clone =
        daemon.add_checkout_of_kind(repository, CheckoutKind::Clone, "/code/swap-3", true);
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    controller.intent(Intent::OpenRepository {
        repository_id: repository.to_string(),
    });
    let view = frames
        .until("the checkouts", |v| {
            common::repository(v).is_some_and(|r| r.checkouts.len() == 3)
        })
        .await?;
    let detail = common::repository(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    let row = |path: &str| {
        detail
            .checkouts
            .iter()
            .find(|c| c.path == path)
            .ok_or_else(|| anyhow::anyhow!("{path}"))
    };
    let (primary, idle, busy) = (
        row("/code/swap")?,
        row("/code/swap-2")?,
        row("/code/swap-3")?,
    );
    assert!(!primary.make_primary_shown && !primary.can_make_primary);
    assert!(idle.make_primary_shown && idle.can_make_primary);
    assert_eq!(idle.make_primary_label, "Make primary");
    assert!(busy.make_primary_shown && !busy.can_make_primary);
    assert_eq!(
        busy.make_primary_disabled_reason.as_deref(),
        Some("In use by a run")
    );

    // A busy clone's action does nothing: the screen refuses it before the daemon would.
    controller.intent(Intent::MakeCheckoutPrimary {
        checkout_id: busy_clone.to_string(),
    });
    controller.intent(Intent::MakeCheckoutPrimary {
        checkout_id: clone.to_string(),
    });
    let view = frames
        .until("swapped", |v| {
            common::repository(v).is_some_and(|r| {
                r.checkouts
                    .iter()
                    .any(|c| c.path == "/code/swap-2" && c.kind_label == "Primary")
            })
        })
        .await?;
    let detail = common::repository(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert_eq!(
        detail
            .checkouts
            .iter()
            .map(|c| (c.path.as_str(), c.kind_label.as_str()))
            .collect::<Vec<_>>(),
        [
            ("/code/swap-2", "Primary"),
            ("/code/swap", "Clone"),
            ("/code/swap-3", "Clone"),
        ]
    );
    assert!(view.toasts.is_empty());
    // The daemon refuses a worktree or the primary itself, and a busy clone.
    let refused = daemon.checkout_make_primary(clone).await;
    assert!(refused.is_err(), "already the primary");
    let refused = daemon.checkout_make_primary(busy_clone).await;
    assert!(
        refused.is_err_and(|f| f.to_string().contains("SKIPPED_ACTIVE_RUN")),
        "a run works in it"
    );
    Ok(())
}

#[tokio::test]
async fn a_repository_detail_shows_checkouts_busy_state_projects_and_renames() -> anyhow::Result<()>
{
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    controller.intent(Intent::OpenTab {
        tab: Tab::Repositories,
    });
    let view = frames
        .until("the repositories", |v| {
            common::repositories(v).is_some_and(|r| !r.rows.is_empty())
        })
        .await?;
    let apex = common::repositories(&view)
        .and_then(|r| r.rows.iter().find(|row| row.name == "apex"))
        .ok_or_else(|| anyhow::anyhow!("apex"))?
        .id
        .clone();
    controller.intent(Intent::OpenRepository {
        repository_id: apex,
    });
    let view = frames
        .until("the detail", |v| {
            common::repository(v).is_some_and(|r| r.checkouts.len() == 3)
        })
        .await?;
    let detail = common::repository(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert_eq!(
        detail.remote_url.as_deref(),
        Some("https://github.com/OpenThrottle/apex")
    );
    assert_eq!(detail.default_branch.as_deref(), Some("main"));
    assert!(detail.busy);
    assert_eq!(
        detail.busy_label.as_deref(),
        Some("A run is working in 1 of 3 checkouts")
    );
    // The primary, then the second clone, then the worktree, each labelled.
    assert_eq!(
        detail
            .checkouts
            .iter()
            .map(|c| (c.name.as_str(), c.kind_label.as_str()))
            .collect::<Vec<_>>(),
        [
            ("apex", "Primary"),
            ("apex-scratch", "Clone"),
            ("feature", "Worktree"),
        ]
    );
    assert_eq!(
        detail
            .projects
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["OpenThrottle Apex"]
    );
    assert!(!detail.can_delete);

    controller.intent(Intent::RenameRepository {
        name: "apex-core".to_owned(),
    });
    frames
        .until("renamed", |v| {
            common::repository(v).is_some_and(|r| r.name == "apex-core" && !r.working)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn plan_rows_carry_the_project_badge_and_the_list_filters_by_project() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    show_every_plan_newest_first(&controller);
    let view = frames
        .until("badges on the plans", |v| {
            plans(v).is_some_and(|p| {
                p.rows.iter().any(|r| r.project.is_some()) && !p.projects.is_empty()
            })
        })
        .await?;
    let list = plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?;
    let row = list
        .rows
        .iter()
        .find_map(|r| r.project.as_ref())
        .ok_or_else(|| anyhow::anyhow!("a badge"))?;
    assert_eq!(
        (row.name.as_str(), row.badge.abbreviation.as_str()),
        ("OpenThrottle Apex", "OA")
    );
    assert!(
        list.rows.iter().any(|r| r.project.is_none()),
        "older plans have no project"
    );

    controller.intent(Intent::SetPlanProjectFilter {
        project_id: Some(row.id.clone()),
    });
    let view = frames
        .until("only the project's plans", |v| {
            plans(v).is_some_and(|p| {
                p.project_filter.is_some()
                    && p.rows.len() == 8
                    && p.rows.iter().all(|r| r.project.is_some())
            })
        })
        .await?;
    assert_eq!(
        plans(&view)
            .and_then(|p| p.project_filter.as_ref())
            .map(|p| p.name.as_str()),
        Some("OpenThrottle Apex")
    );
    controller.intent(Intent::SetPlanProjectFilter { project_id: None });
    frames
        .until("every plan again", |v| {
            plans(v).is_some_and(|p| p.project_filter.is_none() && p.rows.len() > 8)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_plan_names_its_project_and_repository_and_moves_to_another_project() -> anyhow::Result<()>
{
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    let view = frames
        .until("the plans", |v| {
            plans(v).is_some_and(|p| p.total >= 6 && !p.stale)
        })
        .await?;
    let bench = plan_id_titled(
        plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?,
        "Rust-native rebuild: spikes",
    )?;
    controller.intent(Intent::OpenPlan {
        plan_id: bench.clone(),
    });
    let view = frames
        .until("the project and repository by name", |v| {
            detail(v).is_some_and(|d| {
                d.project
                    .as_ref()
                    .is_some_and(|p| p.name == "OpenThrottle Apex")
                    && d.repository.as_deref() == Some("apex")
            })
        })
        .await?;
    let shown = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    assert!(shown.repository_id.is_some(), "the id stays for the picker");
    assert!(shown.can_change_project);

    controller.intent(Intent::ChangePlanProject);
    let view = frames
        .until("the picker", |v| {
            detail(v).is_some_and(|d| d.project_edit.is_some())
        })
        .await?;
    let picker = detail(&view)
        .and_then(|d| d.project_edit.as_ref())
        .ok_or_else(|| anyhow::anyhow!("picker"))?;
    assert_eq!(picker.projects.len(), 8, "the demo seeds eight projects");
    assert!(!picker.can_save, "nothing changed yet");
    let platform = picker
        .projects
        .iter()
        .find(|p| p.project.name == "Web platform")
        .ok_or_else(|| anyhow::anyhow!("platform"))?
        .project
        .id
        .clone();

    // The repository picker follows the project: only its active repositories, and its single
    // one is preselected.
    controller.intent(Intent::PickPlanProject {
        project_id: Some(platform.clone()),
    });
    let view = frames
        .until("the project's repositories", |v| {
            detail(v)
                .and_then(|d| d.project_edit.as_ref())
                .is_some_and(|p| {
                    p.repositories.len() == 1 && p.selected_repository_id.is_some() && p.can_save
                })
        })
        .await?;
    let picker = detail(&view)
        .and_then(|d| d.project_edit.as_ref())
        .ok_or_else(|| anyhow::anyhow!("picker"))?;
    assert_eq!(
        picker.repositories[0].name, "openthrottle",
        "docs-site is archived"
    );
    // A repository outside the project is not accepted.
    let apex_id = shown
        .repository_id
        .clone()
        .ok_or_else(|| anyhow::anyhow!("repo id"))?;
    controller.intent(Intent::PickPlanRepository {
        repository_id: Some(apex_id),
    });
    controller.intent(Intent::SavePlanProject);

    let view = frames
        .until("saved", |v| {
            detail(v).is_some_and(|d| {
                d.project_edit.is_none()
                    && d.project.as_ref().is_some_and(|p| p.name == "Web platform")
            })
        })
        .await?;
    assert_eq!(
        detail(&view).and_then(|d| d.repository.clone()).as_deref(),
        Some("openthrottle")
    );
    let bench_id: PlanId = bench.parse()?;
    let stored = daemon
        .plan_now(bench_id)
        .ok_or_else(|| anyhow::anyhow!("plan"))?;
    assert_eq!(stored.project_id.map(|p| p.to_string()), Some(platform));
    assert!(stored.repository_id.is_some());

    // Clearing the project keeps working, and a conflict at the daemon reads as a sentence.
    controller.intent(Intent::ChangePlanProject);
    controller.intent(Intent::PickPlanProject { project_id: None });
    controller.intent(Intent::SavePlanProject);
    frames
        .until("no project", |v| {
            detail(v).is_some_and(|d| d.project_edit.is_none() && d.project.is_none())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn project_and_repository_changes_by_others_refresh_the_open_screens() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    open_projects(&controller, &frames).await?;
    while daemon.entity_subscriptions().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Someone else (an agent, `ot`) creates a project: the open list shows it, unprompted.
    let repository = daemon.add_repository("fresh", None);
    daemon.add_project("Agent made", &[repository]);
    frames
        .until("the new project, live", |v| {
            common::projects(v).is_some_and(|p| p.rows.iter().any(|r| r.name == "Agent made"))
        })
        .await?;

    // And renames a repository while its detail is open.
    controller.intent(Intent::OpenRepository {
        repository_id: repository.to_string(),
    });
    frames
        .until("the repository", |v| {
            common::repository(v).is_some_and(|r| r.name == "fresh" && r.projects.len() == 1)
        })
        .await?;
    daemon
        .repository_update(
            repository,
            ot_app_core::domain::RepositoryPatch {
                name: Some("renamed".to_owned()),
                ..Default::default()
            },
        )
        .await?;
    frames
        .until("the new name, live", |v| {
            v.title == "renamed" && common::repository(v).is_some_and(|r| r.name == "renamed")
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn settings_lists_the_agents_and_a_plan_runs_on_the_driver_picked_for_it()
-> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));

    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::AgentClis,
    });
    let view = frames
        .until("the agents", |v| {
            settings(v).is_some_and(|s| s.agents.len() == 4)
        })
        .await?;
    let agents = &settings(&view)
        .ok_or_else(|| anyhow::anyhow!("settings"))?
        .agents;
    assert_eq!(agents[0].status_label, "Ready");
    assert_eq!(
        agents[0].account.as_deref(),
        Some("Claude Max: you@example.com")
    );
    assert_eq!(agents[2].status_label, "Not installed");
    assert!(agents[2].fix.is_some());
    controller.intent(Intent::RefreshAgents);
    frames
        .until("refreshed", |v| {
            settings(v).is_some_and(|s| s.agents_loaded && !s.agents_refreshing)
        })
        .await?;

    controller.intent(Intent::OpenTab { tab: Tab::Plans });
    let list = frames
        .until("the plans list", |v| {
            plans(v).is_some_and(|p| p.total >= 6 && !p.stale)
        })
        .await?;
    let list = plans(&list).ok_or_else(|| anyhow::anyhow!("plans"))?;
    let bench = plan_id_titled(list, "Rust-native rebuild: spikes")?;
    controller.intent(Intent::OpenPlan { plan_id: bench });
    frames
        .until("the run configuration", |v| {
            detail(v).is_some_and(|d| d.run_config.loaded && d.run_config.drivers.len() == 4)
        })
        .await?;
    controller.intent(Intent::SetPlanRunDriver {
        driver: "codex".to_owned(),
    });
    frames
        .until("codex picked", |v| {
            detail(v).is_some_and(|d| d.run_config.driver_id == "codex" && d.run_config.can_edit)
        })
        .await?;
    controller.intent(Intent::SetPlanRunModel {
        model: Some("gpt-5.6-terra".to_owned()),
    });
    frames
        .until("the model picked", |v| {
            detail(v).is_some_and(|d| {
                d.run_config
                    .models
                    .iter()
                    .any(|m| m.selected && m.id == "gpt-5.6-terra")
            })
        })
        .await?;
    controller.intent(Intent::StartRun);
    let view = frames
        .until("the live run on codex", |v| {
            run(v).is_some_and(|r| r.is_running)
        })
        .await?;
    let started = run(&view).ok_or_else(|| anyhow::anyhow!("run"))?;
    assert!(
        started
            .run_detail
            .as_deref()
            .is_some_and(|d| d.starts_with("codex · gpt-5.6-terra")),
        "the run started on the picked driver and model: {:?}",
        started.run_detail
    );
    Ok(())
}

#[tokio::test]
async fn a_plan_resolves_its_references_in_one_call_and_opens_them() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));
    let first = frames
        .until("the first page", |v| {
            v.connection.online && plans(v).is_some_and(|p| !p.loading && p.rows.len() > 1)
        })
        .await?;
    let target = plans(&first)
        .and_then(|p| p.rows.first())
        .ok_or_else(|| anyhow::anyhow!("a plan"))?
        .clone();

    let now = ot_app_core::domain::UnixMillis::now();
    let linking = PlanId::new_v7();
    daemon.insert_plan(
        ot_app_core::domain::Plan {
            id: linking,
            title: "Links".to_owned(),
            description: Some(format!(
                "Builds on `{}`, not {}.",
                target.id,
                PlanId::new_v7()
            )),
            status: WorkStatus::Pending,
            author: "matt".to_owned(),
            category: "feature".to_owned(),
            summary: None,
            created_at: now,
            updated_at: now,
            completed_at: None,
            assignee: None,
            run_config: None,
            job_run_hooks: None,
            repository_id: None,
            project_id: None,
        },
        Vec::new(),
    );
    controller.intent(Intent::OpenPlan {
        plan_id: linking.to_string(),
    });
    let view = frames
        .until("the reference resolved", |v| {
            detail(v).is_some_and(|d| d.plan_id == linking.to_string() && !d.references.is_empty())
        })
        .await?;
    let refs = &detail(&view)
        .ok_or_else(|| anyhow::anyhow!("detail"))?
        .references;
    assert_eq!(refs.len(), 1, "the unknown id stays text");
    assert_eq!(refs[0].id, target.id);
    assert_eq!(refs[0].title, target.title);
    assert_eq!(daemon.resolve_calls(), 1, "one item.resolve for the screen");

    controller.intent(Intent::OpenReference {
        id: target.id.clone(),
    });
    frames
        .until("the referenced plan", |v| {
            detail(v).is_some_and(|d| d.plan_id == target.id && !d.loading)
        })
        .await?;
    Ok(())
}

/// A start the daemon refuses because the plan has no repository to run in (plan 01a239ed) is
/// shown on the detail where start was pressed, not as a toast or a failed run: no run joins the
/// plan's history, and the notice's button opens the repository picker in the inspector.
#[tokio::test]
async fn a_start_with_nowhere_to_run_is_refused_inline_with_the_fix() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let plan_id = daemon.bench_plan_id();
    daemon.refuse_start(
        plan_id,
        ot_client::Conflict::RunTargetNone {
            plan_id,
            project_id: None,
        },
    );
    let (controller, frames) = start(&daemon, options(None));
    frames.until("online", |v| v.connection.online).await?;
    controller.intent(Intent::OpenPlan {
        plan_id: plan_id.to_string(),
    });
    let view = frames
        .until("the plan detail", |v| {
            detail(v).is_some_and(|d| d.can_start_run && !d.tasks.is_empty())
        })
        .await?;
    let runs_before = detail(&view).map(|d| d.runs.len());
    controller.intent(Intent::SetInspectorOpen { open: false });
    controller.intent(Intent::StartRun);

    let view = frames
        .until("the refusal", |v| {
            detail(v).is_some_and(|d| d.start_problem.is_some())
        })
        .await?;
    let screen = detail(&view).ok_or_else(|| anyhow::anyhow!("detail"))?;
    let problem = screen
        .start_problem
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("start problem"))?;
    assert_eq!(
        problem.message,
        "This plan has no repository to run in. Set one on the plan or its project."
    );
    assert_eq!(problem.action_label, "Pick a repository");
    assert_eq!(screen.runs.len(), runs_before.unwrap_or_default(), "no run");
    assert!(screen.active_run_id.is_none());
    assert!(screen.can_start_run, "start can be pressed again");
    assert!(view.toasts.is_empty(), "shown inline, not as a toast");
    assert!(run(&view).is_none(), "the detail stays on screen");

    controller.intent(Intent::ChangePlanProject);
    frames
        .until("the picker, in an open inspector", |v| {
            detail(v).is_some_and(|d| d.project_edit.is_some() && d.inspector_open)
        })
        .await?;
    Ok(())
}
