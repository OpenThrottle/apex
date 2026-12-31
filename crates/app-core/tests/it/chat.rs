//! Chat headless: the driver over the in-memory daemon, through the sidebar, a conversation with
//! tool calls, a live turn that streams and finishes, sending in a new chat, Stop, delete and undo.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::chat_list::{ChatDropTarget, ChatListView, ChatSectionKind, RowAction};
use ot_app_core::client::AppClient;
use ot_app_core::conversation::{ActivityKind, ChatPhase, ChatView, TurnItemView};
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::snooze::{SnoozeInput, SnoozePreset};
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
            ChatSectionKind::Active,
            ChatSectionKind::Today,
            ChatSectionKind::Previous7Days,
            ChatSectionKind::Older,
            ChatSectionKind::Settled,
            ChatSectionKind::Snoozed
        ]
    );
    // The running chat, and the two that wait on the user (a tool prompt and a question).
    assert_eq!(sidebar.running_count, 3);
    assert!(sidebar.has_more && sidebar.can_load_more);

    controller.intent(Intent::LoadMoreChats);
    let view = frames
        .until("the second page", |v| {
            list(v).is_some_and(|l| l.row_count == 68)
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
            .any(|i| matches!(i, TurnItemView::Activity { group } if group.counts.iter().any(|c| c.kind == ActivityKind::Thought)))
    );
    assert!(
        items
            .iter()
            .any(|i| matches!(i, TurnItemView::PermissionDenied { .. }))
    );
    assert!(
        items
            .iter()
            .any(|i| matches!(i, TurnItemView::Activity { group } if group.counts.iter().any(|c| c.kind == ActivityKind::Command || c.kind == ActivityKind::Read || c.kind == ActivityKind::Search)))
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
    // The sidebar badge cleared as the stream said so: only the two threads waiting on the user
    // (a tool prompt and a question) are still running.
    frames
        .until("the badge to clear", |v| {
            list(v).is_some_and(|l| l.running_count == 2)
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
        .until(
            "the reply, in the plan's new chat, from the dock's strip",
            |v| {
                dock_of(v).is_some_and(|d| {
                    !d.expanded
                        && d.last_reply.is_some()
                        && d.message_count == 2
                        && d.chat_id.is_some()
                        && d.thread.is_some_and(|t| {
                            t.turns.len() == 1 && t.phase == ChatPhase::Idle && !t.loading
                        })
                })
            },
        )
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

fn section(
    view: &AppView,
    kind: ChatSectionKind,
) -> Option<&ot_app_core::chat_list::ChatSectionView> {
    list(view).and_then(|l| l.sections.iter().find(|s| s.kind == kind))
}

fn titles_in(view: &AppView, kind: ChatSectionKind) -> Vec<String> {
    section(view, kind)
        .map(|s| s.rows.iter().map(|r| r.title.clone()).collect())
        .unwrap_or_default()
}

fn chat_id_of(id: &str) -> anyhow::Result<ot_client::domain::ChatId> {
    Ok(id.parse()?)
}

#[tokio::test]
async fn settled_is_collapsed_until_opened_and_loads_newest_settled_first() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    let settled =
        section(&view, ChatSectionKind::Settled).ok_or_else(|| anyhow::anyhow!("Settled"))?;
    assert!(settled.collapsed && settled.rows.is_empty());
    assert!(section(&view, ChatSectionKind::Active).is_some_and(|s| s.rows.is_empty()));

    controller.intent(Intent::ToggleSettledChats);
    let view = frames
        .until("Settled open and loaded", |v| {
            section(v, ChatSectionKind::Settled).is_some_and(|s| !s.collapsed && s.rows.len() == 3)
        })
        .await?;
    let settled =
        section(&view, ChatSectionKind::Settled).ok_or_else(|| anyhow::anyhow!("Settled"))?;
    // Newest settled first; the daemon's reason for the automatic ones.
    let rows: Vec<(&str, Option<&str>)> = settled
        .rows
        .iter()
        .map(|r| (r.title.as_str(), r.caption.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("Move the automation editor to tokens", None),
            ("Ship the usage chart", Some("Settled · PR merged")),
            ("Spike: SQLite WAL on iOS", Some("Settled · idle 7 days")),
        ]
    );
    assert!(settled.rows.iter().all(|r| r.settled));
    assert!(!settled.has_more);
    // Settled does not count among the active chats, and the main list keeps its own paging.
    assert!(list(&view).is_some_and(|l| l.row_count == 50 && l.has_more));

    controller.intent(Intent::ToggleSettledChats);
    frames
        .until("Settled closed again", |v| {
            section(v, ChatSectionKind::Settled).is_some_and(|s| s.collapsed)
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn settle_and_reactivate_go_through_the_menu_with_the_archive_undo() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    controller.intent(Intent::ToggleSettledChats);
    let id = row_id(&view, "Draft the release notes")?;

    // `S` settles the selected chat.
    controller.intent(Intent::SelectChat {
        chat_id: Some(id.clone()),
    });
    frames
        .until("the chat open", |v| {
            open_chat(v).is_some_and(|c| c.title == "Draft the release notes")
        })
        .await?;
    controller.intent(Intent::ChatShortcut {
        key: "s".to_owned(),
    });
    let view = frames
        .until("the chat settled with an undo", |v| {
            list(v).is_some_and(|l| {
                l.undo
                    .as_ref()
                    .is_some_and(|u| u.message == "Settled “Draft the release notes”")
            }) && titles_in(v, ChatSectionKind::Settled)
                .first()
                .map(String::as_str)
                == Some("Draft the release notes")
        })
        .await?;
    assert!(list(&view).is_some_and(|l| l.row_count == 49));
    let row = section(&view, ChatSectionKind::Settled)
        .and_then(|s| s.rows.first())
        .ok_or_else(|| anyhow::anyhow!("row"))?;
    assert!(row.settled && row.caption.is_none());
    assert!(
        row.actions
            .iter()
            .any(|a| a.id == RowAction::Reactivate && a.shortcut == "S")
    );

    // Undo puts it back in Active.
    controller.intent(Intent::UndoDeleteChat);
    let view = frames
        .until("the settle undone", |v| {
            list(v).is_some_and(|l| l.undo.is_none() && l.row_count == 50)
                && !titles_in(v, ChatSectionKind::Settled)
                    .contains(&"Draft the release notes".to_owned())
        })
        .await?;
    assert!(row_id(&view, "Draft the release notes").is_ok());

    // Reactivate from Settled, then undo that: it settles again.
    let parked = titles_in(&view, ChatSectionKind::Settled)
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("a settled chat"))?;
    let parked_id = row_id(&view, &parked)?;
    controller.intent(Intent::ChatRowAction {
        chat_id: parked_id.clone(),
        action: RowAction::Reactivate,
    });
    let view = frames
        .until("the chat reactivated with an undo", |v| {
            list(v).is_some_and(|l| {
                l.undo
                    .as_ref()
                    .is_some_and(|u| u.message.starts_with("Reactivated"))
                    && l.row_count == 51
            })
        })
        .await?;
    assert!(!titles_in(&view, ChatSectionKind::Settled).contains(&parked));
    controller.intent(Intent::UndoDeleteChat);
    frames
        .until("settled again", |v| {
            list(v).is_some_and(|l| l.undo.is_none() && l.row_count == 50)
                && titles_in(v, ChatSectionKind::Settled).contains(&parked)
        })
        .await?;

    // The Auto-settle toggle writes the chat's setting.
    controller.intent(Intent::ChatRowAction {
        chat_id: id.clone(),
        action: RowAction::AutoSettle,
    });
    frames
        .until("auto-settle off", |v| {
            list(v).is_some_and(|l| {
                l.sections.iter().flat_map(|s| &s.rows).any(|r| {
                    r.id == id
                        && r.actions
                            .iter()
                            .any(|a| a.id == RowAction::AutoSettle && a.checked == Some(false))
                })
            })
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn dragging_into_and_out_of_settled_settles_reactivates_pins_and_groups() -> anyhow::Result<()>
{
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    controller.intent(Intent::ToggleSettledChats);
    let id = row_id(&view, "Draft the release notes")?;
    let settled_has = |v: &AppView| {
        titles_in(v, ChatSectionKind::Settled).contains(&"Draft the release notes".to_owned())
    };

    // In: dropping on Settled settles.
    controller.intent(Intent::DropChat {
        chat_id: id.clone(),
        target: ChatDropTarget::Settled,
    });
    frames
        .until("settled by drop", |v| {
            settled_has(v) && list(v).is_some_and(|l| l.row_count == 49)
        })
        .await?;

    // Out to Pinned: reactivated, then pinned.
    controller.intent(Intent::DropChat {
        chat_id: id.clone(),
        target: ChatDropTarget::Pinned,
    });
    frames
        .until("pinned", |v| {
            !settled_has(v)
                && titles_in(v, ChatSectionKind::Pinned)
                    .contains(&"Draft the release notes".to_owned())
        })
        .await?;

    // A group: settle it again (settling unpins), then drop it on the group.
    controller.intent(Intent::StartNewChatGroup { chat_id: None });
    controller.intent(Intent::CreateChatGroup {
        name: "Work".to_owned(),
    });
    let view = frames
        .until("the group", |v| {
            section(v, ChatSectionKind::Group).is_some()
        })
        .await?;
    let group_id = section(&view, ChatSectionKind::Group)
        .and_then(|s| s.group_id.clone())
        .ok_or_else(|| anyhow::anyhow!("group id"))?;
    controller.intent(Intent::DropChat {
        chat_id: id.clone(),
        target: ChatDropTarget::Settled,
    });
    let view = frames
        .until("settled and unpinned", |v| {
            settled_has(v)
                && !titles_in(v, ChatSectionKind::Pinned)
                    .contains(&"Draft the release notes".to_owned())
        })
        .await?;
    assert!(
        section(&view, ChatSectionKind::Settled)
            .and_then(|s| s.rows.first())
            .is_some_and(|r| !r.pinned)
    );
    controller.intent(Intent::DropChat {
        chat_id: id.clone(),
        target: ChatDropTarget::Group {
            group_id: group_id.clone(),
        },
    });
    frames
        .until("in the group", |v| {
            !settled_has(v)
                && titles_in(v, ChatSectionKind::Group)
                    .contains(&"Draft the release notes".to_owned())
        })
        .await?;

    // Settled keeps the group, and hides the chat from it; Active brings it back to the group.
    controller.intent(Intent::DropChat {
        chat_id: id.clone(),
        target: ChatDropTarget::Settled,
    });
    frames
        .until("settled out of its group", |v| {
            settled_has(v)
                && !titles_in(v, ChatSectionKind::Group)
                    .contains(&"Draft the release notes".to_owned())
        })
        .await?;
    controller.intent(Intent::DropChat {
        chat_id: id,
        target: ChatDropTarget::Active,
    });
    frames
        .until("back in its group", |v| {
            !settled_has(v)
                && titles_in(v, ChatSectionKind::Group)
                    .contains(&"Draft the release notes".to_owned())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn live_events_move_rows_between_active_and_settled_and_search_badges_them()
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
    controller.intent(Intent::ToggleSettledChats);
    frames
        .until("Settled loaded", |v| {
            section(v, ChatSectionKind::Settled).is_some_and(|s| s.rows.len() == 3)
        })
        .await?;

    // Another client settles it: the row leaves Active and tops Settled.
    daemon.chat_settle(chat_id_of(&id)?, None).await?;
    frames
        .until("moved to Settled", |v| {
            list(v).is_some_and(|l| l.row_count == 49)
                && titles_in(v, ChatSectionKind::Settled)
                    .first()
                    .map(String::as_str)
                    == Some("Draft the release notes")
        })
        .await?;

    // Search finds a settled chat, badged; an archived one does not come back.
    controller.intent(Intent::SetChatFilter {
        query: "release chat feature".to_owned(),
    });
    let view = frames
        .until("the match", |v| {
            section(v, ChatSectionKind::Matches)
                .is_some_and(|s| s.rows.iter().any(|r| r.title == "Draft the release notes"))
        })
        .await?;
    assert!(
        section(&view, ChatSectionKind::Matches).is_some_and(|s| s.rows.iter().all(|r| r.settled))
    );
    daemon.chat_archive(chat_id_of(&id)?).await?;
    frames
        .until("no match once archived", |v| {
            list(v).is_some_and(|l| !l.filter_searching)
                && section(v, ChatSectionKind::Matches)
                    .is_none_or(|s| s.rows.iter().all(|r| r.title != "Draft the release notes"))
        })
        .await?;
    controller.intent(Intent::SetChatFilter {
        query: String::new(),
    });

    // Unarchived, then reactivated by another client: it returns to Active.
    daemon.chat_unarchive(chat_id_of(&id)?).await?;
    daemon.chat_unsettle(chat_id_of(&id)?, None).await?;
    frames
        .until("back in Active", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
                && row_id(v, "Draft the release notes").is_ok()
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_dragged_range_settles_in_one_go_and_one_undo_restores_the_pins() -> anyhow::Result<()> {
    use ot_app_core::ChatRangeInput as Range;
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let rows = |v: &AppView| -> Vec<(String, bool)> {
        list(v).map_or_else(Vec::new, |l| {
            l.sections
                .iter()
                .filter(|s| s.kind != ChatSectionKind::Settled)
                .flat_map(|s| s.rows.iter().map(|r| (r.id.clone(), r.pinned)))
                .collect()
        })
    };
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    // Pin a second thread, so the range holds two pinned ones.
    let free = rows(&view)
        .into_iter()
        .find(|(_, pinned)| !pinned)
        .map(|(id, _)| id)
        .ok_or_else(|| anyhow::anyhow!("no unpinned thread"))?;
    controller.intent(Intent::PinChat {
        chat_id: free,
        pinned: true,
    });
    let view = frames
        .until("two pinned", |v| {
            rows(v).iter().filter(|(_, pinned)| *pinned).count() >= 2
        })
        .await?;
    let before = rows(&view);
    let pinned: Vec<String> = before
        .iter()
        .filter(|(_, pinned)| *pinned)
        .map(|(id, _)| id.clone())
        .collect();
    let (Some(first), Some(last)) = (pinned.first().cloned(), pinned.last().cloned()) else {
        anyhow::bail!("nothing pinned");
    };
    for input in [
        Range::Start { chat_id: first },
        Range::Over { chat_id: last },
        Range::Release,
    ] {
        controller.intent(Intent::DragChats { input });
    }
    let message = format!("Settled {} threads", pinned.len());
    frames
        .until("settled, with one undo", |v| {
            list(v).is_some_and(|l| l.undo.as_ref().is_some_and(|u| u.message == message))
                && rows(v).iter().all(|(id, _)| !pinned.contains(id))
        })
        .await?;
    controller.intent(Intent::UndoDeleteChat);
    frames
        .until("all back, pinned", |v| {
            list(v).is_some_and(|l| l.undo.is_none()) && rows(v) == before
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_snoozed_chat_is_badged_in_search_says_so_open_and_wakes_live_or_by_a_send()
-> anyhow::Result<()> {
    const TITLE: &str = "Draft the release notes";
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    let id = row_id(&view, TITLE)?;
    let choose = || Intent::Snooze {
        input: SnoozeInput::Choose {
            chat_id: Some(id.clone()),
            preset: SnoozePreset::UntilWoken,
        },
    };
    let snoozed_has =
        |v: &AppView| titles_in(v, ChatSectionKind::Snoozed).contains(&TITLE.to_owned());
    let active_has = |v: &AppView| {
        list(v).is_some_and(|l| {
            l.sections
                .iter()
                .filter(|s| s.kind != ChatSectionKind::Snoozed)
                .any(|s| s.rows.iter().any(|r| r.title == TITLE))
        })
    };

    controller.intent(choose());
    controller.intent(Intent::Snooze {
        input: SnoozeInput::ToggleSection,
    });
    let view = frames
        .until("snoozed, with the daemon's count", |v| {
            snoozed_has(v)
                && !active_has(v)
                && section(v, ChatSectionKind::Snoozed).is_some_and(|s| s.total == Some(1))
        })
        .await?;
    assert!(list(&view).is_some_and(|l| {
        l.undo
            .as_ref()
            .is_some_and(|u| u.message == format!("Snoozed “{TITLE}”"))
    }));

    // Search still finds it, badged.
    controller.intent(Intent::SetChatFilter {
        query: "release chat feature".to_owned(),
    });
    frames
        .until("the badged match", |v| {
            section(v, ChatSectionKind::Matches).is_some_and(|s| {
                s.rows.iter().any(|r| {
                    r.title == TITLE && r.snoozed && r.caption.as_deref() == Some("Snoozed")
                })
            })
        })
        .await?;
    controller.intent(Intent::SetChatFilter {
        query: String::new(),
    });

    // Another client wakes it: the row moves without a reload.
    daemon.chat_wake(chat_id_of(&id)?, None).await?;
    frames
        .until("back in Active", |v| active_has(v) && !snoozed_has(v))
        .await?;

    // Open and snoozed: the bar says so, the composer still sends, and the send wakes it.
    controller.intent(choose());
    frames.until("snoozed again", snoozed_has).await?;
    controller.intent(Intent::SelectChat {
        chat_id: Some(id.clone()),
    });
    frames
        .until("the snoozed bar", |v| {
            open_chat(v).is_some_and(|c| {
                c.archived.is_none()
                    && !c.turns.is_empty()
                    && c.snoozed
                        .as_ref()
                        .is_some_and(|bar| bar.action_label == "Wake")
            })
        })
        .await?;
    controller.intent(Intent::SetChatDraft {
        text: "Carry on".to_owned(),
    });
    controller.intent(Intent::SendChat);
    frames
        .until("woken by the send", |v| {
            open_chat(v).is_some_and(|c| c.snoozed.is_none())
        })
        .await?;
    Ok(())
}

#[tokio::test]
async fn an_archived_chats_composer_is_the_archived_bar_and_cannot_send() -> anyhow::Result<()> {
    let daemon = quick();
    let (controller, frames) = start(&daemon, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    let view = frames
        .until("the chat list", |v| {
            list(v).is_some_and(|l| l.row_count == 50)
        })
        .await?;
    let id = row_id(&view, "Draft the release notes")?;
    controller.intent(Intent::SelectChat {
        chat_id: Some(id.clone()),
    });
    frames
        .until("a sendable chat", |v| {
            open_chat(v).is_some_and(|c| {
                c.title == "Draft the release notes" && c.archived.is_none() && !c.turns.is_empty()
            })
        })
        .await?;

    // Archived by another client while it is open.
    daemon.chat_archive(chat_id_of(&id)?).await?;
    let view = frames
        .until("the archived bar", |v| {
            open_chat(v).is_some_and(|c| c.archived.is_some())
        })
        .await?;
    let chat = open_chat(&view).ok_or_else(|| anyhow::anyhow!("chat"))?;
    assert_eq!(
        chat.archived.as_ref().map(|b| b.message.as_str()),
        Some("Archived · Unarchive to reply")
    );
    assert!(!chat.composer.can_send && !chat.composer.can_edit);
    let turns = chat.turns.len();

    // Sending does nothing, and the daemon would refuse it as archived anyway.
    controller.intent(Intent::SetChatDraft {
        text: "one more thing".to_owned(),
    });
    controller.intent(Intent::SendChat);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let view = frames.last().ok_or_else(|| anyhow::anyhow!("frame"))?;
    assert_eq!(open_chat(&view).map(|c| c.turns.len()), Some(turns));
    let refused = daemon
        .chat_send(
            Some(chat_id_of(&id)?),
            "late".to_owned(),
            None,
            None,
            Vec::new(),
        )
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("the send was accepted"))?;
    assert!(matches!(
        refused.conflict.as_deref(),
        Some(ot_client::Conflict::ChatArchived { .. })
    ));

    // The bar's Unarchive brings the composer back.
    controller.intent(Intent::UnarchiveChat { chat_id: id });
    frames
        .until("the composer back", |v| {
            open_chat(v).is_some_and(|c| c.archived.is_none())
        })
        .await?;
    Ok(())
}
