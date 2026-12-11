//! The Skills screens headless: the driver over the in-memory daemon.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, Intent, ScreenView, SkillCallsView, SkillContentKind, SkillLibraryInput,
    SkillLibraryTab, SkillLibraryView, SkillPageTab, SkillPageView, StepDirection, Tab,
};

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        debounce: Duration::from_millis(10),
        ..AppConfig::default()
    };
    let options = Options {
        cache_dir: None,
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        dictation: None,
        notifier: None,
        platform: None,
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    (controller, frames)
}

fn list(view: &AppView) -> Option<&SkillLibraryView> {
    match &view.screen {
        ScreenView::Skills { view } => Some(view),
        _ => None,
    }
}

fn page(view: &AppView) -> Option<&SkillPageView> {
    match &view.screen {
        ScreenView::SkillPage { view } => Some(view),
        _ => None,
    }
}

fn input(input: SkillLibraryInput) -> Intent {
    Intent::SkillLibrary { input }
}

#[tokio::test]
async fn the_demo_lists_skills_opens_one_and_steps_to_the_next() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo {
        tasks: 3,
        lines_per_second: 500,
        task_duration: Duration::from_millis(150),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    });
    let (controller, frames) = start(&daemon);
    // The sidebar counts before the screen ever opens.
    frames
        .until("the badge", |v| {
            v.tabs.iter().any(|t| {
                t.tab == Tab::Skills && t.alert.as_deref().is_some_and(|a| a.ends_with("to check"))
            })
        })
        .await?;
    controller.intent(Intent::OpenTab { tab: Tab::Skills });
    let view = frames.until("the skills", |v| list(v).is_some()).await?;
    let view = list(&view).expect("the list");
    let row = |name: &str| {
        view.groups
            .iter()
            .flat_map(|g| &g.rows)
            .find(|r| r.name == name)
            .expect("the row")
    };
    assert_eq!(view.groups.len(), 3);
    assert!(view.tabs.iter().all(|t| t.count.is_some_and(|n| n > 0)));
    assert!(matches!(
        row("graphify").calls,
        SkillCallsView::Never { .. }
    ));
    assert!(row("dataviz").hidden);
    let commit = row("github-commit");
    assert_eq!(commit.agents_label, "Claude Code and Codex");
    let attention = view
        .tabs
        .iter()
        .find(|t| t.tab == SkillLibraryTab::WorthALook);
    assert_eq!(attention.and_then(|t| t.count), Some(1));

    let name = "github-commit".to_owned();
    controller.intent(input(SkillLibraryInput::Open { name }));
    let opened = frames
        .until("the page", |v| {
            page(v).is_some_and(|p| {
                p.name == "github-commit"
                    && !p.activity.calls.is_empty()
                    && p.activity.chart.message.is_none()
            })
        })
        .await?;
    assert_eq!(opened.tab, Tab::Skills);
    assert_eq!(opened.title, "github-commit");
    assert!(opened.toolbar.is_some_and(|t| t.stepper.is_some()));

    let tab = SkillPageTab::SkillMd;
    controller.intent(input(SkillLibraryInput::SetPageTab { tab }));
    frames
        .until("SKILL.md", |v| {
            page(v)
                .and_then(|p| p.reader.as_ref())
                .is_some_and(|r| r.content.kind == SkillContentKind::Markdown)
        })
        .await?;
    let direction = StepDirection::Next;
    controller.intent(input(SkillLibraryInput::Step { direction }));
    frames
        .until("the next skill's SKILL.md", |v| {
            page(v).is_some_and(|p| {
                p.name != "github-commit"
                    && p.reader
                        .as_ref()
                        .is_some_and(|r| r.content.kind == SkillContentKind::Markdown)
            })
        })
        .await?;

    controller.intent(Intent::OpenTab { tab: Tab::Skills });
    let hide = SkillLibraryInput::SetHidden {
        name: "graphify".to_owned(),
        hidden: true,
    };
    controller.intent(input(hide));
    frames
        .until("graphify hidden", |v| {
            list(v).is_some_and(|l| {
                l.groups
                    .iter()
                    .flat_map(|g| &g.rows)
                    .any(|r| r.name == "graphify" && r.hidden)
            })
        })
        .await?;
    Ok(())
}
