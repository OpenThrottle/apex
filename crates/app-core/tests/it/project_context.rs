//! A project's context headless (plan 3ec070a7): the driver over the in-memory daemon, from the
//! project's page and from a thread's menu.

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, ContextAttachInput, ContextInput, ContextKind, ContextRowView, Intent,
    PlanContextRowView, ProjectContextView, ProjectDetailInput, ProjectTab, RowAction, ScreenView,
    Tab,
};

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let options = Options {
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        ..AppConfig::default()
    };
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    (controller, frames)
}

fn context(view: &AppView) -> Option<&ProjectContextView> {
    match &view.screen {
        ScreenView::ProjectDetail { view } => view.context.as_ref(),
        _ => None,
    }
}

fn rows(view: &AppView) -> Vec<&ContextRowView> {
    context(view)
        .into_iter()
        .flat_map(|c| &c.groups)
        .flat_map(|g| &g.rows)
        .collect()
}

fn do_it(controller: &Controller, input: ContextInput) {
    controller.intent(Intent::ProjectContext { input });
}

/// Open the Context tab of the demo's first project, which has five items.
async fn open(controller: &Controller, frames: &Frames) -> anyhow::Result<Box<AppView>> {
    controller.intent(Intent::OpenTab { tab: Tab::Projects });
    let view = frames
        .until(
            "the projects",
            |v| matches!(&v.screen, ScreenView::Projects { view } if !view.rows.is_empty()),
        )
        .await?;
    let ScreenView::Projects { view } = &view.screen else {
        anyhow::bail!("projects");
    };
    let id = view
        .rows
        .iter()
        .find(|r| r.name == "OpenThrottle Apex")
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("no apex project"))?;
    controller.intent(Intent::OpenProject { project_id: id });
    controller.intent(Intent::ProjectDetail {
        input: ProjectDetailInput::SetTab {
            tab: ProjectTab::Context,
        },
    });
    frames.until("the context", |v| rows(v).len() == 5).await
}

#[tokio::test]
async fn an_item_is_added_toggled_edited_and_deleted() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    open(&controller, &frames).await?;

    do_it(
        &controller,
        ContextInput::OpenAdd {
            kind: ContextKind::Spec,
        },
    );
    do_it(
        &controller,
        ContextInput::SetTitle {
            text: "Offline mode".to_owned(),
        },
    );
    do_it(
        &controller,
        ContextInput::SetBody {
            text: "It works offline.".to_owned(),
        },
    );
    do_it(&controller, ContextInput::Save);
    let added = |v: &AppView| {
        rows(v)
            .into_iter()
            .find(|r| r.title == "Offline mode")
            .cloned()
    };
    let view = frames
        .until("the new spec", |v| {
            added(v).is_some() && context(v).is_some_and(|c| c.sheet.is_none())
        })
        .await?;
    let item_id = added(&view).map(|r| r.id).unwrap_or_default();

    do_it(
        &controller,
        ContextInput::SetItemFeedsPlans {
            item_id: item_id.clone(),
            on: false,
        },
    );
    frames
        .until("the toggle", |v| added(v).is_some_and(|r| !r.feeds_plans))
        .await?;

    do_it(
        &controller,
        ContextInput::OpenEdit {
            item_id: item_id.clone(),
        },
    );
    frames
        .until("its text in the sheet", |v| {
            context(v)
                .and_then(|c| c.sheet.as_ref())
                .is_some_and(|s| s.body == "It works offline.")
        })
        .await?;
    do_it(
        &controller,
        ContextInput::SetTitle {
            text: "Renamed".to_owned(),
        },
    );
    do_it(&controller, ContextInput::Save);
    frames
        .until("the rename", |v| {
            rows(v)
                .iter()
                .any(|r| r.title == "Renamed" && !r.feeds_plans)
        })
        .await?;

    do_it(&controller, ContextInput::AskDelete { item_id });
    do_it(&controller, ContextInput::ConfirmDelete);
    frames
        .until("the delete", |v| {
            rows(v).len() == 5 && rows(v).iter().all(|r| r.title != "Renamed")
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_stale_summary_is_written_again() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.set_chat_step(Duration::from_millis(20));
    let (controller, frames) = start(&daemon);
    let view = open(&controller, &frames).await?;
    let badges = |v: &AppView| -> Vec<String> {
        rows(v)
            .last()
            .map(|r| r.badges.iter().map(|b| b.label.clone()).collect())
            .unwrap_or_default()
    };
    assert_eq!(badges(&view), ["Stale"]);
    let item_id = rows(&view).last().map(|r| r.id.clone()).unwrap_or_default();
    do_it(&controller, ContextInput::Refresh { item_id });
    frames
        .until("the job", |v| badges(v) == ["Summarizing…"])
        .await?;
    frames
        .until("the new summary", |v| {
            rows(v).len() == 5 && badges(v).is_empty()
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_thread_is_added_to_a_project_from_its_menu() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until(
            "the threads",
            |v| matches!(&v.screen, ScreenView::ChatList { view, .. } if view.row_count > 0),
        )
        .await?;
    let ScreenView::ChatList { view, .. } = &view.screen else {
        anyhow::bail!("threads");
    };
    let row = view
        .sections
        .iter()
        .flat_map(|s| &s.rows)
        .find(|r| r.title == "Move the shared types into one crate")
        .ok_or_else(|| anyhow::anyhow!("no thread"))?;
    assert!(
        row.actions
            .iter()
            .any(|a| a.id == RowAction::AddToContext && a.enabled)
    );
    controller.intent(Intent::ChatRowAction {
        chat_id: row.id.clone(),
        action: RowAction::AddToContext,
    });
    let view = frames
        .until("the dialog's projects", |v| {
            v.context_attach
                .as_ref()
                .is_some_and(|d| d.projects.len() > 1)
        })
        .await?;
    let project_id = view
        .context_attach
        .iter()
        .flat_map(|d| &d.projects)
        .find(|p| p.name == "OpenThrottle Apex")
        .map(|p| p.id.clone())
        .unwrap_or_default();
    controller.intent(Intent::ContextAttach {
        input: ContextAttachInput::Pick {
            project_id: project_id.clone(),
        },
    });
    controller.intent(Intent::ContextAttach {
        input: ContextAttachInput::Confirm,
    });
    frames
        .until("the toast", |v| {
            v.context_attach.is_none()
                && v.toasts
                    .iter()
                    .any(|t| t.title == "Added to project context")
        })
        .await?;
    controller.intent(Intent::OpenProject { project_id });
    controller.intent(Intent::ProjectDetail {
        input: ProjectDetailInput::SetTab {
            tab: ProjectTab::Context,
        },
    });
    frames
        .until("the thread", |v| {
            rows(v)
                .iter()
                .any(|r| r.title == "Move the shared types into one crate")
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_plan_excludes_and_pins_items_of_its_project() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    // The demo's first plan leaves out "Remote access" and pins "Navigation guidelines".
    controller.intent(Intent::OpenPlan {
        plan_id: daemon.bench_plan_id().to_string(),
    });
    let of = |v: &AppView| match &v.screen {
        ScreenView::PlanDetail { view } => view.context.clone(),
        _ => None,
    };
    let titles = |rows: &[PlanContextRowView]| -> Vec<String> {
        rows.iter().map(|r| r.title.clone()).collect()
    };
    let view = frames
        .until("the plan's context", |v| {
            of(v).is_some_and(|c| !c.items.is_empty() && c.can_change)
        })
        .await?;
    let context = of(&view).ok_or_else(|| anyhow::anyhow!("no context"))?;
    assert_eq!(
        titles(&context.items)[..3],
        [
            "What the first release does",
            "Project page",
            "Navigation guidelines"
        ]
    );
    assert_eq!(context.items[1].detail, "Design · 26 characters");
    assert!(context.items[2].badges.iter().any(|b| b.label == "Pinned"));
    assert_eq!(titles(&context.excluded), ["Remote access"]);
    assert!(context.pinnable.is_empty() && context.budget_label.is_some());

    // Back in, then the pin out.
    controller.intent(context.excluded[0].actions[0].intent.clone());
    let view = frames
        .until("the item back in", |v| {
            of(v).is_some_and(|c| c.excluded.is_empty() && c.can_change)
        })
        .await?;
    let context = of(&view).ok_or_else(|| anyhow::anyhow!("no context"))?;
    assert_eq!(context.items[1].title, "Remote access");
    controller.intent(context.items[3].actions[0].intent.clone());
    let view = frames
        .until("the pin out", |v| {
            of(v).is_some_and(|c| !c.pinnable.is_empty() && c.can_change)
        })
        .await?;
    let context = of(&view).ok_or_else(|| anyhow::anyhow!("no context"))?;
    assert_eq!(titles(&context.pinnable), ["Navigation guidelines"]);
    Ok(())
}
