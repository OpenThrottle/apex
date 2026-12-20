//! Settling and snoozing without the daemon (plan 01a29436): the driver over the in-memory
//! daemon, through a restart, a reconnect, a connection lost mid-send and a thread that moved on.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::common::Frames;
use ot_app_core::chat_list::{ChatListView, ChatRowView, ChatSectionKind, RowAction};
use ot_app_core::client::AppClient;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::offline_queue::{self, RestAction};
use ot_app_core::window_group::{WindowGroup, WindowSeat};
use ot_app_core::{AppConfig, AppView, Intent, ScreenView, Tab};
use ot_client::domain::{Chat, ChatId};

const DAEMON: &str = "memory";
const THREAD: &str = "Draft the release notes";
const OTHER: &str = "Fix the flaky run screen test";

fn start(
    daemon: &MemoryDaemon,
    cache_dir: &std::path::Path,
    window: Option<WindowSeat>,
) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        daemon_key: DAEMON.to_owned(),
        ..AppConfig::default()
    };
    let options = Options {
        cache_dir: Some(cache_dir.to_owned()),
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        window,
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    let controller = driver::spawn_with(daemon.clone(), config, options, sink, None);
    controller.intent(Intent::OpenTab { tab: Tab::Chats });
    (controller, frames)
}

fn dir() -> PathBuf {
    std::env::temp_dir().join(format!("ot-offline-rest-{}", uuid::Uuid::now_v7()))
}

fn list(view: &AppView) -> Option<&ChatListView> {
    match &view.screen {
        ScreenView::ChatList { view, .. } | ScreenView::Chat { list: view, .. } => Some(view),
        _ => None,
    }
}

/// The row of `title`, and the section it is in.
fn row<'a>(view: &'a AppView, title: &str) -> Option<(ChatSectionKind, &'a ChatRowView)> {
    list(view)?.sections.iter().find_map(|section| {
        let row = section.rows.iter().find(|row| row.title == title)?;
        Some((section.kind, row))
    })
}

fn is_in(view: &AppView, title: &str, kind: ChatSectionKind, waits: bool) -> bool {
    row(view, title).is_some_and(|(at, row)| at == kind && row.sync_label.is_some() == waits)
}

fn online(view: &AppView) -> bool {
    list(view).is_some_and(|list| list.can_write && list.row_count > 0)
}

fn away(view: &AppView) -> bool {
    list(view).is_some_and(|list| !list.can_write && list.row_count > 0)
}

async fn listed(frames: &Frames, title: &str) -> anyhow::Result<ChatId> {
    let view = frames
        .until("the list", |v| online(v) && row(v, title).is_some())
        .await?;
    let (_, row) = row(&view, title).ok_or_else(|| anyhow::anyhow!("no {title}"))?;
    Ok(row.id.parse()?)
}

fn act(controller: &Controller, id: ChatId, action: RowAction) {
    controller.intent(Intent::ChatRowAction {
        chat_id: id.to_string(),
        action,
    });
}

async fn settle_away(
    daemon: &MemoryDaemon,
    controller: &Controller,
    frames: &Frames,
    threads: &[(ChatId, &str)],
) -> anyhow::Result<()> {
    daemon.set_reachable(false);
    frames.until("offline", away).await?;
    for (id, title) in threads {
        act(controller, *id, RowAction::Settle);
        frames
            .until("settled here", |v| {
                is_in(v, title, ChatSectionKind::Settled, true)
            })
            .await?;
    }
    Ok(())
}

async fn chat(daemon: &MemoryDaemon, id: ChatId) -> anyhow::Result<Chat> {
    let item = daemon.chat_get(id).await?;
    Ok(item.ok_or_else(|| anyhow::anyhow!("no such thread"))?.chat)
}

fn toasted(view: &AppView, text: &str) -> bool {
    view.toasts.iter().any(|toast| {
        toast.title.contains(text) || toast.body.as_deref().is_some_and(|b| b.contains(text))
    })
}

#[tokio::test]
async fn settled_offline_it_is_still_settled_after_a_restart_and_a_reconnect() -> anyhow::Result<()>
{
    let (daemon, dir) = (MemoryDaemon::new(Demo::default()), dir());
    let (controller, frames) = start(&daemon, &dir, None);
    let id = listed(&frames, THREAD).await?;
    settle_away(&daemon, &controller, &frames, &[(id, THREAD)]).await?;
    assert_eq!(daemon.rests(), []);
    drop((controller, frames));

    // A cache of another version is ignored; what waits is kept apart from it.
    std::fs::write(dir.join(ot_app_core::cache::FILE), r#"{"version":0}"#)?;
    assert_eq!(offline_queue::load(&dir, DAEMON).len(), 1);
    assert_eq!(offline_queue::load(&dir, "another daemon"), []);
    let (_controller, frames) = start(&daemon, &dir, None);
    frames
        .until("settled after the restart", |v| {
            is_in(v, THREAD, ChatSectionKind::Settled, true)
        })
        .await?;
    daemon.set_reachable(true);
    frames
        .until("sent", |v| {
            online(v)
                && row(v, THREAD).is_none_or(|(at, row)| {
                    at == ChatSectionKind::Settled && row.sync_label.is_none()
                })
        })
        .await?;
    assert_eq!(daemon.rests(), [(id, RestAction::Settle)]);
    let chat = chat(&daemon, id).await?;
    assert!(chat.settled_at.is_some());
    assert_eq!(offline_queue::load(&dir, DAEMON), []);
    Ok(())
}

#[tokio::test]
async fn a_thread_that_moved_on_is_left_alone_and_named() -> anyhow::Result<()> {
    let (daemon, dir) = (MemoryDaemon::new(Demo::default()), dir());
    let (controller, frames) = start(&daemon, &dir, None);
    let id = listed(&frames, THREAD).await?;
    settle_away(&daemon, &controller, &frames, &[(id, THREAD)]).await?;
    daemon.touch_chat(id);
    daemon.set_reachable(true);
    let view = frames
        .until("the toast", |v| toasted(v, "1 offline change skipped"))
        .await?;
    assert!(toasted(&view, THREAD));
    frames
        .until("active again", |v| {
            row(v, THREAD)
                .is_some_and(|(at, row)| at != ChatSectionKind::Settled && row.sync_label.is_none())
        })
        .await?;
    assert_eq!(chat(&daemon, id).await?.settled_at, None);
    Ok(())
}

#[tokio::test]
async fn an_answer_lost_with_the_connection_is_asked_for_again_without_a_second_effect()
-> anyhow::Result<()> {
    let (daemon, dir) = (MemoryDaemon::new(Demo::default()), dir());
    let (controller, frames) = start(&daemon, &dir, None);
    let id = listed(&frames, THREAD).await?;
    let other = listed(&frames, OTHER).await?;
    settle_away(
        &daemon,
        &controller,
        &frames,
        &[(id, THREAD), (other, OTHER)],
    )
    .await?;

    daemon.lose_next_rest_answer();
    daemon.set_reachable(true);
    // Done on the daemon, but the app never heard so: both still wait.
    while daemon.rests().is_empty() {
        // Lets the driver work; the condition above is what is waited for.
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    frames.until("offline again", away).await?;
    assert_eq!(offline_queue::load(&dir, DAEMON).len(), 2);
    daemon.set_reachable(true);
    let first = chat(&daemon, id).await?.settled_at;
    assert!(first.is_some());
    let view = frames
        .until("both sent", |v| {
            online(v)
                && [THREAD, OTHER]
                    .iter()
                    .all(|title| row(v, title).is_none_or(|(_, row)| row.sync_label.is_none()))
        })
        .await?;
    assert!(!toasted(&view, "skipped"));
    let settle = RestAction::Settle;
    assert_eq!(
        daemon.rests(),
        [(id, settle), (id, settle), (other, settle)]
    );
    assert_eq!(chat(&daemon, id).await?.settled_at, first);
    assert!(chat(&daemon, other).await?.settled_at.is_some());
    Ok(())
}

#[tokio::test]
async fn settling_then_reactivating_offline_sends_only_the_last() -> anyhow::Result<()> {
    let (daemon, dir) = (MemoryDaemon::new(Demo::default()), dir());
    let (controller, frames) = start(&daemon, &dir, None);
    let id = listed(&frames, THREAD).await?;
    settle_away(&daemon, &controller, &frames, &[(id, THREAD)]).await?;
    act(&controller, id, RowAction::Reactivate);
    frames
        .until("active here", |v| {
            row(v, THREAD).is_some_and(|(at, _)| at != ChatSectionKind::Settled)
        })
        .await?;
    daemon.set_reachable(true);
    frames
        .until("sent", |v| {
            online(v) && row(v, THREAD).is_some_and(|(_, row)| row.sync_label.is_none())
        })
        .await?;
    assert_eq!(daemon.rests(), [(id, RestAction::Reactivate)]);
    assert_eq!(chat(&daemon, id).await?.settled_at, None);
    Ok(())
}

#[tokio::test]
async fn two_windows_share_what_waits_and_send_it_once() -> anyhow::Result<()> {
    let (daemon, dir) = (MemoryDaemon::new(Demo::default()), dir());
    let group = WindowGroup::new();
    let (first, first_frames) = start(&daemon, &dir, Some(group.seat(0)));
    let (_second, second_frames) = start(&daemon, &dir, Some(group.seat(1)));
    let id = listed(&first_frames, THREAD).await?;
    listed(&second_frames, THREAD).await?;
    daemon.set_reachable(false);
    second_frames.until("offline", away).await?;
    first_frames.until("offline", away).await?;
    act(&first, id, RowAction::Settle);
    second_frames
        .until("settled in the other window", |v| {
            is_in(v, THREAD, ChatSectionKind::Settled, true)
        })
        .await?;
    daemon.set_reachable(true);
    for frames in [&first_frames, &second_frames] {
        frames
            .until("sent", |v| {
                online(v)
                    && row(v, THREAD).is_none_or(|(at, row)| {
                        at == ChatSectionKind::Settled && row.sync_label.is_none()
                    })
            })
            .await?;
    }
    assert_eq!(daemon.rests(), [(id, RestAction::Settle)]);
    Ok(())
}
