//! The driver over the demo source, headless: no UI, no daemon.

use std::time::Duration;

use crate::common::{Frames, run};
use ot_app_core::Tone;
use ot_app_core::driver::{self, Demo, Options, Source};

#[tokio::test]
async fn a_demo_run_streams_to_completion_at_frame_rate() -> anyhow::Result<()> {
    let frames = Frames::new();
    let demo = Demo {
        tasks: 3,
        lines_per_second: 5_000,
        task_duration: Duration::from_millis(200),
        autostart: true,
        start_on_run: true,
        onboarding: Default::default(),
    };
    let _controller = driver::spawn(Source::Demo(demo), Options::default(), frames.clone());

    let view = frames
        .until("the run to complete", |v| {
            run(v).is_some_and(|r| {
                r.banner_tone == Tone::Success && r.subtitle == "3 of 3 tasks done"
            })
        })
        .await?;
    let run_view = run(&view).ok_or_else(|| anyhow::anyhow!("not the run screen"))?;
    assert!(run_view.log_hidden > 0, "3,000 lines overflow the window");
    assert_eq!(run_view.run_status_label, "Completed");
    assert!(!run_view.is_running);
    // ~600 ms of streaming at one frame per 16 ms is ~40 frames, never one per line (~3,000).
    let count = frames.count();
    assert!(
        count < 150,
        "{count} frames: views must be coalesced per frame"
    );
    Ok(())
}

/// Wait up to five seconds for `done`.
async fn wait_for(what: &str, mut done: impl FnMut() -> bool) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    while !done() {
        if started.elapsed() > Duration::from_secs(5) {
            anyhow::bail!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tokio::test]
async fn only_the_primary_window_writes_the_offline_cache_and_the_next_takes_over_when_it_closes()
-> anyhow::Result<()> {
    use ot_app_core::window_group::WindowGroup;

    let dir = tempfile::tempdir()?;
    let cache = dir.path().join(ot_app_core::cache::FILE);
    let group = WindowGroup::new();
    // The primary writes nowhere here, so the file shows who wrote it: only the other window.
    let primary = driver::spawn(
        Source::Demo(Demo::default()),
        Options {
            window: Some(group.seat(0)),
            ..Options::default()
        },
        Frames::new(),
    );
    let other = driver::spawn(
        Source::Demo(Demo::default()),
        Options {
            cache_dir: Some(dir.path().to_owned()),
            persist_interval: Duration::from_millis(20),
            window: Some(group.seat(1)),
            ..Options::default()
        },
        Frames::new(),
    );
    wait_for("both windows to join", || {
        group.primary() == Some(0) && group.front() == Some(1)
    })
    .await?;
    other.intent(ot_app_core::Intent::Refresh);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !cache.exists(),
        "a window that is not the primary does not write it"
    );

    // The primary window closes: its driver stops and leaves the group, and the other window
    // writes what it kept.
    drop(primary);
    wait_for("the other window to take over", || {
        group.primary() == Some(1)
    })
    .await?;
    wait_for("the new primary to write the cache", || cache.exists()).await?;
    drop(other);
    Ok(())
}

/// A daemon reached over a poorer route, with a better one that comes up later (plan 01a2a1cb,
/// R7): the connector probes it every `failback_interval` and the app moves over.
#[derive(Clone)]
struct Routed {
    daemon: ot_app_core::memory::MemoryDaemon,
    route: std::sync::Arc<std::sync::Mutex<ot_client::route::RouteKind>>,
    lan_up: std::sync::Arc<std::sync::atomic::AtomicBool>,
    probes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl ot_app_core::client::Connector for Routed {
    type Client = ot_app_core::memory::MemoryDaemon;

    async fn connect(&self) -> ot_app_core::client::Fallible<std::sync::Arc<Self::Client>> {
        ot_app_core::client::Connector::connect(&self.daemon).await
    }

    fn route(&self) -> Option<ot_client::route::RouteKind> {
        Some(*self.route.lock().unwrap_or_else(|e| e.into_inner()))
    }

    async fn failback(&self) -> Option<std::sync::Arc<Self::Client>> {
        use std::sync::atomic::Ordering;
        self.probes.fetch_add(1, Ordering::SeqCst);
        if !self.lan_up.load(Ordering::SeqCst) {
            return None;
        }
        *self.route.lock().unwrap_or_else(|e| e.into_inner()) = ot_client::route::RouteKind::Lan;
        Some(std::sync::Arc::new(self.daemon.clone()))
    }
}

#[tokio::test]
async fn the_app_shows_its_route_and_moves_back_to_a_better_one_within_a_probe_interval()
-> anyhow::Result<()> {
    use std::sync::atomic::Ordering;

    let connector = Routed {
        daemon: ot_app_core::memory::MemoryDaemon::new(Demo::default()),
        route: std::sync::Arc::new(std::sync::Mutex::new(
            ot_client::route::RouteKind::Tailscale,
        )),
        lan_up: std::sync::Arc::default(),
        probes: std::sync::Arc::default(),
    };
    let frames = Frames::new();
    let options = Options {
        failback_interval: Duration::from_millis(100),
        reconnect_delay: Duration::from_millis(10),
        ..Options::default()
    };
    let sink: std::sync::Arc<dyn ot_app_core::driver::ViewSink> = frames.clone();
    let _controller = driver::spawn_with(
        connector.clone(),
        ot_app_core::AppConfig::default(),
        options,
        sink,
        None,
    );
    frames
        .until("the Tailscale route", |v| {
            v.connection.label == "Connected · Tailscale"
        })
        .await?;
    // The better route is down: probes find nothing and the app stays where it is.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(connector.probes.load(Ordering::SeqCst) >= 2);
    assert_eq!(
        frames.last().map(|v| v.connection.label),
        Some("Connected · Tailscale".to_owned())
    );

    connector.lan_up.store(true, Ordering::SeqCst);
    frames
        .until("the LAN route", |v| v.connection.label == "Connected · LAN")
        .await?;
    Ok(())
}

/// R10: renaming the environment on one client changes the name every other client shows, with no
/// restart, and the name is the host's until someone sets it.
#[tokio::test]
async fn renaming_the_environment_changes_the_name_every_other_client_shows() -> anyhow::Result<()>
{
    use ot_app_core::memory::MemoryDaemon;

    let daemon = MemoryDaemon::new(Demo::default());
    let remote = || ot_app_core::AppConfig {
        // A daemon on another machine: its name is what tells it apart.
        same_host: false,
        ..ot_app_core::AppConfig::default()
    };
    let start = |frames: &std::sync::Arc<Frames>| {
        let sink: std::sync::Arc<dyn ot_app_core::driver::ViewSink> = frames.clone();
        driver::spawn_with(daemon.clone(), remote(), Options::default(), sink, None)
    };
    let (first, second) = (Frames::new(), Frames::new());
    let renamer = start(&first);
    let _watcher = start(&second);

    let host = "Studio";
    for frames in [&first, &second] {
        frames
            .until("the host's name", |v| {
                v.connection.environment.as_deref() == Some(host)
            })
            .await?;
    }
    renamer.intent(ot_app_core::Intent::RenameEnvironment {
        name: "  Studio Mac ".to_owned(),
    });
    for frames in [&first, &second] {
        frames
            .until("the new name on every client", |v| {
                v.connection.environment.as_deref() == Some("Studio Mac")
            })
            .await?;
    }
    // Empty goes back to the host's name, again on both.
    renamer.intent(ot_app_core::Intent::RenameEnvironment {
        name: String::new(),
    });
    for frames in [&first, &second] {
        frames
            .until("the host's name again", |v| {
                v.connection.environment.as_deref() == Some(host)
            })
            .await?;
    }
    Ok(())
}

/// Two environments in one window (plan 01a2a1cb, R12): the primary daemon and a linked one, each
/// a daemon of its own that knows nothing of the other's threads.
#[tokio::test]
async fn threads_of_two_environments_share_one_sidebar_and_each_streams_from_its_own()
-> anyhow::Result<()> {
    use ot_app_core::client::AppClient as _;
    use ot_app_core::memory::MemoryDaemon;
    use ot_app_core::{AppConfig, Intent, ScreenView};

    let own = MemoryDaemon::empty();
    let studio = MemoryDaemon::empty();
    for daemon in [&own, &studio] {
        // A turn that stays running for the whole test.
        daemon.set_chat_step(Duration::from_secs(600));
    }
    let own_chat = own
        .chat_send(
            None,
            "Fix the flaky test".to_owned(),
            None,
            None,
            Vec::new(),
        )
        .await?
        .chat
        .id;
    let studio_chat = studio
        .chat_send(None, "Port the importer".to_owned(), None, None, Vec::new())
        .await?
        .chat
        .id;

    let frames = Frames::new();
    let controller = driver::spawn_with_environments(
        own.clone(),
        vec![driver::LinkedSource {
            id: "remote:studio".to_owned(),
            name: "Studio".to_owned(),
            connector: studio.clone(),
        }],
        AppConfig {
            daemon_key: "socket:/own".to_owned(),
            ..AppConfig::default()
        },
        Options::default(),
        frames.clone(),
        None,
    );

    // Both daemons' threads are in the one sidebar, the second labelled with its environment.
    let view = frames
        .until("both environments' threads in the sidebar", |v| {
            v.live_threads.len() == 2
        })
        .await?;
    let find = |view: &ot_app_core::AppView, id: ot_client::domain::ChatId| {
        view.live_threads
            .iter()
            .find(|row| row.id == id.to_string())
            .cloned()
    };
    let (ours, theirs) = (
        find(&view, own_chat).expect("own thread"),
        find(&view, studio_chat).expect("studio thread"),
    );
    assert_eq!(ours.environment, None);
    assert_eq!(theirs.environment.as_deref(), Some("Studio"));
    assert_eq!(theirs.title, "Port the importer");
    let switcher = view.environments.expect("a switcher");
    assert_eq!(switcher.choices.len(), 2);
    assert!(switcher.all_selected);

    // Opening the studio's thread streams it from the studio: the primary has never heard of it.
    controller.intent(Intent::OpenChat {
        chat_id: Some(studio_chat.to_string()),
    });
    frames
        .until("the studio thread opened from the studio", |v| {
            match &v.screen {
                ScreenView::Chat { view, .. } => {
                    view.chat_id.as_deref() == Some(&studio_chat.to_string())
                        && view.title == "Port the importer"
                }
                _ => false,
            }
        })
        .await?;

    // Favorites go first in the switcher.
    controller.intent(Intent::FavoriteEnvironment {
        id: "remote:studio".to_owned(),
    });
    let view = frames
        .until("the studio pinned first", |v| {
            v.environments
                .as_ref()
                .is_some_and(|s| s.choices[0].favorite)
        })
        .await?;
    assert_eq!(
        view.environments.expect("switcher").choices[0].name,
        "Studio"
    );

    // The studio goes away: its thread is greyed out with the reason, the primary's is not.
    studio.set_reachable(false);
    let view = frames
        .until("the studio's thread greyed out", |v| {
            find(v, studio_chat).is_some_and(|row| row.offline.is_some())
        })
        .await?;
    assert!(find(&view, own_chat).expect("own thread").offline.is_none());
    let switcher = view.environments.expect("switcher");
    let studio_choice = switcher
        .choices
        .iter()
        .find(|c| c.name == "Studio")
        .expect("studio");
    assert!(!studio_choice.online);
    assert!(!studio_choice.status.is_empty());
    Ok(())
}

/// Settings > Agents over a daemon that never answers `agents.list` (its handler died, say).
async fn settings_with_stuck_agents(
    ping: Option<ot_app_core::client::FailureKind>,
    done: impl Fn(&ot_app_core::AppView) -> bool,
) -> anyhow::Result<(std::sync::Arc<Frames>, driver::Controller)> {
    use ot_app_core::{Intent, ScreenView, Tab};
    let daemon = ot_app_core::memory::MemoryDaemon::new(Demo::default());
    let frames = Frames::new();
    let sink: std::sync::Arc<dyn driver::ViewSink> = frames.clone();
    let controller = driver::spawn_with(
        daemon.clone(),
        ot_app_core::AppConfig::default(),
        Options {
            // Offline stays on screen for the test to see.
            reconnect_delay: Duration::from_secs(60),
            ..Options::default()
        },
        sink,
        None,
    );
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
    frames
        .until(
            "the agents",
            |v| matches!(&v.screen, ScreenView::Settings { view } if view.agents_loaded && view.latency_ms.is_some()),
        )
        .await?;
    // Settings pings for its latency line; what comes after is the check.
    let pings = daemon.pings();
    daemon.set_agents_time_out(true);
    daemon.set_ping_failure(ping);
    controller.intent(Intent::RefreshAgents);
    frames.until("the timeout", done).await?;
    wait_for("the daemon to be asked", || daemon.pings() > pings).await?;
    Ok((frames, controller))
}

#[tokio::test]
async fn one_call_that_times_out_is_said_on_its_screen_and_the_app_stays_online()
-> anyhow::Result<()> {
    use ot_app_core::ScreenView;
    let (frames, _controller) = settings_with_stuck_agents(
        None,
        |v| matches!(&v.screen, ScreenView::Settings { view } if view.agents_error.is_some()),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let view = frames.last().ok_or_else(|| anyhow::anyhow!("no view"))?;
    assert!(view.connection.online);
    assert_eq!(view.connection.banner, None);
    Ok(())
}

#[tokio::test]
async fn a_call_that_times_out_on_a_silent_daemon_takes_the_app_offline() -> anyhow::Result<()> {
    let silent = Some(ot_app_core::client::FailureKind::TimedOut);
    settings_with_stuck_agents(silent, |v| {
        !v.connection.online && v.connection.banner.is_some()
    })
    .await?;
    Ok(())
}
