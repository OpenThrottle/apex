//! Snoozed chats over RPC, and the wake timer as the running daemon runs it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jsonrpsee::core::RpcResult;
use ot_api::domain::{Chat, ChatAccess, ChatBulkAction, ChatId, ChatListView, NewChat, UnixMillis};
use ot_api::{OtApiServer as _, codes};
use ot_service::{Config, ManualClock, Service};
use ot_store::ChatStreamItem;
use tokio::sync::watch;

const HOUR: i64 = 60 * 60 * 1000;

/// A service on `dir`'s database whose clock reads `at`.
async fn open(dir: &Path, at: UnixMillis) -> anyhow::Result<(Service, Arc<ManualClock>)> {
    let clock = Arc::new(ManualClock::new(at));
    let config = Config {
        model_dir: dir.join("no-model"),
        clock: clock.clone(),
        run_scheduler: false,
        ..Config::default()
    };
    Ok((Service::open(&dir.join("otd.db"), config).await?, clock))
}

async fn chat(service: &Service) -> anyhow::Result<ChatId> {
    Ok(service
        .store()
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?
        .id)
}

async fn listed(service: &Service, view: ChatListView) -> anyhow::Result<Vec<ChatId>> {
    let page = service
        .chat_list(None, None, Some(view), None, None, None, None, None)
        .await?;
    Ok(page.items.iter().map(|item| item.chat.id).collect())
}

fn in_ms(ms: i64) -> UnixMillis {
    UnixMillis(UnixMillis::now().0 + ms)
}

fn code<T>(result: &RpcResult<T>) -> Option<i32> {
    result.as_ref().err().map(|err| err.code())
}

/// The next list event that says `id` is awake.
async fn woken(
    changes: &mut tokio::sync::broadcast::Receiver<ChatStreamItem>,
    id: ChatId,
) -> anyhow::Result<Chat> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let ChatStreamItem::ListChanged(item) = changes.recv().await?
                && item.chat.id == id
                && item.chat.snoozed_at.is_none()
            {
                return Ok(item.chat);
            }
        }
    })
    .await?
}

#[tokio::test]
async fn snooze_and_wake_move_a_chat_between_the_lists() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (service, _) = open(dir.path(), UnixMillis::now()).await?;
    let id = chat(&service).await?;
    let until = in_ms(HOUR);

    let snoozed = service.chat_snooze(id, Some(until), None).await?;
    assert_eq!(snoozed.snoozed_until, Some(until));
    assert_eq!(listed(&service, ChatListView::Snoozed).await?, [id]);
    assert!(listed(&service, ChatListView::Active).await?.is_empty());
    // Again with no time: indefinite.
    let indefinite = service.chat_snooze(id, None, None).await?;
    assert!(indefinite.snoozed_at.is_some() && indefinite.snoozed_until.is_none());

    let awake = service.chat_wake(id, None).await?;
    assert!(awake.snoozed_at.is_none());
    assert_eq!(listed(&service, ChatListView::Active).await?, [id]);

    let past = service.chat_snooze(id, Some(in_ms(-HOUR)), None).await;
    assert_eq!(code(&past), Some(codes::INVALID), "{past:?}");
    service.chat_archive(id, None).await?;
    let archived = service.chat_snooze(id, None, None).await;
    assert_eq!(code(&archived), Some(codes::INVALID), "{archived:?}");
    Ok(())
}

#[tokio::test]
async fn bulk_snoozes_several_chats_and_names_the_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (service, _) = open(dir.path(), UnixMillis::now()).await?;
    let a = chat(&service).await?;
    let b = chat(&service).await?;
    let archived = chat(&service).await?;
    service.chat_archive(archived, None).await?;
    let until = in_ms(HOUR);

    let result = service
        .chat_bulk(
            vec![a, archived, b],
            ChatBulkAction::Snooze,
            None,
            Some(until),
            None,
        )
        .await?;
    let changed: Vec<_> = result
        .changed
        .iter()
        .map(|c| (c.id, c.snoozed_until))
        .collect();
    assert_eq!(changed, [(a, Some(until)), (b, Some(until))]);
    assert_eq!(result.failed.len(), 1);
    assert_eq!(result.failed[0].id, archived);
    assert!(result.failed[0].message.contains("archived"));

    let result = service
        .chat_bulk(vec![a, b], ChatBulkAction::Wake, None, None, None)
        .await?;
    assert_eq!(result.changed.len(), 2);
    assert!(listed(&service, ChatListView::Snoozed).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn bulk_unsettles_several_chats() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (service, _) = open(dir.path(), UnixMillis::now()).await?;
    let a = chat(&service).await?;
    let b = chat(&service).await?;
    let settle = ChatBulkAction::Settle;
    service
        .chat_bulk(vec![a, b], settle, None, None, None)
        .await?;
    assert_eq!(listed(&service, ChatListView::Settled).await?.len(), 2);

    let result = service
        .chat_bulk(vec![a, b], ChatBulkAction::Unsettle, None, None, None)
        .await?;
    assert!(result.failed.is_empty());
    assert!(result.changed.iter().all(|c| c.settled_at.is_none()));
    assert!(listed(&service, ChatListView::Settled).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_chat_due_while_the_daemon_was_stopped_wakes_at_startup() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let until = in_ms(HOUR);
    let (before, _) = open(dir.path(), UnixMillis::now()).await?;
    let id = chat(&before).await?;
    before.chat_snooze(id, Some(until), None).await?;
    drop(before);

    // The next start is after the wake time. Nobody asks for anything: the event just comes.
    let started = UnixMillis(until.0 + HOUR);
    let (service, _) = open(dir.path(), started).await?;
    let mut changes = service.store().subscribe_chat_list();
    let (stop, shutdown) = watch::channel(false);
    let worker = service.spawn_worker(shutdown).await?;
    let chat = woken(&mut changes, id).await?;
    assert_eq!(chat.woke_at, Some(started));
    assert!(chat.unread);
    stop.send(true)?;
    worker.await?;
    Ok(())
}

#[tokio::test]
async fn an_earlier_wake_time_is_honoured_at_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (service, clock) = open(dir.path(), UnixMillis::now()).await?;
    let first = chat(&service).await?;
    let id = chat(&service).await?;
    service.chat_snooze(first, Some(in_ms(HOUR)), None).await?;
    service.chat_snooze(id, Some(in_ms(5 * HOUR)), None).await?;
    let mut changes = service.store().subscribe_chat_list();
    let (stop, shutdown) = watch::channel(false);
    let worker = service.spawn_worker(shutdown).await?;
    // Waking `first` shows the timer's startup pass is over: from here it sleeps a whole minute.
    clock.set(in_ms(2 * HOUR));
    service.chat_snooze(id, Some(in_ms(4 * HOUR)), None).await?;
    woken(&mut changes, first).await?;
    assert!(listed(&service, ChatListView::Snoozed).await?.contains(&id));

    // Earlier than the clock already reads, so only the nudge can wake it within the timeout.
    service.chat_snooze(id, Some(in_ms(HOUR)), None).await?;
    woken(&mut changes, id).await?;
    stop.send(true)?;
    worker.await?;
    Ok(())
}

#[tokio::test]
async fn if_not_active_since_refuses_a_chat_that_moved_on_by_name() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (service, _) = open(dir.path(), UnixMillis::now()).await?;
    let (earlier, later) = (Some(in_ms(-HOUR)), Some(in_ms(HOUR)));
    let id = chat(&service).await?;
    // The chat's own start is later than an hour ago.
    for refused in [
        service.chat_settle(id, earlier).await,
        service.chat_snooze(id, None, earlier).await,
    ] {
        assert_eq!(
            code(&refused),
            Some(codes::CHAT_ACTIVE_SINCE),
            "{refused:?}"
        );
    }
    assert_eq!(listed(&service, ChatListView::Active).await?, [id]);

    assert!(service.chat_settle(id, later).await?.settled_at.is_some());
    let refused = service.chat_unsettle(id, earlier).await;
    assert_eq!(
        code(&refused),
        Some(codes::CHAT_ACTIVE_SINCE),
        "{refused:?}"
    );
    assert!(service.chat_unsettle(id, later).await?.settled_at.is_none());
    service.chat_snooze(id, None, later).await?;
    let refused = service.chat_wake(id, earlier).await;
    assert_eq!(
        code(&refused),
        Some(codes::CHAT_ACTIVE_SINCE),
        "{refused:?}"
    );
    assert!(service.chat_wake(id, later).await?.snoozed_at.is_none());

    service.chat_archive(id, None).await?;
    let archived = service.chat_settle(id, later).await;
    assert_eq!(code(&archived), Some(codes::INVALID), "{archived:?}");
    service.chat_delete(id).await?;
    service.chat_unarchive(id).await?;
    let deleted = service.chat_wake(id, later).await;
    assert_eq!(code(&deleted), Some(codes::NOT_FOUND), "{deleted:?}");
    Ok(())
}
