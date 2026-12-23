//! The demo daemon shows every thread state, and its counts and filters agree with its pages.

use ot_app_core::ChatRowState;
use ot_app_core::client::AppClient;
use ot_app_core::driver::Demo;
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::row_state;
use ot_client::domain::{
    ChatBulkAction, ChatListFilter, ChatListView, ChatSort, ChatState, UnixMillis,
};

async fn titles(daemon: &MemoryDaemon, filter: ChatListFilter) -> Vec<String> {
    daemon
        .chat_list(None, Some(200), ChatListView::Active, filter)
        .await
        .expect("page")
        .items
        .into_iter()
        .map(|i| i.chat.title)
        .collect()
}

#[tokio::test]
async fn the_demo_has_a_thread_in_every_state_and_counts_that_match_the_pages() {
    let daemon = MemoryDaemon::new(Demo::default());
    let page = daemon
        .chat_list(
            None,
            Some(500),
            ChatListView::Active,
            ChatListFilter::default(),
        )
        .await
        .expect("page");
    // Settled threads are idle, listed apart from the active ones.
    let settled = daemon
        .chat_list(
            None,
            Some(500),
            ChatListView::Settled,
            ChatListFilter::default(),
        )
        .await
        .expect("settled");
    let states: Vec<_> = page
        .items
        .iter()
        .chain(&settled.items)
        .map(row_state)
        .collect();
    for wanted in [
        ChatRowState::NeedsYou,
        ChatRowState::Working,
        ChatRowState::ToReview,
        ChatRowState::Idle,
    ] {
        assert!(states.contains(&wanted), "{wanted:?} missing from the demo");
    }
    let counts = daemon.chat_counts(None, None, None).await.expect("counts");
    let of =
        |wanted| u32::try_from(states.iter().filter(|s| **s == wanted).count()).expect("small");
    assert_eq!(counts.needs_you, of(ChatRowState::NeedsYou));
    assert_eq!(counts.working, of(ChatRowState::Working));
    assert_eq!(counts.to_review, of(ChatRowState::ToReview));
    assert_eq!(counts.idle, of(ChatRowState::Idle));
    assert_eq!(
        counts.active,
        counts.needs_you + counts.working + counts.to_review + counts.idle
    );
    assert!(counts.archived > 0, "the demo has archived threads");

    // A state filter returns the same threads the counts count.
    let waiting = titles(
        &daemon,
        ChatListFilter {
            state: Some(ChatState::NeedsYou),
            ..ChatListFilter::default()
        },
    )
    .await;
    assert_eq!(
        u32::try_from(waiting.len()).expect("small"),
        counts.needs_you
    );

    // The title filter narrows pages and counts alike.
    let filter = ChatListFilter {
        title: Some("SQLX".to_owned()),
        sort: ChatSort::Title,
        ..ChatListFilter::default()
    };
    let found = titles(&daemon, filter).await;
    assert!(!found.is_empty());
    let narrowed = daemon
        .chat_counts(Some("SQLX".to_owned()), None, None)
        .await
        .expect("counts");
    assert_eq!(u32::try_from(found.len()).expect("small"), narrowed.active);
}

#[tokio::test]
async fn marking_every_file_of_the_demos_to_review_thread_takes_it_out_of_to_review() {
    let daemon = MemoryDaemon::new(Demo::default());
    let to_review = ChatListFilter {
        state: Some(ChatState::ToReview),
        ..ChatListFilter::default()
    };
    let page = daemon
        .chat_list(None, Some(50), ChatListView::Active, to_review.clone())
        .await
        .expect("page");
    let item = page.items.first().expect("a thread to review").clone();
    assert!(item.detail.unreviewed_files > 0);
    let chat_id = item.chat.id;

    let changes = daemon
        .chat_changes(chat_id, None, false)
        .await
        .expect("changes");
    for group in &changes.groups {
        let checkout = group.checkout_id.expect("checkout");
        for file in &group.diff.files {
            assert!(!file.looked_at && !file.fingerprint.is_empty());
            daemon
                .chat_mark_file(
                    chat_id,
                    checkout,
                    file.path.clone(),
                    file.fingerprint.clone(),
                )
                .await
                .expect("mark");
        }
    }
    let after = daemon
        .chat_changes(chat_id, None, false)
        .await
        .expect("changes");
    assert!(
        after
            .groups
            .iter()
            .all(|g| g.diff.files.iter().all(|f| f.looked_at))
    );
    let page = daemon
        .chat_list(None, Some(50), ChatListView::Active, to_review)
        .await
        .expect("page");
    assert!(page.items.is_empty(), "nothing is left to review");

    // A stale fingerprint does not count: unmarking brings it back.
    let group = &changes.groups[0];
    daemon
        .chat_unmark_file(
            chat_id,
            group.checkout_id.expect("checkout"),
            group.diff.files[0].path.clone(),
        )
        .await
        .expect("unmark");
    assert_eq!(
        daemon
            .chat_counts(None, None, None)
            .await
            .expect("counts")
            .to_review,
        1
    );
}

#[tokio::test]
async fn the_demo_snoozes_and_wakes_as_the_daemon_does() {
    let daemon = MemoryDaemon::new(Demo::default());
    let active = daemon
        .chat_list(
            None,
            Some(1),
            ChatListView::Active,
            ChatListFilter::default(),
        )
        .await
        .expect("page");
    let id = active.items[0].chat.id;
    let snoozed = || async {
        daemon
            .chat_list(
                None,
                Some(50),
                ChatListView::Snoozed,
                ChatListFilter::default(),
            )
            .await
            .expect("page")
            .items
            .iter()
            .any(|item| item.chat.id == id)
    };
    let past = Some(UnixMillis(1));
    assert!(daemon.chat_snooze(id, past, None).await.is_err());
    let result = daemon
        .chat_bulk(vec![id], ChatBulkAction::Snooze, None, None, None)
        .await
        .expect("bulk");
    assert_eq!(result.changed.len(), 1);
    assert!(snoozed().await);
    daemon.chat_wake(id, None).await.expect("wake");
    assert!(!snoozed().await);

    // Settling and archiving end a snooze; an archived thread cannot be snoozed.
    daemon.chat_snooze(id, None, None).await.expect("snooze");
    assert!(
        daemon
            .chat_settle(id, None)
            .await
            .expect("settle")
            .snoozed_at
            .is_none()
    );
    daemon.chat_archive(id).await.expect("archive");
    assert!(daemon.chat_snooze(id, None, None).await.is_err());
}
