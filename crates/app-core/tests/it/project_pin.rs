//! Pinning and archiving projects headless (plan 01a2bf4f): two apps on one daemon agree on what is
//! pinned, and an archived project leaves every list and picker but stays openable.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, ChatListView, Intent, PINNED_GROUP, PlansView, ProjectDetailInput,
    ProjectDetailView, ProjectsInput, ProjectsTab, ProjectsView, ScreenView, Tab, project_items,
};

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let options = Options {
        cache_dir: None,
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), AppConfig::default(), options, sink, None);
    (controller, frames)
}

fn projects(view: &AppView) -> Option<&ProjectsView> {
    match &view.screen {
        ScreenView::Projects { view } => Some(view),
        _ => None,
    }
}

fn page(view: &AppView) -> Option<&ProjectDetailView> {
    match &view.screen {
        ScreenView::ProjectDetail { view } => Some(view),
        _ => None,
    }
}

fn plans(view: &AppView) -> Option<&PlansView> {
    match &view.screen {
        ScreenView::Plans { view, .. } => Some(view),
        _ => None,
    }
}

fn threads(view: &AppView) -> Option<&ChatListView> {
    match &view.screen {
        ScreenView::ChatList { view, .. } => Some(view),
        _ => None,
    }
}

fn input(controller: &Controller, input: ProjectDetailInput) {
    controller.intent(Intent::ProjectDetail { input });
}

#[tokio::test]
async fn a_pin_made_on_one_device_shows_on_another() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let zebra = daemon.add_project("Zebra notes", &[]).to_string();
    let (mac, mac_frames) = start(&daemon);
    let (phone, phone_frames) = start(&daemon);
    phone.intent(Intent::OpenTab { tab: Tab::Plans });
    phone_frames
        .until("the phone's projects", |v| {
            plans(v).is_some_and(|p| p.project_choices.iter().any(|c| c.id == zebra))
        })
        .await?;
    mac.intent(Intent::OpenTab { tab: Tab::Projects });
    mac_frames
        .until("the list", |v| {
            projects(v).is_some_and(|p| p.rows.iter().any(|r| r.id == zebra && !r.pinned))
        })
        .await?;

    mac.intent(Intent::ToggleProjectPin {
        project_id: zebra.clone(),
    });
    let view = mac_frames
        .until("the pinned row", |v| {
            projects(v).is_some_and(|p| p.rows.first().is_some_and(|r| r.id == zebra && r.pinned))
        })
        .await?;
    let list = projects(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    assert_eq!(list.groups[0].label, PINNED_GROUP);

    let view = phone_frames
        .until("the phone's pin", |v| {
            plans(v).is_some_and(|p| p.project_choices.first().is_some_and(|c| c.pinned))
        })
        .await?;
    let choices = &plans(&view)
        .ok_or_else(|| anyhow::anyhow!("plans"))?
        .project_choices;
    let items = project_items(choices);
    assert_eq!(items[1].id, zebra, "right after All projects");
    assert_eq!(items[1].group.as_deref(), Some(PINNED_GROUP));

    phone.intent(Intent::ToggleProjectPin {
        project_id: zebra.clone(),
    });
    mac_frames
        .until("the unpinned row", |v| {
            projects(v).is_some_and(|p| p.rows.iter().all(|r| !r.pinned))
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn an_archived_project_leaves_the_lists_and_unarchive_brings_it_back() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let zebra = daemon.add_project("Zebra notes", &[]).to_string();
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Projects });
    frames
        .until("the list", |v| {
            projects(v).is_some_and(|p| p.rows.iter().any(|r| r.id == zebra))
        })
        .await?;
    controller.intent(Intent::OpenProject {
        project_id: zebra.clone(),
    });
    input(&controller, ProjectDetailInput::AskArchive);
    let view = frames
        .until("the dialog", |v| {
            page(v).is_some_and(|p| p.archive_confirm.is_some())
        })
        .await?;
    let confirm = page(&view)
        .and_then(|p| p.archive_confirm.clone())
        .ok_or_else(|| anyhow::anyhow!("dialog"))?;
    assert!(
        confirm.automations.contains("enabled automation"),
        "{confirm:?}"
    );

    input(&controller, ProjectDetailInput::CancelArchive);
    frames
        .until("the dialog closed", |v| {
            page(v).is_some_and(|p| p.archive_confirm.is_none())
        })
        .await?;
    input(&controller, ProjectDetailInput::AskArchive);
    input(&controller, ProjectDetailInput::Archive);
    let view = frames
        .until("the archived page", |v| {
            page(v).is_some_and(|p| p.archived_label.is_some())
        })
        .await?;
    let shown = page(&view).ok_or_else(|| anyhow::anyhow!("page"))?;
    assert_eq!(shown.name, "Zebra notes", "it still opens, by its name");
    assert_eq!(shown.archive_confirm, None);

    controller.intent(Intent::OpenTab { tab: Tab::Projects });
    let gone = |v: &AppView| projects(v).is_some_and(|p| p.rows.iter().all(|r| r.id != zebra));
    frames.until("the list without it", gone).await?;
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    frames
        .until("the threads filter without it", |v| {
            threads(v).is_some_and(|l| {
                !l.project_choices.is_empty() && l.project_choices.iter().all(|c| c.id != zebra)
            })
        })
        .await?;
    controller.intent(Intent::OpenCommander);
    let view = frames
        .until("the palette", |v| v.commander.is_some())
        .await?;
    let rows: Vec<String> = view
        .commander
        .iter()
        .flat_map(|c| c.groups.iter().flat_map(|g| g.rows.iter()))
        .map(|r| r.title.clone())
        .collect();
    assert!(!rows.iter().any(|t| t.contains("Zebra")), "{rows:?}");
    controller.intent(Intent::CloseCommander);

    controller.intent(Intent::OpenTab { tab: Tab::Projects });
    controller.intent(Intent::Projects {
        input: ProjectsInput::SetTab {
            tab: ProjectsTab::Archived,
        },
    });
    frames
        .until("the Archived tab", |v| {
            projects(v).is_some_and(|p| {
                p.rows.len() == 1 && p.rows[0].id == zebra && p.rows[0].archived_label.is_some()
            })
        })
        .await?;
    controller.intent(Intent::OpenProject {
        project_id: zebra.clone(),
    });
    input(&controller, ProjectDetailInput::Unarchive);
    frames
        .until("the page unarchived", |v| {
            page(v).is_some_and(|p| p.project_id == zebra && p.archived_label.is_none())
        })
        .await?;
    assert!(
        daemon
            .project_now(zebra.parse()?)
            .is_some_and(|p| p.project.archived_at.is_none())
    );
    Ok(())
}
