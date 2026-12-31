//! SnapShots headless: the driver over the in-memory daemon with a fake engine, from the settings
//! to what the engine is told.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::driver::{self, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::snap_shot::{FakeSnapShotEngine, SnapShotPermissionStatus};
use ot_app_core::{
    AppConfig, AppView, Intent, ScreenView, SettingsPage, SnapShotEngine, SnapShotInput,
    SnapShotsView, Tab,
};

fn start(
    engine: Option<&Arc<FakeSnapShotEngine>>,
    cache_dir: &Path,
) -> (driver::Controller, Arc<Frames>) {
    let frames = Frames::new();
    let options = Options {
        reconnect_delay: Duration::from_millis(10),
        snap_shots: engine.map(|e| Arc::clone(e) as Arc<dyn SnapShotEngine>),
        cache_dir: Some(cache_dir.to_owned()),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(
        MemoryDaemon::new(Demo::default()),
        AppConfig::default(),
        options,
        sink,
        None,
    );
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
    (controller, frames)
}

fn snap_shots(view: &AppView) -> Option<&SnapShotsView> {
    match &view.screen {
        ScreenView::Settings { view } => Some(&view.snap_shots),
        _ => None,
    }
}

fn set(input: SnapShotInput) -> Intent {
    Intent::SnapShots { input }
}

#[tokio::test]
async fn the_engine_watches_only_while_snap_shots_are_on() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = Arc::new(FakeSnapShotEngine::default());
    let (controller, frames) = start(Some(&engine), dir.path());
    controller.intent(set(SnapShotInput::SetShortcut {
        shortcut: "cmd+alt+s".to_owned(),
    }));
    frames
        .until("the new shortcut", |v| {
            snap_shots(v).is_some_and(|s| s.available && s.shortcut_label == "⌥⌘S")
        })
        .await?;
    assert_eq!(engine.calls(), [""; 0], "off: the engine is told nothing");

    controller.intent(set(SnapShotInput::SetEnabled { on: true }));
    frames
        .until("Screen Recording granted", |v| {
            snap_shots(v).is_some_and(|s| s.screen_recording == SnapShotPermissionStatus::Granted)
        })
        .await?;
    let turned_on = [
        "watch cmd+alt+s",
        "ask ScreenRecording",
        "check Accessibility",
    ];
    assert_eq!(engine.calls(), turned_on);

    if let Some(sink) = engine.sink() {
        sink.pressed();
    }
    controller.intent(set(SnapShotInput::RecordShortcut { on: true }));
    controller.intent(set(SnapShotInput::RecordShortcut { on: false }));
    controller.intent(set(SnapShotInput::SetIncludeText { on: false }));
    controller.intent(set(SnapShotInput::SetEnabled { on: false }));
    frames
        .until("SnapShots off", |v| {
            snap_shots(v).is_some_and(|s| !s.enabled)
        })
        .await?;
    assert_eq!(
        engine.calls()[3..],
        ["capture with text", "pause", "watch cmd+alt+s", "stop"]
    );
    Ok(())
}

#[tokio::test]
async fn a_shortcut_the_system_refuses_gives_way_to_the_one_before() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let engine = Arc::new(FakeSnapShotEngine::default());
    let (controller, frames) = start(Some(&engine), dir.path());
    controller.intent(set(SnapShotInput::SetEnabled { on: true }));
    controller.intent(set(SnapShotInput::SetShortcut {
        shortcut: "cmd+alt+s".to_owned(),
    }));
    frames
        .until("the new shortcut", |v| {
            snap_shots(v).is_some_and(|s| s.shortcut == "cmd+alt+s")
        })
        .await?;
    if let Some(sink) = engine.sink() {
        sink.watch_failed(
            "cmd+alt+s".parse()?,
            Some("both-shift".parse()?),
            "Another app uses ⌥⌘S.".to_owned(),
        );
    }
    let view = frames
        .until("the shortcut before", |v| {
            snap_shots(v).is_some_and(|s| s.shortcut == "both-shift")
        })
        .await?;
    assert_eq!(
        snap_shots(&view).and_then(|s| s.shortcut_error.as_deref()),
        Some("Another app uses ⌥⌘S. The shortcut is still both Shift keys.")
    );
    Ok(())
}

#[tokio::test]
async fn a_restart_watches_again_and_no_engine_hides_the_feature() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("chat-prefs.json"),
        r#"{"version":1,"drivers":[],"snap_shots":{"enabled":true,"include_text":false}}"#,
    )?;
    let engine = Arc::new(FakeSnapShotEngine::default());
    let (_controller, frames) = start(Some(&engine), dir.path());
    frames
        .until("the settings", |v| snap_shots(v).is_some())
        .await?;
    assert_eq!(
        engine.calls(),
        ["watch both-shift", "check ScreenRecording"]
    );

    let (_controller, frames) = start(None, dir.path());
    let view = frames
        .until("the settings", |v| snap_shots(v).is_some())
        .await?;
    assert_eq!(snap_shots(&view), Some(&SnapShotsView::default()));
    Ok(())
}

#[tokio::test]
async fn a_shortcut_recorded_on_the_page_is_still_set_after_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let page = || Intent::OpenSettingsPage {
        page: SettingsPage::SnapShots,
    };
    let engine = Arc::new(FakeSnapShotEngine::default());
    let (controller, frames) = start(Some(&engine), dir.path());
    controller.intent(page());
    controller.intent(set(SnapShotInput::SetEnabled { on: true }));
    controller.intent(set(SnapShotInput::RecordShortcut { on: true }));
    controller.intent(set(SnapShotInput::Recorded {
        shortcut: "cmd+alt+s".to_owned(),
    }));
    frames
        .until("the recorded shortcut", |v| {
            snap_shots(v).is_some_and(|s| !s.recording && s.shortcut == "cmd+alt+s")
        })
        .await?;
    // Saved in the background.
    let file = dir.path().join("chat-prefs.json");
    for _ in 0..200 {
        if std::fs::read_to_string(&file).is_ok_and(|text| text.contains("cmd+alt+s")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(controller);

    let engine = Arc::new(FakeSnapShotEngine::default());
    let (_controller, frames) = start(Some(&engine), dir.path());
    frames
        .until("the shortcut again", |v| {
            snap_shots(v).is_some_and(|s| s.enabled && s.shortcut == "cmd+alt+s")
        })
        .await?;
    assert_eq!(
        engine.calls().first().map(String::as_str),
        Some("watch cmd+alt+s")
    );
    Ok(())
}

#[tokio::test]
async fn the_page_tests_a_capture_and_is_not_there_without_an_engine() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let page = || Intent::OpenSettingsPage {
        page: SettingsPage::SnapShots,
    };
    let engine = Arc::new(FakeSnapShotEngine::sampling());
    let (controller, frames) = start(Some(&engine), dir.path());
    controller.intent(page());
    controller.intent(set(SnapShotInput::SetEnabled { on: true }));
    controller.intent(set(SnapShotInput::TestCapture));
    let view = frames
        .until("the test", |v| {
            snap_shots(v).is_some_and(|s| s.tested.is_some())
        })
        .await?;
    let id = snap_shots(&view)
        .and_then(|s| s.tested.as_ref())
        .map_or(0, |tested| tested.id);
    assert!(controller.snap_shot_test_picture(id).is_some());
    assert!(
        engine
            .calls()
            .iter()
            .any(|c| c == "capture with text behind the app")
    );

    let (controller, frames) = start(None, dir.path());
    controller.intent(page());
    let view = frames
        .until("Settings", |v| snap_shots(v).is_some())
        .await?;
    let ScreenView::Settings { view } = &view.screen else {
        anyhow::bail!("not Settings");
    };
    assert_eq!(view.page, SettingsPage::General);
    assert!(view.pages.iter().all(|p| p.page != SettingsPage::SnapShots));
    Ok(())
}
