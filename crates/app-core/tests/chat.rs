//! Chat headless: the driver over the in-memory daemon, through the sidebar, a conversation with
//! tool calls, a live turn that streams and finishes, sending in a new chat, Stop, delete and undo.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::Frames;
use ot_app_core::chat_list::{ChatListView, ChatSectionKind, RowAction};
use ot_app_core::conversation::{ChatPhase, ChatView, TurnItemView};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{AppConfig, AppView, Intent, ScreenView, Tab};

fn start(
    daemon: &MemoryDaemon,
    cache_dir: Option<std::path::PathBuf>,
) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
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

fn list(view: &AppView) -> Option<&ChatListView> {
    match &view.screen {
        ScreenView::ChatList { view, .. } | ScreenView::Chat { list: view, .. } => Some(view),
        _ => None,
    }
}

fn open_chat(view: &AppView) -> Option<&ChatView> {
    match &view.screen {
        ScreenView::ChatList { selected, .. } => selected.as_ref(),
        ScreenView::Chat { view, .. } => Some(view),
        _ => None,
    }
}

fn row_id(view: &AppView, title: &str) -> anyhow::Result<String> {
    list(view)
        .and_then(|l| {
            l.sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|r| r.title == title)
        })
        .map(|r| r.id.clone())
        .ok_or_else(|| anyhow::anyhow!("no chat {title}"))
}

fn quick() -> MemoryDaemon {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.set_chat_step(Duration::from_millis(5));
    daemon
}

#[tokio::test]
async fn the_sidebar_groups_pages_and_shows_a_running_badge() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            v.tab == Tab::Chats && list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    let sidebar = list(&view).ok_or_else(|| anyhow::anyhow!("list"))?;
    let kinds: Vec<_> = sidebar.sections.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            ChatSectionKind::Pinned,
            ChatSectionKind::Today,
            ChatSectionKind::Previous7Days,
            ChatSectionKind::Older
        ]
    );
    assert_eq!(sidebar.running_count, 1);
    assert!(sidebar.has_more && sidebar.can_load_more);

    controller.intent(Intent::LoadMoreChats);
    let view = frames
        .until("the second page", |v| {
            list(v).is_some_and(|l| l.row_count == 65)
        })
        .await?;
    assert!(list(&view).is_some_and(|l| !l.has_more));
    Ok(())
}

#[tokio::test]
async fn a_conversation_shows_thinking_tool_groups_and_markdown() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count > 0)
        })
        .await?;
    let id = row_id(&view, "Fix the flaky run screen test")?;
    controller.intent(Intent::SelectChat { chat_id: Some(id) });
    let view = frames
        .until("the conversation", |v| {
            open_chat(v).is_some_and(|c| !c.turns.is_empty() && c.phase == ChatPhase::Idle)
        })
        .await?;
    let chat = open_chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?;
    let items = &chat.turns[0].items;
    assert!(
        items
            .iter()
            .any(|i| matches!(i, TurnItemView::Thinking { .. }))
    );
    assert!(
        items
            .iter()
            .any(|i| matches!(i, TurnItemView::PermissionDenied { .. }))
    );
    assert!(
        items
            .iter()
            .any(|i| matches!(i, TurnItemView::Tools { calls, .. } if calls.len() == 1))
    );
    assert!(
        items
            .iter()
            .any(|i| matches!(i, TurnItemView::Text { doc } if !doc.is_empty()))
    );
    assert_eq!(
        chat.turns[0].usage.as_ref().map(|u| u.label.as_str()),
        Some("$0.18 · 6 steps")
    );
    Ok(())
}

#[tokio::test]
async fn a_running_chat_streams_to_the_end_and_then_runs_its_queued_follow_up() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count > 0)
        })
        .await?;
    let id = row_id(&view, "Why does keyset paging need a tie-break?")?;
    controller.intent(Intent::SelectChat { chat_id: Some(id) });
    let view = frames
        .until("the running conversation", |v| {
            open_chat(v).is_some_and(|c| c.turns.len() == 1 && c.queued.len() == 1 && c.can_stop)
        })
        .await?;
    assert!(open_chat(&view).is_some_and(|c| c.turns[0].is_running));

    // It finishes, then the queued follow-up runs and finishes too.
    let view = frames
        .until("both turns done", |v| {
            open_chat(v).is_some_and(|c| {
                c.queued.is_empty()
                    && c.turns.len() == 2
                    && c.turns.iter().all(|t| t.status_label == "Done")
                    && c.phase == ChatPhase::Idle
            })
        })
        .await?;
    let chat = open_chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?;
    assert!(chat.turns[0].streaming.is_none());
    assert!(
        chat.turns[0]
            .items
            .iter()
            .any(|i| matches!(i, TurnItemView::Text { .. }))
    );
    // The sidebar badge cleared as the stream said so.
    frames
        .until("the badge to clear", |v| {
            list(v).is_some_and(|l| l.running_count == 0)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn sending_in_a_new_chat_creates_it_streams_a_reply_and_stop_ends_a_turn()
-> anyhow::Result<()> {
    let daemon = quick();
    let dir = std::env::temp_dir().join(format!("ot-chat-prefs-{}", uuid::Uuid::now_v7()));
    let (controller, frames) = start(&daemon, Some(dir.clone()));
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    controller.intent(Intent::SelectChat { chat_id: None });
    let view = frames
        .until("a new chat composer", |v| {
            open_chat(v).is_some_and(|c| c.is_new && c.composer.ready)
        })
        .await?;
    let composer = &open_chat(&view)
        .ok_or_else(|| anyhow::anyhow!("chat"))?
        .composer;
    assert_eq!(composer.driver_name, "Claude Code");
    let target = composer.target_groups[0].choices[0].id.clone();
    controller.intent(Intent::ToggleChatTarget {
        checkout_id: target,
    });
    controller.intent(Intent::SetChatDraft {
        text: "How do I add a screen?".to_owned(),
    });
    frames
        .until("a sendable draft", |v| {
            open_chat(v).is_some_and(|c| c.composer.can_send)
        })
        .await?;
    controller.intent(Intent::SendChat);

    let view = frames
        .until("the new chat running", |v| {
            open_chat(v)
                .is_some_and(|c| !c.is_new && c.turns.len() == 1 && c.composer.draft.is_empty())
        })
        .await?;
    let chat = open_chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?;
    assert_eq!(chat.title, "How do I add a screen?");
    frames
        .until("it to finish", |v| {
            open_chat(v)
                .is_some_and(|c| c.turns[0].status_label == "Done" && c.turns[0].usage.is_some())
        })
        .await?;
    frames
        .until("the chat at the top of Today", |v| {
            list(v).is_some_and(|l| {
                l.sections
                    .iter()
                    .find(|s| s.kind == ChatSectionKind::Today)
                    .and_then(|s| s.rows.first())
                    .is_some_and(|r| r.title == "How do I add a screen?")
            })
        })
        .await?;

    // The choices were remembered for the next launch.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(dir.join("chat-prefs.json").exists());

    // A slow turn can be stopped; the queue then waits for the user.
    daemon.set_chat_step(Duration::from_millis(40));
    controller.intent(Intent::SetChatDraft {
        text: "Now a longer one".to_owned(),
    });
    controller.intent(Intent::SendChat);
    frames
        .until("the second turn running", |v| {
            open_chat(v).is_some_and(|c| c.turns.len() == 2 && c.can_stop)
        })
        .await?;
    controller.intent(Intent::SetChatDraft {
        text: "queued behind it".to_owned(),
    });
    controller.intent(Intent::SendChat);
    let view = frames
        .until("a queued follow-up", |v| {
            open_chat(v).is_some_and(|c| c.queued.len() == 1 && c.composer.draft.is_empty())
        })
        .await?;
    assert!(open_chat(&view).is_some_and(|c| c.composer.will_queue || c.can_stop));
    controller.intent(Intent::StopChat);
    let view = frames
        .until("the stopped turn", |v| {
            open_chat(v).is_some_and(|c| {
                c.turns.get(1).is_some_and(|t| t.status_label == "Stopped") && !c.can_stop
            })
        })
        .await?;
    let chat = open_chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?;
    assert!(
        chat.queue_note.is_some(),
        "the queue is paused after a stop"
    );
    let _ = std::fs::remove_dir_all(dir);
    Ok(())
}

#[tokio::test]
async fn delete_goes_through_at_once_and_undo_brings_the_chat_back() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    let id = row_id(&view, "Draft the release notes")?;
    controller.intent(Intent::DeleteChat {
        chat_id: id.clone(),
    });
    let view = frames
        .until("the chat gone with an undo", |v| {
            list(v).is_some_and(|l| {
                l.undo.is_some() && l.sections.iter().flat_map(|s| &s.rows).all(|r| r.id != id)
            })
        })
        .await?;
    assert_eq!(
        list(&view)
            .and_then(|l| l.undo.as_ref())
            .map(|u| u.message.as_str()),
        Some("Deleted “Draft the release notes”")
    );
    controller.intent(Intent::UndoDeleteChat);
    frames
        .until("the chat back", |v| {
            list(v).is_some_and(|l| {
                l.undo.is_none() && l.sections.iter().flat_map(|s| &s.rows).any(|r| r.id == id)
            })
        })
        .await?;

    // Pin and rename show at once through the list stream.
    controller.intent(Intent::PinChat {
        chat_id: id.clone(),
        pinned: true,
    });
    controller.intent(Intent::RenameChat {
        chat_id: id,
        title: "Release notes".to_owned(),
    });
    frames
        .until("pinned and renamed", |v| {
            list(v).is_some_and(|l| {
                l.sections.first().is_some_and(|s| {
                    s.kind == ChatSectionKind::Pinned
                        && s.rows.iter().any(|r| r.title == "Release notes")
                })
            })
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn groups_are_created_filled_renamed_reordered_and_deleted_through_the_driver()
-> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    let id = row_id(&view, "Draft the release notes")?;

    // New group from a row: created, then the chat moves in.
    controller.intent(Intent::StartNewChatGroup {
        chat_id: Some(id.clone()),
    });
    frames
        .until("the name field", |v| {
            list(v).is_some_and(|l| l.new_group.is_some())
        })
        .await?;
    controller.intent(Intent::CreateChatGroup {
        name: "Releases".to_owned(),
    });
    let group_section = |v: &AppView, title: &str| {
        list(v).and_then(|l| {
            l.sections
                .iter()
                .find(|s| s.kind == ChatSectionKind::Group && s.title == title)
                .cloned()
        })
    };
    let view = frames
        .until("the chat in its group", |v| {
            group_section(v, "Releases").is_some_and(|s| s.rows.iter().any(|r| r.id == id))
        })
        .await?;
    let releases = group_section(&view, "Releases")
        .and_then(|s| s.group_id)
        .ok_or_else(|| anyhow::anyhow!("no group id"))?;

    // A second, empty group still shows, and reordering puts it first.
    controller.intent(Intent::CreateChatGroup {
        name: "Later".to_owned(),
    });
    let view = frames
        .until("the empty group", |v| group_section(v, "Later").is_some())
        .await?;
    let later = group_section(&view, "Later")
        .and_then(|s| s.group_id)
        .ok_or_else(|| anyhow::anyhow!("no group id"))?;
    controller.intent(Intent::MoveChatGroup {
        group_id: later.clone(),
        target_id: releases.clone(),
    });
    frames
        .until("Later first", |v| {
            list(v).is_some_and(|l| {
                l.sections
                    .iter()
                    .filter(|s| s.kind == ChatSectionKind::Group)
                    .map(|s| s.title.as_str())
                    .eq(["Later", "Releases"])
            })
        })
        .await?;

    controller.intent(Intent::RenameChatGroup {
        group_id: releases.clone(),
        name: "Shipped".to_owned(),
    });
    frames
        .until("renamed", |v| group_section(v, "Shipped").is_some())
        .await?;

    // Remove from group: back among the date buckets.
    controller.intent(Intent::MoveChatToGroup {
        chat_id: id.clone(),
        group_id: None,
    });
    frames
        .until("ungrouped", |v| {
            group_section(v, "Shipped").is_some_and(|s| s.rows.is_empty())
                && list(v).is_some_and(|l| {
                    l.sections
                        .iter()
                        .filter(|s| s.kind != ChatSectionKind::Group)
                        .flat_map(|s| &s.rows)
                        .any(|r| r.id == id)
                })
        })
        .await?;

    // Deleting a group with a chat in it ungroups the chat.
    controller.intent(Intent::MoveChatToGroup {
        chat_id: id.clone(),
        group_id: Some(releases.clone()),
    });
    frames
        .until("grouped again", |v| {
            group_section(v, "Shipped").is_some_and(|s| s.rows.iter().any(|r| r.id == id))
        })
        .await?;
    controller.intent(Intent::DeleteChatGroup { group_id: releases });
    frames
        .until("group gone, chat kept", |v| {
            group_section(v, "Shipped").is_none()
                && list(v).is_some_and(|l| {
                    l.sections
                        .iter()
                        .filter(|s| s.kind != ChatSectionKind::Group)
                        .flat_map(|s| &s.rows)
                        .any(|r| r.id == id)
                })
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn offline_the_chat_screens_keep_their_data_and_refuse_writes() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    controller.intent(Intent::SelectChat { chat_id: None });
    frames
        .until("the composer", |v| {
            open_chat(v).is_some_and(|c| c.composer.ready)
        })
        .await?;
    daemon.set_reachable(false);
    controller.intent(Intent::Refresh);
    let view = frames
        .until("offline", |v| {
            !v.connection.online
                && list(v).is_some_and(|l| l.stale && !l.can_write)
                && open_chat(v).is_some_and(|c| !c.composer.can_edit)
        })
        .await?;
    assert_eq!(list(&view).map(|l| l.row_count), Some(50));
    daemon.set_reachable(true);
    frames
        .until("back online and live again", |v| {
            v.connection.online
                && list(v).is_some_and(|l| !l.stale && l.can_write && l.row_count == 50)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn archive_unread_and_fork_work_through_the_driver() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;

    // The fix chat finished while nobody looked: unread until it is opened.
    let fix = row_id(&view, "Fix the flaky run screen test")?;
    let unread = |v: &AppView, id: &str| {
        list(v).is_some_and(|l| {
            l.sections
                .iter()
                .flat_map(|s| &s.rows)
                .any(|r| r.id == id && r.unread)
        })
    };
    assert!(unread(&view, &fix));
    controller.intent(Intent::SelectChat {
        chat_id: Some(fix.clone()),
    });
    frames
        .until("the chat read", |v| {
            open_chat(v).is_some_and(|c| !c.turns.is_empty()) && !unread(v, &fix)
        })
        .await?;

    // Archive it from the menu, with an undo; it is in the archived view.
    controller.intent(Intent::ChatShortcut {
        key: "a".to_owned(),
    });
    let view = frames
        .until("the chat archived with an undo", |v| {
            list(v).is_some_and(|l| {
                l.undo
                    .as_ref()
                    .is_some_and(|u| u.message.starts_with("Archived"))
                    && l.sections.iter().flat_map(|s| &s.rows).all(|r| r.id != fix)
            })
        })
        .await?;
    assert!(list(&view).is_some_and(|l| !l.archived));
    controller.intent(Intent::ToggleArchivedChats);
    let view = frames
        .until("the archived view", |v| {
            list(v).is_some_and(|l| {
                l.archived && l.sections.iter().flat_map(|s| &s.rows).any(|r| r.id == fix)
            })
        })
        .await?;
    assert_eq!(list(&view).map(|l| l.row_count), Some(3));

    // Unarchive from the archived view, then go back to the list.
    controller.intent(Intent::ChatRowAction {
        chat_id: fix.clone(),
        action: RowAction::Unarchive,
    });
    frames
        .until("the archive without it", |v| {
            list(v).is_some_and(|l| l.archived && l.row_count == 2)
        })
        .await?;
    controller.intent(Intent::ToggleArchivedChats);
    let view = frames
        .until("the list with it back", |v| {
            list(v).is_some_and(|l| {
                !l.archived && l.sections.iter().flat_map(|s| &s.rows).any(|r| r.id == fix)
            })
        })
        .await?;

    // Fork a chat that has a session: the fork opens.
    let notes = row_id(&view, "Draft the release notes")?;
    controller.intent(Intent::ChatRowAction {
        chat_id: notes,
        action: RowAction::Fork,
    });
    frames
        .until("the fork open", |v| {
            open_chat(v).is_some_and(|c| c.title == "Fork of Draft the release notes")
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_plan_dock_creates_the_plans_chat_and_the_chats_tab_marks_it() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    let view = frames
        .until("the plans list", |v| {
            common::plans(v).is_some_and(|p| !p.rows.is_empty())
        })
        .await?;
    let plan = common::plans(&view)
        .and_then(|p| p.rows.first())
        .ok_or_else(|| anyhow::anyhow!("a plan"))?
        .clone();
    controller.intent(Intent::OpenPlan {
        plan_id: plan.id.clone(),
    });
    let dock_of = |v: &AppView| common::detail(v).map(|d| d.dock.clone());
    let view = frames
        .until("the dock's new chat", |v| {
            dock_of(v).is_some_and(|d| d.thread.as_ref().is_some_and(|t| t.composer.ready))
        })
        .await?;
    let dock = dock_of(&view).ok_or_else(|| anyhow::anyhow!("dock"))?;
    assert!(dock.chat_id.is_none(), "the demo plan has no chat yet");
    let composer = dock
        .thread
        .ok_or_else(|| anyhow::anyhow!("thread"))?
        .composer;
    if let Some(target) = composer
        .target_groups
        .first()
        .and_then(|g| g.choices.first())
    {
        controller.intent(Intent::ToggleChatTarget {
            checkout_id: target.id.clone(),
        });
    }
    controller.intent(Intent::SetChatDraft {
        text: "Split the last task in two".to_owned(),
    });
    frames
        .until("a sendable draft", |v| {
            dock_of(v).is_some_and(|d| d.thread.is_some_and(|t| t.composer.can_send))
        })
        .await?;
    controller.intent(Intent::SendDockChat);
    let view = frames
        .until("the reply, in the plan's new chat", |v| {
            dock_of(v).is_some_and(|d| {
                d.expanded
                    && d.chat_id.is_some()
                    && d.thread.is_some_and(|t| {
                        t.turns.len() == 1 && t.phase == ChatPhase::Idle && !t.loading
                    })
            })
        })
        .await?;
    let chat_id = dock_of(&view)
        .and_then(|d| d.chat_id)
        .ok_or_else(|| anyhow::anyhow!("the chat"))?;

    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    frames
        .until("the plan chat's row, marked with the plan", |v| {
            list(v).is_some_and(|l| {
                l.sections.iter().flat_map(|s| &s.rows).any(|r| {
                    r.id == chat_id
                        && r.plan_id.as_deref() == Some(plan.id.as_str())
                        && r.plan_title.as_deref() == Some(plan.title.as_str())
                        && r.title == "Split the last task in two"
                })
            })
        })
        .await?;
    Ok(())
}

/// Records when each frame arrived, to check how often streamed output is shown.
#[derive(Default)]
struct Timed(std::sync::Mutex<Vec<(std::time::Instant, AppView)>>);

impl ViewSink for Timed {
    fn render(&self, view: AppView) {
        if let Ok(mut frames) = self.0.lock() {
            frames.push((std::time::Instant::now(), view));
        }
    }
}

#[tokio::test]
async fn streamed_output_is_shown_at_most_once_per_stream_frame() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    // A piece of the reply every 20 ms: about a dozen pieces over ~240 ms, five a stream frame.
    daemon.set_chat_step(Duration::from_millis(20));
    let timed = Arc::new(Timed::default());
    let sink: Arc<dyn ViewSink> = timed.clone();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        ..AppConfig::default()
    };
    let controller = driver::spawn_with(daemon.clone(), config, Options::default(), sink, None);
    let last = || {
        timed
            .0
            .lock()
            .ok()
            .and_then(|f| f.last().map(|(_, v)| v.clone()))
    };
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let started = std::time::Instant::now();
    let id = loop {
        if let Some(id) = last()
            .as_ref()
            .and_then(|v| row_id(v, "Why does keyset paging need a tie-break?").ok())
        {
            break id;
        }
        anyhow::ensure!(started.elapsed() < Duration::from_secs(5), "no chat list");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    controller.intent(Intent::SelectChat { chat_id: Some(id) });
    loop {
        let done = last().is_some_and(|v| {
            open_chat(&v).is_some_and(|c| c.phase == ChatPhase::Idle && c.turns.len() == 2)
        });
        if done {
            break;
        }
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(10),
            "the stream never finished"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // The times at which the shown stream text changed, while a turn was streaming.
    let frames = timed.0.lock().map_err(|_| anyhow::anyhow!("poisoned"))?;
    let mut changes = Vec::new();
    let mut previous = None;
    for (at, view) in frames.iter() {
        let text = open_chat(view).and_then(|c| c.turns.iter().find_map(|t| t.streaming.clone()));
        if text.is_some() && text != previous {
            changes.push(*at);
        }
        previous = text;
    }
    anyhow::ensure!(
        changes.len() > 2,
        "{} stream frames: nothing streamed",
        changes.len()
    );
    let span = changes[changes.len() - 1] - changes[0];
    let most = span.as_millis() / driver::STREAM_FRAME.as_millis() + 2;
    assert!(
        changes.len() as u128 <= most,
        "{} stream frames in {span:?}: streamed output must wait out STREAM_FRAME",
        changes.len()
    );
    Ok(())
}
