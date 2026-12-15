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
