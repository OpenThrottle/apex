//! The whole app headless: the driver over the in-memory daemon, through navigation, search,
//! running and cancelling, going offline and coming back, and the offline cache.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Frames, detail, plans, run, search};
use ot_app_core::client::AppClient;
use ot_app_core::domain::{PlanId, RunStatus, WorkStatus};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, ConnectionStatus, Intent, OFFLINE_REASON, PlanFilter, ScreenView, Tab, Tone,
};

fn quick_demo() -> Demo {
    Demo {
        tasks: 3,
        lines_per_second: 500,
        task_duration: Duration::from_millis(150),
        autostart: false,
        start_on_run: false,
    }
}

fn options(cache_dir: Option<std::path::PathBuf>) -> Options {
    Options {
        cache_dir,
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
    }
}

fn start(daemon: &MemoryDaemon, opts: Options) -> (Controller, Arc<Frames>) {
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

fn plan_id_titled(view: &ot_app_core::PlansView, title: &str) -> anyhow::Result<String> {
    view.rows
        .iter()
        .find(|r| r.title == title)
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("no plan {title}"))
}

#[tokio::test]
async fn browse_plans_open_a_plan_start_its_run_and_watch_it_finish() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, options(None));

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
    assert!(
        finished.log_lines.iter().any(|l| l.contains("→ Done")),
        "task status lines"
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

    let view = frames
        .until("the first page", |v| {
            v.connection.online && plans(v).is_some_and(|p| !p.stale && !p.loading)
        })
        .await?;
    let list = plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?;
    assert_eq!(list.rows.len(), 100, "one page");
    assert_eq!(
        daemon.plan_page_calls(),
        1,
        "the first open is one plan.page call"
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
    assert_eq!(daemon.plan_page_calls(), 4, "one call a page");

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
        },
        Vec::new(),
    );
    let still =
        plans(&frames.last().ok_or_else(|| anyhow::anyhow!("a frame"))?).map(|p| p.rows.len());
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
        // Let the debounced write land, then stop the app.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // A new app, the daemon unreachable from the start.
    let down = MemoryDaemon::empty();
    down.set_reachable(false);
    let (controller, frames) = start(&down, options(Some(dir.clone())));
    let view = frames
        .until("cached plans", |v| plans(v).is_some_and(|p| p.total >= 6))
        .await?;
    assert!(
        plans(&view).is_some_and(|p| p.stale),
        "cached data is stale"
    );
    let view = frames
        .until("offline", |v| {
            v.connection.status == ConnectionStatus::Offline
        })
        .await?;
    assert!(plans(&view).is_some_and(|p| p.stale && p.total >= 6));

    // The cached run screen, too, with its writes disabled.
    controller.intent(Intent::OpenRun {
        plan_id: MemoryDaemon::new(quick_demo()).bench_plan_id().to_string(),
        run_id: None,
    });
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
    let _ = RunStatus::Completed;
    std::fs::remove_dir_all(&dir)?;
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
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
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
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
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
