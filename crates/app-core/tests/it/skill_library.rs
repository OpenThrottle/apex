//! The Skills screens headless: the driver over the in-memory daemon.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, ChatView, Intent, ScreenView, SkillCallsView, SkillChip, SkillContentKind,
    SkillLibraryInput, SkillLibraryTab, SkillLibraryView, SkillPageTab, SkillPageView,
    StepDirection, Tab,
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
        default_browser: None,
        platform: None,
        start_window: None,
        window: None,
        ..Options::default()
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

fn chat(view: &AppView) -> Option<&ChatView> {
    match &view.screen {
        ScreenView::Chat { view, .. } => Some(view),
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
    assert!(opened.toolbar.as_ref().is_some_and(|t| t.stepper.is_some()));

    let range_days = page(&opened).expect("the page").activity.chart.days.len();
    assert_eq!(range_days, 30, "a bar per day of the range");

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

#[tokio::test]
async fn the_demo_narrows_compares_and_starts_a_thread() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo {
        tasks: 3,
        lines_per_second: 500,
        task_duration: Duration::from_millis(150),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    });
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Skills });
    let total = |v: &AppView| list(v).and_then(|l| l.inspector.calls.clone());
    let view = frames.until("the calls", |v| total(v).is_some()).await?;
    let (all, detail) = (
        total(&view),
        list(&view).map(|l| l.inspector.detail.clone()),
    );
    assert!(
        detail
            .flatten()
            .is_some_and(|d| d.contains(" sessions \u{b7} "))
    );
    controller.intent(input(SkillLibraryInput::SetChip {
        chip: SkillChip::Agent,
        key: Some("codex".to_owned()),
    }));
    let view = frames
        .until("Codex's calls", |v| {
            total(v).is_some_and(|n| Some(n) != all)
        })
        .await?;
    let rows = list(&view).into_iter().flat_map(|l| &l.groups);
    assert!(
        rows.flat_map(|g| &g.rows)
            .all(|r| r.agents_label == "Codex")
    );
    controller.intent(input(SkillLibraryInput::SetChip {
        chip: SkillChip::Agent,
        key: None,
    }));

    let name = "github-pull-request".to_owned();
    controller.intent(input(SkillLibraryInput::Open { name: name.clone() }));
    let view = frames
        .until("the page", |v| {
            page(v).is_some_and(|p| !p.inspector.differences.is_empty())
        })
        .await?;
    let difference = &page(&view).expect("the page").inspector.differences[0];
    assert!(difference.note.contains(" behind "), "{}", difference.note);
    let path = difference.path.clone();
    controller.intent(input(SkillLibraryInput::CompareCopies { path }));
    let view = frames
        .until("the comparison", |v| {
            page(v)
                .and_then(|p| p.compare.as_ref())
                .is_some_and(|c| !c.hunks.is_empty())
        })
        .await?;
    let compare = page(&view).and_then(|p| p.compare.clone()).expect("open");
    assert!(compare.additions > 0 && compare.deletions == 0);

    let view = frames
        .until("the action", |v| {
            v.toolbar
                .as_ref()
                .and_then(|t| t.primary.as_ref())
                .is_some_and(|p| p.action.enabled())
        })
        .await?;
    let start = view.toolbar.and_then(|t| t.primary).expect("the action");
    assert_eq!(start.action.label, "Start a thread with it");
    controller.intent(start.action.intent);
    let view = frames
        .until("the composer", |v| {
            chat(v).is_some_and(|c| c.composer.draft == "/github-pull-request ")
        })
        .await?;
    let opened = chat(&view).expect("the thread");
    assert!(opened.new_thread.is_some(), "nothing is sent");
    assert!(
        opened.composer.target_summary.starts_with("apex"),
        "{}",
        opened.composer.target_summary
    );
    Ok(())
}

#[tokio::test]
async fn the_demo_pages_calls_and_hides_a_skill_in_one_repository() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo {
        tasks: 3,
        lines_per_second: 500,
        task_duration: Duration::from_millis(150),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    });
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Skills });
    frames.until("the skills", |v| list(v).is_some()).await?;
    let name = "github-pull-request".to_owned();
    controller.intent(input(SkillLibraryInput::Open { name }));
    let tab = SkillPageTab::Calls;
    controller.intent(input(SkillLibraryInput::SetPageTab { tab }));
    let view = frames
        .until("the first calls", |v| {
            page(v).is_some_and(|p| p.tab == tab && p.calls.can_show_more)
        })
        .await?;
    let first = page(&view).expect("the page").calls.rows.clone();
    controller.intent(input(SkillLibraryInput::ShowMoreCalls));
    let view = frames
        .until("more calls", |v| {
            page(v).is_some_and(|p| p.calls.rows.len() > first.len())
        })
        .await?;
    let rows = &page(&view).expect("the page").calls.rows;
    assert!(rows.starts_with(&first));

    let repositories = &page(&view).expect("the page").repositories.rows;
    let copy = &repositories[0];
    assert!(copy.shown && repositories.len() == 2);
    let repository_id = copy.repository_id.clone().expect("a repository's");
    let hidden = true;
    controller.intent(input(SkillLibraryInput::SetHiddenIn {
        repository_id,
        hidden,
    }));
    frames
        .until("hidden in one repository", |v| {
            page(v).is_some_and(|p| {
                let rows = &p.repositories.rows;
                !p.hidden && !rows[0].shown && rows[1].shown
            })
        })
        .await?;
    Ok(())
}
