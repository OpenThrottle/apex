//! Settled chats: a state between active and archived (OT chat-settle plan).

use ot_api::domain::{
    Chat, ChatAccess, ChatId, ChatListView, ChatSettledBy, CheckoutId, NewChat, NewChatTurn,
    Question, SearchSource, TurnStatus, UnixMillis,
};
use ot_store::Store;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn new_chat(title: &str) -> NewChat {
    NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: false,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: vec![CheckoutId::new_v7()],
    }
}

fn turn(chat_id: ChatId, prompt: &str) -> NewChatTurn {
    NewChatTurn {
        chat_id,
        prompt: prompt.to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
        enqueue: true,
        subject: None,
        attachments: Vec::new(),
    }
}

async fn tick() {
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
}

async fn ids(store: &Store, view: ChatListView) -> anyhow::Result<Vec<ChatId>> {
    Ok(store
        .page_chats(None, 50, view)
        .await?
        .items
        .into_iter()
        .map(|chat| chat.id)
        .collect())
}

async fn get(store: &Store, id: ChatId) -> anyhow::Result<Chat> {
    store
        .get_chat(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("chat gone"))
}

#[tokio::test]
async fn a_new_chat_is_active_with_auto_settle_on() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("a")).await?;
    assert_eq!(
        (chat.settled_at, chat.settled_by, chat.auto_settle),
        (None, None, true)
    );
    Ok(())
}

#[tokio::test]
async fn settling_moves_a_chat_between_lists_newest_settled_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let first = store.create_chat(new_chat("first")).await?;
    tick().await;
    let second = store.create_chat(new_chat("second")).await?;
    tick().await;
    let third = store.create_chat(new_chat("third")).await?;

    // Settle the newer chat first, then the oldest: settled order is by settle time.
    store.settle_chat(second.id, ChatSettledBy::User).await?;
    tick().await;
    store.settle_chat(first.id, ChatSettledBy::Idle).await?;

    assert_eq!(ids(&store, ChatListView::Active).await?, vec![third.id]);
    assert_eq!(
        ids(&store, ChatListView::Settled).await?,
        vec![first.id, second.id]
    );
    assert!(ids(&store, ChatListView::Archived).await?.is_empty());
    // The count is the Active tab's: settled chats are still counted.
    assert_eq!(store.count_chats().await?, 3);

    // Paging the settled list keys on settled_at.
    let page = store.page_chats(None, 1, ChatListView::Settled).await?;
    assert_eq!(page.items.len(), 1);
    let next = store
        .page_chats(page.next, 1, ChatListView::Settled)
        .await?;
    assert_eq!(
        next.items.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![second.id]
    );
    assert!(next.next.is_none());

    store.unsettle_chat(first.id).await?;
    let back = get(&store, first.id).await?;
    assert_eq!((back.settled_at, back.settled_by), (None, None));
    assert!(ids(&store, ChatListView::Active).await?.contains(&first.id));
    Ok(())
}

#[tokio::test]
async fn settling_unpins_keeps_the_group_and_never_moves_updated_at() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("c")).await?;
    let group = store.create_chat_group("Later").await?;
    store.set_chat_group(chat.id, Some(group.id)).await?;
    let before = get(&store, chat.id).await?;

    tick().await;
    let settled = store.settle_chat(chat.id, ChatSettledBy::PrMerged).await?;
    assert!(settled.settled_at.is_some());
    assert_eq!(settled.settled_by, Some(ChatSettledBy::PrMerged));
    assert!(!settled.pinned);
    assert_eq!(settled.group_id, Some(group.id));
    assert_eq!(settled.updated_at, before.updated_at);

    // Settling again keeps the first record.
    tick().await;
    let again = store.settle_chat(chat.id, ChatSettledBy::User).await?;
    assert_eq!(
        (again.settled_at, again.settled_by),
        (settled.settled_at, settled.settled_by)
    );

    let off = store.set_chat_auto_settle(chat.id, false).await?;
    assert!(!off.auto_settle);
    assert_eq!(off.updated_at, before.updated_at);
    let unsettled = store.unsettle_chat(chat.id).await?;
    assert_eq!(unsettled.updated_at, before.updated_at);
    assert_eq!(unsettled.group_id, Some(group.id));

    // A pinned chat is unpinned by settling.
    store.pin_chat(chat.id, true).await?;
    assert!(
        !store
            .settle_chat(chat.id, ChatSettledBy::User)
            .await?
            .pinned
    );
    Ok(())
}

#[tokio::test]
async fn a_send_reactivates_a_settled_chat_but_leaves_an_archived_one_archived()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let settled = store.create_chat(new_chat("settled")).await?;
    let archived = store.create_chat(new_chat("archived")).await?;
    store.settle_chat(settled.id, ChatSettledBy::Idle).await?;
    store.archive_chat(archived.id).await?;

    store.send_chat_turn(turn(settled.id, "hi")).await?;
    let read = get(&store, settled.id).await?;
    assert_eq!((read.settled_at, read.settled_by), (None, None));

    // An archived chat takes no turn, whether sent or compacted; a racing archive is caught in
    // the transaction that appends it.
    let err = store
        .send_chat_turn(turn(archived.id, "hi"))
        .await
        .expect_err("refused");
    assert!(
        matches!(
            err,
            ot_store::StoreError::Refused(ot_store::Refusal::ChatArchived { .. })
        ),
        "{err}"
    );
    assert!(store.list_chat_turns(archived.id).await?.is_empty());
    assert!(get(&store, archived.id).await?.archived_at.is_some());
    Ok(())
}

#[tokio::test]
async fn archiving_clears_settled_and_reindexes_the_chat_as_archived() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("Quasar notes")).await?;
    let id = chat.id.to_string();
    store.settle_chat(chat.id, ChatSettledBy::User).await?;
    // Settled chats stay indexed.
    assert!(store.search_text(SearchSource::Chat, &id).await?.is_some());

    let archived = store.archive_chat(chat.id).await?;
    assert!(archived.archived_at.is_some());
    assert_eq!((archived.settled_at, archived.settled_by), (None, None));
    assert_eq!(ids(&store, ChatListView::Archived).await?, vec![chat.id]);
    assert!(ids(&store, ChatListView::Settled).await?.is_empty());
    // The mark is there, and the chat is indexed as archived (OT plan 01a29ab9).
    let marks = store.search_dirty_batch(100).await?;
    assert!(
        marks
            .iter()
            .any(|m| m.source == SearchSource::Chat && m.id == id)
    );
    let text = store.search_text(SearchSource::Chat, &id).await?;
    assert!(text.is_some_and(|text| text.archived));
    assert!(
        store
            .search_entity_ids(SearchSource::Chat)
            .await?
            .contains(&id)
    );

    // Settling an archived chat is refused, not silently undone.
    assert!(
        store
            .settle_chat(chat.id, ChatSettledBy::User)
            .await
            .is_err()
    );

    store.unarchive_chat(chat.id).await?;
    let text = store.search_text(SearchSource::Chat, &id).await?;
    assert!(text.is_some_and(|text| !text.archived));
    Ok(())
}

#[tokio::test]
async fn idle_candidates_are_active_unpinned_quiet_chats_with_auto_settle_on() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let idle = store.create_chat(new_chat("idle")).await?;
    let pinned = store.create_chat(new_chat("pinned")).await?;
    let opted_out = store.create_chat(new_chat("opted out")).await?;
    let settled = store.create_chat(new_chat("settled")).await?;
    let archived = store.create_chat(new_chat("archived")).await?;
    let running = store.create_chat(new_chat("running")).await?;
    let deleted = store.create_chat(new_chat("deleted")).await?;
    store.pin_chat(pinned.id, true).await?;
    store.set_chat_auto_settle(opted_out.id, false).await?;
    store.settle_chat(settled.id, ChatSettledBy::User).await?;
    store.archive_chat(archived.id).await?;
    store.delete_chat(deleted.id).await?;
    let t = store.send_chat_turn(turn(running.id, "go")).await?;
    store.start_chat_turn(t.id).await?;

    let future = UnixMillis(UnixMillis::now().0 + 60_000);
    assert_eq!(
        store.idle_settle_candidates(future, 100).await?,
        vec![idle.id]
    );
    // Nothing is older than a cutoff in the past.
    assert!(
        store
            .idle_settle_candidates(UnixMillis(chat_floor(&idle)), 100)
            .await?
            .is_empty()
    );
    Ok(())
}

fn chat_floor(chat: &Chat) -> i64 {
    chat.created_at.0 - 1
}

#[tokio::test]
async fn pr_candidates_are_active_auto_settle_chats_with_a_pull_request() -> anyhow::Result<()> {
    use ot_api::domain::{CheckoutKind, NewCheckout, NewRepository};
    let (_dir, store) = store().await?;
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("https://github.com/acme/app".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/w/app".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let mk = async |title: &str| -> anyhow::Result<ChatId> {
        let mut chat = new_chat(title);
        chat.targets = vec![checkout.id];
        let chat = store.create_chat(chat).await?;
        store
            .upsert_chat_pull_request(
                chat.id,
                repository.id,
                "https://github.com/acme/app/pull/1",
                Some(1),
            )
            .await?;
        Ok(chat.id)
    };
    let with_pr = mk("pr").await?;
    let opted_out = mk("opted out").await?;
    let settled = mk("settled").await?;
    let archived = mk("archived").await?;
    let no_pr = store.create_chat(new_chat("no pr")).await?;
    store.set_chat_auto_settle(opted_out, false).await?;
    store.settle_chat(settled, ChatSettledBy::User).await?;
    store.archive_chat(archived).await?;

    let found = store.pr_settle_candidates(100).await?;
    assert_eq!(
        found.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![with_pr]
    );
    assert_eq!(found[0].pull_requests.len(), 1);
    assert!(!found.iter().any(|c| c.id == no_pr.id));
    Ok(())
}

/// A settled chat with a `RUNNING` turn.
async fn settled_running(store: &Store) -> anyhow::Result<(ChatId, ot_api::domain::ChatTurnId)> {
    let chat = store.create_chat(new_chat("running")).await?;
    let turn = store.send_chat_turn(turn(chat.id, "go")).await?;
    store.start_chat_turn(turn.id).await?;
    store.settle_chat(chat.id, ChatSettledBy::User).await?;
    Ok((chat.id, turn.id))
}

#[tokio::test]
async fn a_plain_finish_leaves_a_settled_chat_settled() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = settled_running(&store).await?;
    store
        .finish_chat_turn(turn, TurnStatus::Completed, Some("done"), None)
        .await?;
    assert!(get(&store, chat).await?.settled_at.is_some());
    Ok(())
}

#[tokio::test]
async fn a_failed_turn_reactivates_a_settled_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = settled_running(&store).await?;
    store
        .finish_chat_turn(turn, TurnStatus::Failed, Some("boom"), None)
        .await?;
    let read = get(&store, chat).await?;
    assert_eq!((read.settled_at, read.settled_by), (None, None));
    Ok(())
}

#[tokio::test]
async fn a_question_or_permission_prompt_reactivates_a_settled_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = settled_running(&store).await?;
    let question = Question {
        question: "Which?".to_owned(),
        header: None,
        options: Vec::new(),
        multi_select: false,
    };
    store
        .record_question(turn, "q1", &[question], &serde_json::json!({}))
        .await?;
    assert!(get(&store, chat).await?.settled_at.is_none());

    let (chat, turn) = settled_running(&store).await?;
    store
        .record_permission_request(turn, "r1", "Bash", &serde_json::json!({}), None, None)
        .await?;
    assert!(get(&store, chat).await?.settled_at.is_none());
    Ok(())
}

#[tokio::test]
async fn pinning_or_grouping_a_settled_chat_reactivates_it_without_moving_updated_at()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let pinned = store.create_chat(new_chat("pin me")).await?;
    let grouped = store.create_chat(new_chat("group me")).await?;
    let group = store.create_chat_group("Work").await?;
    for chat in [&pinned, &grouped] {
        store.settle_chat(chat.id, ChatSettledBy::User).await?;
    }
    store.pin_chat(pinned.id, true).await?;
    store.set_chat_group(grouped.id, Some(group.id)).await?;
    for (chat, is_pinned) in [(&pinned, true), (&grouped, false)] {
        let read = get(&store, chat.id).await?;
        assert_eq!((read.settled_at, read.settled_by), (None, None));
        assert_eq!(read.pinned, is_pinned);
        assert_eq!(read.updated_at, chat.updated_at);
    }
    // Unpinning an active chat or leaving a group touches nothing else; a settled chat moved out
    // of its group stays settled.
    let parked = store.create_chat(new_chat("parked")).await?;
    store.settle_chat(parked.id, ChatSettledBy::User).await?;
    store.set_chat_group(parked.id, None).await?;
    store.pin_chat(parked.id, false).await?;
    assert!(get(&store, parked.id).await?.settled_at.is_some());
    Ok(())
}

#[tokio::test]
async fn settling_a_deleted_chat_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("gone")).await?;
    store.delete_chat(chat.id).await?;
    let err = store
        .settle_chat(chat.id, ChatSettledBy::User)
        .await
        .expect_err("refused");
    assert!(matches!(err, ot_store::StoreError::NotFound(_)), "{err}");
    Ok(())
}

#[tokio::test]
async fn the_sweeps_settle_rechecks_what_the_candidate_query_saw() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let cutoff = UnixMillis(UnixMillis::now().0 + 1_000_000);
    let idle = |store: &Store, id| {
        let store = store.clone();
        async move {
            store
                .auto_settle_chat(id, ChatSettledBy::Idle, Some(cutoff))
                .await
        }
    };

    // Pinned after the candidate query.
    let pinned = store.create_chat(new_chat("pinned")).await?;
    store.pin_chat(pinned.id, true).await?;
    assert!(idle(&store, pinned.id).await?.is_none());
    // Opted out.
    let opted_out = store.create_chat(new_chat("opted out")).await?;
    store.set_chat_auto_settle(opted_out.id, false).await?;
    assert!(idle(&store, opted_out.id).await?.is_none());
    // Sent to (the send reactivated nothing here, but a turn is now in flight).
    let busy = store.create_chat(new_chat("busy")).await?;
    store.send_chat_turn(turn(busy.id, "go")).await?;
    assert!(idle(&store, busy.id).await?.is_none());
    // Archived, deleted, already settled.
    let archived = store.create_chat(new_chat("archived")).await?;
    store.archive_chat(archived.id).await?;
    assert!(idle(&store, archived.id).await?.is_none());
    let deleted = store.create_chat(new_chat("deleted")).await?;
    store.delete_chat(deleted.id).await?;
    assert!(idle(&store, deleted.id).await?.is_none());
    let settled = store.create_chat(new_chat("settled")).await?;
    store.settle_chat(settled.id, ChatSettledBy::User).await?;
    assert!(idle(&store, settled.id).await?.is_none());
    assert_eq!(
        get(&store, settled.id).await?.settled_by,
        Some(ChatSettledBy::User)
    );
    // Not idle long enough: touched after the cutoff.
    let fresh = store.create_chat(new_chat("fresh")).await?;
    assert!(
        store
            .auto_settle_chat(fresh.id, ChatSettledBy::Idle, Some(UnixMillis(0)))
            .await?
            .is_none()
    );

    // A quiet, active chat settles, and updated_at stays.
    let quiet = store.create_chat(new_chat("quiet")).await?;
    let settled = idle(&store, quiet.id).await?.expect("settled");
    assert_eq!(settled.settled_by, Some(ChatSettledBy::Idle));
    assert_eq!(settled.updated_at, quiet.updated_at);
    // Settling again is a skip, not a rewrite.
    assert!(idle(&store, quiet.id).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn a_reactivated_chat_waits_out_a_fresh_idle_period_and_its_old_pull_request()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("back")).await?;
    let day = 24 * 60 * 60 * 1000;
    let base = UnixMillis::now().0;
    // Idle for a week: the cutoff is a week after it was last touched.
    let first_cutoff = UnixMillis(base + 1);
    store
        .auto_settle_chat(chat.id, ChatSettledBy::Idle, Some(first_cutoff))
        .await?
        .expect("settled");
    tick().await;
    store.unsettle_chat(chat.id).await?;
    let back = get(&store, chat.id).await?;
    assert_eq!(back.updated_at, chat.updated_at, "updated_at never moves");
    // The same cutoff that settled it before no longer does: it was brought back after.
    assert!(
        store
            .auto_settle_chat(chat.id, ChatSettledBy::Idle, Some(first_cutoff))
            .await?
            .is_none()
    );
    assert!(
        store
            .idle_settle_candidates(first_cutoff, 10)
            .await?
            .is_empty()
    );
    // A later cutoff (a week past the reactivation) settles it.
    let later = UnixMillis(UnixMillis::now().0 + 7 * day);
    assert_eq!(store.idle_settle_candidates(later, 10).await?, [chat.id]);
    assert!(
        store
            .auto_settle_chat(chat.id, ChatSettledBy::Idle, Some(later))
            .await?
            .is_some()
    );
    Ok(())
}
