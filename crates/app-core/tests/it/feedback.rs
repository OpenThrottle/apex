//! The feedback sheet's "Open in browser" through the driver: the effect it returns reaches the
//! platform's `open_url`, once, with the prefilled URL (OT plan 01a27b06).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::domain::FeedbackKind;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::feedback::{
    BROWSER_URL_MAX, FeedbackInput, diagnostics_preview, feedback_browser_url,
};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{AppConfig, Intent, Platform};

#[derive(Default)]
struct Opened(Mutex<Vec<String>>);

impl Platform for Opened {
    fn copy_text(&self, _text: &str) {}

    fn open_url(&self, url: &str) {
        if let Ok(mut log) = self.0.lock() {
            log.push(url.to_owned());
        }
    }
}

fn start(platform: Arc<Opened>) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let demo = Demo {
        tasks: 1,
        lines_per_second: 100,
        task_duration: Duration::from_millis(100),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    };
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        ..AppConfig::default()
    };
    let options = Options {
        platform: Some(platform),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(MemoryDaemon::new(demo), config, options, sink, None);
    (controller, frames)
}

fn feedback(controller: &Controller, input: FeedbackInput) {
    controller.intent(Intent::Feedback { input });
}

async fn opens(kind: FeedbackKind, body: &str, diagnostics: bool) -> anyhow::Result<()> {
    let platform = Arc::new(Opened::default());
    let (controller, frames) = start(Arc::clone(&platform));
    frames.until("connected", |v| v.connection.online).await?;

    feedback(&controller, FeedbackInput::Open { kind });
    feedback(
        &controller,
        FeedbackInput::SetTitle {
            text: "A title".to_owned(),
        },
    );
    feedback(
        &controller,
        FeedbackInput::SetBody {
            text: body.to_owned(),
        },
    );
    // On by default: one toggle turns it off.
    if !diagnostics {
        feedback(&controller, FeedbackInput::ToggleDiagnostics);
    }
    frames
        .until("the edited sheet", |v| {
            v.feedback.as_ref().is_some_and(|s| {
                s.title == "A title" && s.body == body && s.include_diagnostics == diagnostics
            })
        })
        .await?;
    feedback(&controller, FeedbackInput::OpenInBrowser);

    let block = diagnostics_preview();
    let expected =
        feedback_browser_url(kind, "A title", body, diagnostics.then_some(block.as_str()));
    let started = std::time::Instant::now();
    loop {
        let log = platform
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("poisoned"))?
            .clone();
        if !log.is_empty() {
            // Let a stray second call land before counting.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let log = platform
                .0
                .lock()
                .map_err(|_| anyhow::anyhow!("poisoned"))?
                .clone();
            assert_eq!(log, std::slice::from_ref(&expected));
            assert!(log[0].len() <= BROWSER_URL_MAX);
            return Ok(());
        }
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(5),
            "open_url was never called"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn long_body() -> String {
    (0..2000)
        .map(|n| format!("line number {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_bug_opens_in_the_browser_with_and_without_details() -> anyhow::Result<()> {
    opens(FeedbackKind::Bug, "It broke", true).await?;
    opens(FeedbackKind::Bug, "It broke", false).await
}

#[tokio::test]
async fn a_feature_opens_in_the_browser_with_and_without_details() -> anyhow::Result<()> {
    opens(FeedbackKind::Feature, "Add it", true).await?;
    opens(FeedbackKind::Feature, "Add it", false).await
}

#[tokio::test]
async fn a_body_cut_to_fit_a_link_still_opens() -> anyhow::Result<()> {
    for kind in [FeedbackKind::Bug, FeedbackKind::Feature] {
        for diagnostics in [true, false] {
            opens(kind, &long_body(), diagnostics).await?;
        }
    }
    Ok(())
}
