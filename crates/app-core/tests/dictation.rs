//! Dictation headless: the driver over the in-memory daemon with a fake engine that speaks a
//! fixed phrase, from the intent to the transcript in the composer's draft.

mod common;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use common::Frames;
use ot_app_core::driver::{self, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, ComposerView, DictationEngine, DictationPhase, DictationSink, Intent,
    ScreenView, Tab,
};

/// Records its calls and keeps the sink of the live session so the test can speak.
#[derive(Default)]
struct FakeEngine {
    calls: Mutex<Vec<String>>,
    sink: Mutex<Option<DictationSink>>,
}

impl FakeEngine {
    fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn sink(&self) -> Option<DictationSink> {
        self.sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn record(&self, call: String) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }
}

impl DictationEngine for FakeEngine {
    fn start(&self, session: u64, sink: DictationSink) {
        self.record(format!("start {session}"));
        *self.sink.lock().unwrap_or_else(PoisonError::into_inner) = Some(sink);
    }

    fn stop(&self, session: u64) {
        self.record(format!("stop {session}"));
        if let Some(sink) = self.sink() {
            sink.finished("add a test".to_owned());
        }
    }

    fn cancel(&self, session: u64) {
        self.record(format!("cancel {session}"));
    }
}

fn composer(view: &AppView) -> Option<&ComposerView> {
    match &view.screen {
        ScreenView::ChatList { selected, .. } => selected.as_ref().map(|c| &c.composer),
        ScreenView::Chat { view, .. } => Some(&view.composer),
        _ => None,
    }
}

fn start(engine: Option<Arc<FakeEngine>>) -> (driver::Controller, Arc<Frames>) {
    start_in(engine, None)
}

fn start_in(
    engine: Option<Arc<FakeEngine>>,
    cache_dir: Option<std::path::PathBuf>,
) -> (driver::Controller, Arc<Frames>) {
    let daemon = MemoryDaemon::new(Demo::default());
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        ..AppConfig::default()
    };
    let options = Options {
        reconnect_delay: Duration::from_millis(10),
        dictation: engine.map(|e| e as Arc<dyn DictationEngine>),
        cache_dir,
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    (
        driver::spawn_with(daemon, config, options, sink, None),
        frames,
    )
}

#[tokio::test]
async fn dictation_goes_from_the_intent_through_the_engine_into_the_draft() -> anyhow::Result<()> {
    let engine = Arc::new(FakeEngine::default());
    let (controller, frames) = start(Some(Arc::clone(&engine)));
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat { chat_id: None });
    controller.intent(Intent::SetChatDraft {
        text: "please".to_owned(),
    });
    frames
        .until("a dictation-capable composer", |v| {
            composer(v).is_some_and(|c| c.dictation.available && c.dictation.can_start)
        })
        .await?;

    controller.intent(Intent::ToggleDictation);
    frames
        .until("listening", |v| {
            composer(v).is_some_and(|c| c.dictation.phase == DictationPhase::Listening)
        })
        .await?;
    let sink = engine
        .sink()
        .ok_or_else(|| anyhow::anyhow!("the engine was not started"))?;
    sink.partial("add a te".to_owned());
    frames
        .until("the partial transcript", |v| {
            composer(v).is_some_and(|c| c.dictation.partial == "add a te")
        })
        .await?;

    controller.intent(Intent::ToggleDictation);
    let view = frames
        .until("the transcript in the draft", |v| {
            composer(v).is_some_and(|c| {
                c.draft == "please add a test" && c.dictation.phase == DictationPhase::Idle
            })
        })
        .await?;
    assert!(composer(&view).is_some_and(|c| c.dictation.error.is_none()));
    assert_eq!(engine.calls(), ["start 1", "stop 1"]);

    // A cancelled session tells the engine and leaves the draft alone.
    controller.intent(Intent::StartDictation);
    frames
        .until("listening again", |v| {
            composer(v).is_some_and(|c| c.dictation.can_cancel)
        })
        .await?;
    controller.intent(Intent::CancelDictation);
    frames
        .until("idle again", |v| {
            composer(v).is_some_and(|c| c.dictation.phase == DictationPhase::Idle)
        })
        .await?;
    assert_eq!(engine.calls(), ["start 1", "stop 1", "start 2", "cancel 2"]);
    Ok(())
}

#[tokio::test]
async fn without_an_engine_dictation_is_unavailable_and_intents_do_nothing() -> anyhow::Result<()> {
    let (controller, frames) = start(None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat { chat_id: None });
    controller.intent(Intent::StartDictation);
    let view = frames
        .until("a composer", |v| composer(v).is_some_and(|c| c.ready))
        .await?;
    let dictation = composer(&view).map(|c| c.dictation.clone());
    assert!(
        dictation.is_some_and(|d| !d.available && !d.can_start && d.phase == DictationPhase::Idle)
    );
    Ok(())
}

#[tokio::test]
async fn a_session_is_recorded_as_one_line_with_no_text_and_shown_in_settings() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let engine = Arc::new(FakeEngine::default());
    let (controller, frames) = start_in(Some(Arc::clone(&engine)), Some(dir.path().to_path_buf()));
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat { chat_id: None });
    controller.intent(Intent::SetChatDraft {
        text: "please".to_owned(),
    });
    frames
        .until("a dictation-capable composer", |v| {
            composer(v).is_some_and(|c| c.dictation.available && c.dictation.can_start)
        })
        .await?;
    controller.intent(Intent::ToggleDictation);
    frames
        .until("listening", |v| {
            composer(v).is_some_and(|c| c.dictation.phase == DictationPhase::Listening)
        })
        .await?;
    controller.intent(Intent::ToggleDictation);
    frames
        .until("the transcript in the draft", |v| {
            composer(v).is_some_and(|c| c.draft == "please add a test")
        })
        .await?;
    // An insert is only recorded once its outcome is known: cancel by opening another chat.
    controller.intent(Intent::SelectChat {
        chat_id: Some("00000000-0000-4000-8000-000000000001".to_owned()),
    });
    controller.intent(Intent::OpenTab { tab: Tab::Settings });
    frames
        .until("the usage line in settings", |v| match &v.screen {
            ScreenView::Settings { view } => view
                .dictation_usage
                .as_deref()
                .is_some_and(|l| l.starts_with("1 session")),
            _ => false,
        })
        .await?;

    let text = std::fs::read_to_string(dir.path().join("dictation-usage.jsonl"))?;
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.contains("\"outcome\":\"inserted\""), "{text}");
    assert!(
        !text.contains("add a test") && !text.contains("please"),
        "{text}"
    );
    Ok(())
}
