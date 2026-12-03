//! The driver over the demo source, headless: no UI, no daemon.

mod common;

use std::time::Duration;

use common::{Frames, run};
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
