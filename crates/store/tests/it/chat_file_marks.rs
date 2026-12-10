//! "Looked at" marks and the To review state they feed (migration 0064): a mark lives while the
//! file's fingerprint holds, a changed file is not looked at again, and a thread whose latest turn
//! finished with unmarked files is `to_review`.

use ot_api::domain::{
    Chat, ChatAccess, ChatListView, ChatSort, ChatState, CheckoutId, CheckoutKind, NewChat,
    NewChatTurn, NewCheckout, NewRepository, TurnStatus,
};
use ot_store::{ChatPageQuery, Store};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn checkout(store: &Store) -> anyhow::Result<CheckoutId> {
    let repository = store
        .register_repository(NewRepository {
            name: "apex".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    Ok(store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/w/apex".to_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id)
}

/// A chat whose one turn ended as `status`.
async fn ended(store: &Store, checkout: CheckoutId, status: TurnStatus) -> anyhow::Result<Chat> {
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![checkout],
        })
        .await?;
    let turn = store
        .append_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    let turn = store.start_chat_turn(turn.id).await?;
    store
        .finish_chat_turn(turn.id, status, Some("done"), None)
        .await?;
    Ok(chat)
}

async fn to_review(store: &Store) -> anyhow::Result<usize> {
    Ok(store
        .query_chats(ChatPageQuery {
            limit: 50,
            view: ChatListView::Active,
            state: Some(ChatState::ToReview),
            sort: ChatSort::Title,
            ..ChatPageQuery::default()
        })
        .await?
        .items
        .len())
}

fn files(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(p, f)| ((*p).to_owned(), (*f).to_owned()))
        .collect()
}

async fn unreviewed(store: &Store, chat: &Chat) -> anyhow::Result<u32> {
    let items = store.chat_items(vec![chat.clone()]).await?;
    Ok(items[0].detail.unreviewed_files)
}

#[tokio::test]
async fn a_mark_holds_until_the_file_changes_and_unmarking_clears_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let checkout = checkout(&store).await?;
    let chat = ended(&store, checkout, TurnStatus::Completed).await?;
    let snapshot = files(&[("a.rs", "v1"), ("b.rs", "v1")]);
    store
        .replace_chat_review_files(chat.id, checkout, &snapshot)
        .await?;
    assert_eq!(unreviewed(&store, &chat).await?, 2);
    assert_eq!(to_review(&store).await?, 1);

    // Mark both: nothing left to review.
    store
        .mark_chat_file(chat.id, checkout, "a.rs", "v1")
        .await?;
    store
        .mark_chat_file(chat.id, checkout, "b.rs", "v1")
        .await?;
    assert_eq!(unreviewed(&store, &chat).await?, 0);
    assert_eq!(to_review(&store).await?, 0);

    // a.rs changes again: its mark is stale, so it is not looked at and the thread is to review.
    store
        .replace_chat_review_files(chat.id, checkout, &files(&[("a.rs", "v2"), ("b.rs", "v1")]))
        .await?;
    assert_eq!(unreviewed(&store, &chat).await?, 1);
    assert_eq!(to_review(&store).await?, 1);
    // The stale mark is still stored (and is replaced by marking the new version).
    assert_eq!(store.chat_file_marks(chat.id).await?.len(), 2);
    store
        .mark_chat_file(chat.id, checkout, "a.rs", "v2")
        .await?;
    assert_eq!(to_review(&store).await?, 0);

    // Unmark: looked at no more.
    store.unmark_chat_file(chat.id, checkout, "b.rs").await?;
    assert_eq!(unreviewed(&store, &chat).await?, 1);
    // Unmarking a file with no mark changes nothing.
    store.unmark_chat_file(chat.id, checkout, "b.rs").await?;
    assert_eq!(unreviewed(&store, &chat).await?, 1);

    // A file that leaves the diff loses its mark.
    store
        .replace_chat_review_files(chat.id, checkout, &files(&[("b.rs", "v1")]))
        .await?;
    assert!(
        !store
            .chat_file_marks(chat.id)
            .await?
            .contains_key(&(checkout, "a.rs".to_owned()))
    );
    Ok(())
}

#[tokio::test]
async fn to_review_needs_a_finished_turn_an_unsettled_chat_and_changed_files() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let checkout = checkout(&store).await?;
    let snapshot = files(&[("a.rs", "v1")]);

    let failed = ended(&store, checkout, TurnStatus::Failed).await?;
    store.set_chat_unread(failed.id, false).await?;
    let settled = ended(&store, checkout, TurnStatus::Completed).await?;
    store
        .settle_chat(settled.id, ot_api::domain::ChatSettledBy::User)
        .await?;
    let clean = ended(&store, checkout, TurnStatus::Completed).await?;
    let dirty = ended(&store, checkout, TurnStatus::Completed).await?;
    for chat in [&failed, &settled, &dirty] {
        store
            .replace_chat_review_files(chat.id, checkout, &snapshot)
            .await?;
    }
    store
        .replace_chat_review_files(clean.id, checkout, &[])
        .await?;

    // Only the finished, unsettled chat with files qualifies; the counts and the tab agree.
    assert_eq!(to_review(&store).await?, 1);
    let counts = store.count_chat_states(None, None, None).await?;
    assert_eq!(counts.to_review, 1);
    assert_eq!(counts.idle, 3);
    assert_eq!(counts.active, 4);
    Ok(())
}
