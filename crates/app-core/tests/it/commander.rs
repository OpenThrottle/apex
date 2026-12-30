//! The ⌘K palette headless: the driver over the in-memory daemon, reachable and unreachable.

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::common::{Frames, search};
use ot_app_core::client::AppClient;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, CommanderRowKind, CommanderRowView, CommanderView, HighlightRange, Intent,
    OFFLINE_REASON, Tab, commander_prefs,
};

fn quick_demo() -> Demo {
    Demo {
        tasks: 3,
        lines_per_second: 500,
        task_duration: Duration::from_millis(150),
        autostart: false,
        start_on_run: false,
        onboarding: Default::default(),
    }
}

fn start(daemon: &MemoryDaemon, cache_dir: Option<PathBuf>) -> (Controller, Arc<Frames>) {
    start_with(daemon, cache_dir, None)
}

fn start_with(
    daemon: &MemoryDaemon,
    cache_dir: Option<PathBuf>,
    pairing_unavailable: Option<String>,
) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        poll_interval: Duration::from_millis(20),
        debounce: Duration::from_millis(10),
        commander_debounce: Duration::from_millis(10),
        pairing_unavailable,
        ..AppConfig::default()
    };
    let options = Options {
        cache_dir,
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    (controller, frames)
}

async fn online(frames: &Frames) -> anyhow::Result<Box<AppView>> {
    frames.until("connected", |v| v.connection.online).await
}

fn palette(view: &AppView) -> Option<&CommanderView> {
    view.commander.as_ref()
}

fn row<'a>(view: &'a CommanderView, id: &str) -> Option<&'a CommanderRowView> {
    view.groups
        .iter()
        .flat_map(|g| g.rows.iter())
        .find(|r| r.id == id)
}

#[tokio::test]
async fn open_close_and_toggle() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, None);
    online(&frames).await?;

    controller.intent(Intent::ToggleCommander);
    let view = frames
        .until("the palette open", |v| v.commander.is_some())
        .await?;
    let open = palette(&view).ok_or_else(|| anyhow::anyhow!("no palette"))?;
    assert_eq!(open.query, "");
    assert!(!open.stale);
    let titles: Vec<&str> = open.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Go to", "Plan", "Thread", "Settings", "View", "Help", "Projects"
        ]
    );
    assert_eq!(open.selected.as_deref(), Some("cmd:go-chats"));

    controller.intent(Intent::ToggleCommander);
    frames
        .until("the palette closed", |v| v.commander.is_none())
        .await?;
    controller.intent(Intent::OpenCommander);
    frames
        .until("the palette open again", |v| v.commander.is_some())
        .await?;
    controller.intent(Intent::CloseCommander);
    frames
        .until("the palette closed again", |v| v.commander.is_none())
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_task_id_fragment_finds_the_task_with_its_plan_and_highlight() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let plan_id = daemon.bench_plan_id();
    let plan = daemon
        .plan_get(plan_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no bench plan"))?;
    let tasks = daemon.task_list_by_plan(plan_id).await?;
    let task = tasks.first().ok_or_else(|| anyhow::anyhow!("no tasks"))?;
    let task_id = task.id.to_string();
    let tail = task_id[task_id.len() - 8..].to_owned();

    let (controller, frames) = start(&daemon, None);
    online(&frames).await?;
    controller.intent(Intent::OpenCommander);
    controller.intent(Intent::SetCommanderQuery {
        query: format!("Task-Id: {tail}"),
    });
    let key = format!("task:{task_id}");
    let view = frames
        .until("the task found by id", |v| {
            palette(v).is_some_and(|p| row(p, &key).is_some() && !p.id_lookup_pending)
        })
        .await?;
    let open = palette(&view).ok_or_else(|| anyhow::anyhow!("no palette"))?;
    let found = row(open, &key).ok_or_else(|| anyhow::anyhow!("no row"))?;
    assert_eq!(found.kind, CommanderRowKind::Task);
    assert_eq!(found.title, task.title);
    assert_eq!(found.subtitle.as_deref(), Some(plan.title.as_str()));
    assert_eq!(found.id_text.as_deref(), Some(task_id.as_str()));
    let len = u32::try_from(task_id.len())?;
    assert_eq!(
        found.id_highlight,
        Some(HighlightRange {
            start: len - 8,
            end: len
        })
    );
    assert!(found.status.is_some() && found.status_tone.is_some());
    assert!(found.enabled);

    // Activating it opens the task and remembers it.
    controller.intent(Intent::ActivateCommanderRow { row_id: key });
    let view = frames
        .until("the task detail", |v| {
            v.commander.is_none()
                && matches!(&v.screen, ot_app_core::ScreenView::TaskDetail { view } if view.task_id == task_id)
        })
        .await?;
    assert!(view.can_go_back);
    controller.intent(Intent::OpenCommander);
    let view = frames
        .until("the recent task", |v| {
            palette(v).is_some_and(|p| p.groups.first().is_some_and(|g| g.title == "Recent"))
        })
        .await?;
    let recent = palette(&view)
        .and_then(|p| p.groups.first())
        .and_then(|g| g.rows.first())
        .ok_or_else(|| anyhow::anyhow!("no recent"))?;
    assert_eq!(recent.id, format!("recent:task:{task_id}"));
    assert_eq!(recent.title, task.title);
    assert_eq!(recent.subtitle.as_deref(), Some(plan.title.as_str()));
    Ok(())
}

#[tokio::test]
async fn a_full_plan_id_is_the_exact_match_first() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let plan_id = daemon.bench_plan_id().to_string();
    let (controller, frames) = start(&daemon, None);
    online(&frames).await?;
    controller.intent(Intent::OpenCommander);
    controller.intent(Intent::SetCommanderQuery {
        query: format!("  {}  ", plan_id.to_uppercase()),
    });
    let key = format!("plan:{plan_id}");
    let view = frames
        .until("the exact match", |v| {
            palette(v).is_some_and(|p| row(p, &key).is_some())
        })
        .await?;
    let open = palette(&view).ok_or_else(|| anyhow::anyhow!("no palette"))?;
    let first = open
        .groups
        .first()
        .ok_or_else(|| anyhow::anyhow!("no groups"))?;
    assert_eq!(first.title, "Exact match");
    assert_eq!(
        first.rows.first().map(|r| r.id.as_str()),
        Some(key.as_str())
    );
    assert_eq!(open.selected.as_deref(), Some(key.as_str()));
    assert_eq!(
        first.rows.first().and_then(|r| r.id_highlight),
        Some(HighlightRange { start: 0, end: 36 })
    );

    // Return opens it.
    controller.intent(Intent::ActivateCommanderSelection);
    frames
        .until("the plan detail", |v| {
            v.commander.is_none()
                && matches!(&v.screen, ot_app_core::ScreenView::PlanDetail { view } if view.plan_id == plan_id)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn return_on_a_query_with_no_match_searches_for_it() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, None);
    online(&frames).await?;
    controller.intent(Intent::OpenCommander);
    controller.intent(Intent::SetCommanderQuery {
        query: "zzqxv".to_owned(),
    });
    let view = frames
        .until("only the fallback", |v| {
            palette(v).is_some_and(|p| p.query == "zzqxv" && !p.search_pending)
        })
        .await?;
    let open = palette(&view).ok_or_else(|| anyhow::anyhow!("no palette"))?;
    let rows: Vec<&str> = open
        .groups
        .iter()
        .flat_map(|g| g.rows.iter().map(|r| r.id.as_str()))
        .collect();
    assert_eq!(rows, ["fallback"]);
    assert_eq!(open.selected.as_deref(), Some("fallback"));

    controller.intent(Intent::ActivateCommanderSelection);
    let view = frames
        .until("search submitted", |v| {
            v.commander.is_none()
                && search(v).is_some_and(|s| {
                    s.query == "zzqxv"
                        && s.empty_message.as_deref() == Some("No results for “zzqxv”")
                })
        })
        .await?;
    assert_eq!(view.tab, Tab::Search);
    Ok(())
}

#[tokio::test]
async fn a_disabled_command_shows_its_reason_and_does_nothing() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start_with(&daemon, None, Some("Pair from the Mac".to_owned()));
    online(&frames).await?;
    controller.intent(Intent::OpenCommander);
    controller.intent(Intent::SetCommanderQuery {
        query: "pair".to_owned(),
    });
    let view = frames
        .until("pair a phone listed", |v| {
            palette(v).is_some_and(|p| p.query == "pair" && row(p, "cmd:pair-phone").is_some())
        })
        .await?;
    let pair = palette(&view)
        .and_then(|p| row(p, "cmd:pair-phone"))
        .ok_or_else(|| anyhow::anyhow!("no pair"))?;
    assert!(!pair.enabled);
    assert_eq!(pair.disabled_reason.as_deref(), Some("Pair from the Mac"));

    controller.intent(Intent::ActivateCommanderRow {
        row_id: "cmd:pair-phone".to_owned(),
    });
    controller.intent(Intent::SetCommanderQuery {
        query: "pair ".to_owned(),
    });
    let view = frames
        .until("still open", |v| {
            palette(v).is_some_and(|p| p.query == "pair ")
        })
        .await?;
    assert_eq!(
        palette(&view).and_then(|p| p.selected.as_deref()),
        Some("cmd:pair-phone"),
        "the disabled row is selected"
    );
    assert_eq!(view.title, "Plans");
    Ok(())
}

#[tokio::test]
async fn go_back_and_forward_walk_the_history_and_show_only_when_they_can() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, None);
    online(&frames).await?;
    controller.intent(Intent::OpenCommander);
    controller.intent(Intent::SetCommanderQuery {
        query: "go".to_owned(),
    });
    let view = frames
        .until("the palette", |v| {
            palette(v).is_some_and(|p| p.query == "go")
        })
        .await?;
    let open = palette(&view).ok_or_else(|| anyhow::anyhow!("palette"))?;
    assert!(row(open, "cmd:back").is_none() && row(open, "cmd:forward").is_none());
    controller.intent(Intent::CloseCommander);

    controller.intent(Intent::OpenTab { tab: Tab::Search });
    controller.intent(Intent::OpenCommander);
    controller.intent(Intent::SetCommanderQuery {
        query: "back".to_owned(),
    });
    let view = frames
        .until("go back listed", |v| {
            palette(v).is_some_and(|p| p.query == "back" && row(p, "cmd:back").is_some())
        })
        .await?;
    let back = palette(&view)
        .and_then(|p| row(p, "cmd:back"))
        .ok_or_else(|| anyhow::anyhow!("no back"))?;
    assert!(back.enabled);
    assert_eq!(back.shortcut_hint.as_deref(), Some("⌘←"));
    controller.intent(Intent::ActivateCommanderRow {
        row_id: "cmd:back".to_owned(),
    });
    let view = frames
        .until("back on plans", |v| {
            v.commander.is_none() && v.tab == Tab::Plans
        })
        .await?;
    assert!(view.can_go_forward && !view.can_go_history_back);

    controller.intent(Intent::OpenCommander);
    controller.intent(Intent::SetCommanderQuery {
        query: "forward".to_owned(),
    });
    frames
        .until("go forward listed", |v| {
            palette(v).is_some_and(|p| {
                p.query == "forward"
                    && row(p, "cmd:forward")
                        .is_some_and(|r| r.shortcut_hint.as_deref() == Some("⌘→"))
            })
        })
        .await?;
    controller.intent(Intent::ActivateCommanderRow {
        row_id: "cmd:forward".to_owned(),
    });
    let view = frames
        .until("forward on search", |v| {
            v.commander.is_none() && v.tab == Tab::Search
        })
        .await?;
    assert!(view.can_go_history_back && !view.can_go_forward);
    Ok(())
}

#[tokio::test]
async fn recents_are_ordered_deduped_and_persisted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = MemoryDaemon::new(quick_demo());
    let bench = daemon.bench_plan_id().to_string();
    {
        let (controller, frames) = start(&daemon, Some(dir.path().to_owned()));
        let view = frames
            .until("plans", |v| {
                common::plans(v).is_some_and(|p| p.rows.len() >= 2 && !p.stale)
            })
            .await?;
        let list = common::plans(&view).ok_or_else(|| anyhow::anyhow!("plans"))?;
        let other = list
            .rows
            .iter()
            .find(|r| r.id != bench)
            .map(|r| (r.id.clone(), r.title.clone()))
            .ok_or_else(|| anyhow::anyhow!("another plan"))?;
        for id in [&bench, &other.0, &bench] {
            controller.intent(Intent::OpenTab { tab: Tab::Plans });
            controller.intent(Intent::OpenPlan {
                plan_id: id.clone(),
            });
        }
        // A command run from the palette is remembered too.
        controller.intent(Intent::OpenCommander);
        controller.intent(Intent::ActivateCommanderRow {
            row_id: "cmd:go-search".to_owned(),
        });
        controller.intent(Intent::OpenCommander);
        let view = frames
            .until("recents", |v| {
                palette(v).is_some_and(|p| p.groups.first().is_some_and(|g| g.rows.len() == 3))
            })
            .await?;
        let rows: Vec<String> = palette(&view)
            .and_then(|p| p.groups.first())
            .map(|g| g.rows.iter().map(|r| r.id.clone()).collect())
            .unwrap_or_default();
        assert_eq!(
            rows,
            [
                format!("recent:plan:{bench}"),
                format!("recent:plan:{}", other.0),
                "recent:cmd:go-search".to_owned(),
            ]
        );
        assert_eq!(
            palette(&view)
                .and_then(|p| p.groups.first())
                .and_then(|g| g.rows.get(1))
                .map(|r| r.title.as_str()),
            Some(other.1.as_str())
        );
        drop(controller);
    }

    // Written beside the cache, and read back at the next launch.
    let started = Instant::now();
    loop {
        let prefs = commander_prefs::load(dir.path());
        if prefs.entities.len() == 2 && prefs.commands.len() == 1 {
            break;
        }
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(5),
            "recents never written: {prefs:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (controller, frames) = start(&daemon, Some(dir.path().to_owned()));
    controller.intent(Intent::OpenCommander);
    let view = frames
        .until("recents after a restart", |v| {
            palette(v).is_some_and(|p| p.groups.first().is_some_and(|g| g.title == "Recent"))
        })
        .await?;
    let first = palette(&view)
        .and_then(|p| p.groups.first())
        .and_then(|g| g.rows.first())
        .map(|r| r.id.clone());
    assert_eq!(first, Some(format!("recent:plan:{bench}")));
    Ok(())
}

#[tokio::test]
async fn offline_lists_commands_marks_stale_and_looks_nothing_up() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    daemon.set_reachable(false);
    let (controller, frames) = start(&daemon, None);
    frames
        .until("unreachable", |v| {
            v.connection.status == ot_app_core::ConnectionStatus::Starting
        })
        .await?;
    controller.intent(Intent::OpenCommander);
    let plan_id = daemon.bench_plan_id().to_string();
    controller.intent(Intent::SetCommanderQuery {
        query: plan_id.clone(),
    });
    let view = frames
        .until("the palette offline", |v| {
            palette(v).is_some_and(|p| p.query == plan_id)
        })
        .await?;
    let open = palette(&view).ok_or_else(|| anyhow::anyhow!("no palette"))?;
    assert!(open.stale);
    assert!(!open.id_lookup_pending && !open.search_pending);
    assert!(row(open, &format!("plan:{plan_id}")).is_none());

    controller.intent(Intent::SetCommanderQuery {
        query: "refresh".to_owned(),
    });
    let view = frames
        .until("commands offline", |v| {
            palette(v).is_some_and(|p| p.query == "refresh")
        })
        .await?;
    let refresh = palette(&view)
        .and_then(|p| row(p, "cmd:refresh"))
        .ok_or_else(|| anyhow::anyhow!("no refresh"))?;
    assert_eq!(refresh.disabled_reason.as_deref(), Some(OFFLINE_REASON));

    // Commands still run.
    controller.intent(Intent::SetCommanderQuery {
        query: "settings".to_owned(),
    });
    controller.intent(Intent::ActivateCommanderRow {
        row_id: "cmd:go-settings".to_owned(),
    });
    frames
        .until("settings", |v| {
            v.commander.is_none() && v.tab == Tab::Settings
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_chat_hit_is_a_chat_row_and_opens_the_chat() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(quick_demo());
    let (controller, frames) = start(&daemon, None);
    online(&frames).await?;
    controller.intent(Intent::OpenCommander);
    // Words from a seeded chat's prompt, not from its title.
    controller.intent(Intent::SetCommanderQuery {
        query: "release chat feature".to_owned(),
    });
    let view = frames
        .until("the chat hit", |v| {
            palette(v).is_some_and(|p| {
                !p.search_pending
                    && p.groups
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| r.kind == CommanderRowKind::Chat)
            })
        })
        .await?;
    let open = palette(&view).ok_or_else(|| anyhow::anyhow!("no palette"))?;
    let hit = open
        .groups
        .iter()
        .flat_map(|g| &g.rows)
        .find(|r| r.kind == CommanderRowKind::Chat)
        .ok_or_else(|| anyhow::anyhow!("no chat row"))?;
    assert_eq!(hit.title, "Draft the release notes");
    assert!(hit.enabled);
    let chat_id = hit
        .id
        .strip_prefix("search:")
        .ok_or_else(|| anyhow::anyhow!("not a search row: {}", hit.id))?
        .to_owned();

    controller.intent(Intent::ActivateCommanderRow {
        row_id: hit.id.clone(),
    });
    frames
        .until("the chat is open", |v| {
            v.commander.is_none()
                && matches!(
                    &v.screen,
                    ot_app_core::ScreenView::Chat { view, .. } if view.chat_id.as_deref() == Some(chat_id.as_str())
                )
        })
        .await?;
    Ok(())
}
