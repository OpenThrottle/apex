//! Feedback through the driver: the sheet's "Open in browser" reaches the platform's `open_url`
//! with the prefilled URL (OT plan 01a27b06), and agents' reports stay the same in their thread
//! and in Settings (plan 01a2d21b).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::domain::{
    AgentFeedback, AgentFeedbackId, AgentFeedbackKind, AgentFeedbackState, ChatId, FeedbackKind,
    RunId, UnixMillis,
};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::feedback::{
    BROWSER_URL_MAX, FeedbackInput, diagnostics_preview, feedback_browser_url,
};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AgentFeedbackCardView, AgentFeedbackInput, AppConfig, AppView, Intent, Platform, ScreenView,
    SettingsPage, Tab,
};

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

fn report(subject: &str, chat_id: Option<ChatId>, run_id: Option<RunId>) -> AgentFeedback {
    AgentFeedback {
        id: AgentFeedbackId::new_v7(),
        kind: AgentFeedbackKind::Bug,
        subject: subject.to_owned(),
        expected: "one thing".to_owned(),
        actual: "another".to_owned(),
        workaround: String::new(),
        user_asked: true,
        chat_id,
        turn_id: None,
        run_id,
        driver: Some("claude".to_owned()),
        version: "1.0.0".to_owned(),
        title: subject.to_owned(),
        body: "the exact body".to_owned(),
        created_at: UnixMillis::now(),
        state: AgentFeedbackState::Pending,
    }
}

fn listed(view: &AppView) -> &[AgentFeedbackCardView] {
    match &view.screen {
        ScreenView::Settings { view } => view
            .agent_feedback
            .as_ref()
            .map_or(&[], |panel| panel.reports.as_slice()),
        _ => &[],
    }
}

fn in_thread(view: &AppView) -> Vec<AgentFeedbackCardView> {
    let chat = match &view.screen {
        ScreenView::ChatList { selected, .. } => selected.as_ref(),
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    };
    chat.map(|chat| {
        chat.agent_feedback
            .iter()
            .map(|entry| entry.card.clone())
            .collect()
    })
    .unwrap_or_default()
}

fn answer(controller: &Controller, input: AgentFeedbackInput) {
    controller.intent(Intent::AgentFeedback { input });
}

#[tokio::test]
async fn a_report_answered_in_its_thread_or_in_settings_changes_in_both() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let frames = Frames::new();
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(
        daemon.clone(),
        AppConfig::default(),
        Options::default(),
        sink,
        None,
    );
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| match &v.screen {
            ScreenView::ChatList { view, .. } => view.row_count > 0,
            _ => false,
        })
        .await?;
    let ScreenView::ChatList { view, .. } = &view.screen else {
        anyhow::bail!("no chat list");
    };
    let chat = view
        .sections
        .iter()
        .flat_map(|section| &section.rows)
        .map(|row| row.id.clone())
        .next()
        .ok_or_else(|| anyhow::anyhow!("no chat"))?;
    controller.intent(Intent::SelectChat {
        chat_id: Some(chat.clone()),
    });

    // A new report reaches the open thread by itself.
    daemon.add_agent_feedback(report("from the thread", Some(chat.parse()?), None));
    let view = frames
        .until("the card in the thread", |v| !in_thread(v).is_empty())
        .await?;
    let first = in_thread(&view).remove(0);
    answer(
        &controller,
        AgentFeedbackInput::File {
            id: first.id.clone(),
        },
    );
    frames
        .until("filed in the thread", |v| {
            in_thread(v).iter().any(|card| card.url.is_some())
        })
        .await?;

    // A loop's report has no thread: Settings is where it is answered.
    daemon.add_agent_feedback(report("from a loop", None, Some(RunId::new_v7())));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::Diagnostics,
    });
    let view = frames
        .until("both in settings", |v| listed(v).len() == 2)
        .await?;
    assert!(listed(&view)[1].url.is_some(), "the thread's answer shows");
    daemon.fail_agent_feedback(Some("Not signed in: run `gh auth login`".to_owned()));
    let id = listed(&view)[0].id.clone();
    answer(&controller, AgentFeedbackInput::File { id: id.clone() });
    frames
        .until("the reason and Retry", |v| {
            listed(v).first().is_some_and(|card| {
                card.file_label == "Retry"
                    && card.status.as_ref().is_some_and(|why| why.contains("gh"))
            })
        })
        .await?;
    daemon.fail_agent_feedback(None);
    answer(&controller, AgentFeedbackInput::File { id });
    frames
        .until("filed on retry", |v| {
            listed(v).first().is_some_and(|card| card.url.is_some())
        })
        .await?;

    // And back: what Settings declines is declined in the thread.
    daemon.add_agent_feedback(report("declined", Some(chat.parse()?), None));
    let view = frames
        .until("the third report", |v| listed(v).len() == 3)
        .await?;
    let id = listed(&view)[0].id.clone();
    answer(&controller, AgentFeedbackInput::Decline { id });
    frames
        .until("declined in settings", |v| {
            listed(v).first().is_some_and(|card| !card.open)
        })
        .await?;
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat {
        chat_id: Some(chat),
    });
    frames
        .until("declined in the thread", |v| {
            in_thread(v)
                .iter()
                .any(|card| card.status.as_deref() == Some("Nothing was sent."))
        })
        .await?;
    Ok(())
}
