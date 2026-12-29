//! Chat tables against a real SQLite file.

use ot_api::domain::{
    Chat, ChatAccess, ChatId, ChatListView, CheckoutId, CheckoutKind, NewChat, NewChatTurn,
    NewCheckout, NewPlan, NewRepository, PlanId, TurnEdit, TurnStatus,
};
use ot_store::{CHAT_TURN_JOB, Store, StoreError};
use serde_json::json;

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
        model: Some("sonnet".to_owned()),
        effort: None,
        access: ChatAccess::Supervised,
        targets: vec![CheckoutId::new_v7()],
    }
}

fn turn(chat_id: ChatId, prompt: &str, enqueue: bool) -> NewChatTurn {
    NewChatTurn {
        chat_id,
        prompt: prompt.to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
        enqueue,
        subject: None,
        attachments: Vec::new(),
    }
}

async fn tick() {
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
}

#[tokio::test]
async fn chats_round_trip() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let new = new_chat("hello");
    let chat = store.create_chat(new.clone()).await?;
    assert_eq!(chat.targets, new.targets);
    assert!(!chat.pinned && chat.deleted_at.is_none() && !chat.title_set_by_user);
    assert_eq!(store.get_chat(chat.id).await?, Some(chat));
    Ok(())
}

#[tokio::test]
async fn paging_is_pinned_first_then_newest_with_a_stable_cursor() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut ids = Vec::new();
    for n in 0..5 {
        ids.push(store.create_chat(new_chat(&format!("chat {n}"))).await?.id);
        tick().await;
    }
    // Pin the oldest: it leads; the rest follow newest first.
    store.pin_chat(ids[0], true).await?;
    // Deleted chats are left out.
    store.delete_chat(ids[2]).await?;

    let first = store.page_chats(None, 2, ChatListView::Active).await?;
    let first_ids: Vec<_> = first.items.iter().map(|c| c.id).collect();
    assert_eq!(first_ids, vec![ids[0], ids[4]]);
    let second = store
        .page_chats(first.next.clone(), 2, ChatListView::Active)
        .await?;
    let second_ids: Vec<_> = second.items.iter().map(|c| c.id).collect();
    assert_eq!(second_ids, vec![ids[3], ids[1]]);
    assert!(second.next.is_none());

    // Exactly a page long has no next page.
    let exact = store.page_chats(None, 4, ChatListView::Active).await?;
    assert_eq!(exact.items.len(), 4);
    assert!(exact.next.is_none());

    // A chat that runs a turn between page loads moves to the top of the unpinned chats: the
    // pages after the cursor neither repeat it nor shift, and a fresh first page leads with it.
    let moved = store
        .page_chats(first.next.clone(), 1, ChatListView::Active)
        .await?;
    assert_eq!(moved.items[0].id, ids[3]);
    tick().await;
    let t = store.append_turn(turn(ids[1], "go", true)).await?;
    store.start_chat_turn(t.id).await?;
    assert!(
        store
            .page_chats(moved.next, 5, ChatListView::Active)
            .await?
            .items
            .is_empty()
    );
    let fresh = store.page_chats(None, 2, ChatListView::Active).await?;
    assert_eq!(
        fresh.items.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![ids[0], ids[1]]
    );
    Ok(())
}

#[tokio::test]
async fn soft_delete_and_restore_round_trip() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("keep")).await?;

    let deleted = store.delete_chat(chat.id).await?;
    assert!(deleted.deleted_at.is_some());
    assert!(
        store
            .page_chats(None, 10, ChatListView::Active)
            .await?
            .items
            .is_empty()
    );
    assert!(store.get_chat(chat.id).await?.is_some());

    let restored = store.restore_chat(chat.id).await?;
    assert_eq!(restored, chat);
    assert_eq!(
        store
            .page_chats(None, 10, ChatListView::Active)
            .await?
            .items,
        vec![chat]
    );

    assert!(matches!(
        store.delete_chat(ChatId::new_v7()).await,
        Err(StoreError::NotFound("chat"))
    ));
    Ok(())
}

#[tokio::test]
async fn pin_rename_and_delete_leave_updated_at_alone() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("first prompt")).await?;
    tick().await;

    let pinned = store.pin_chat(chat.id, true).await?;
    let renamed = store.rename_chat(chat.id, "mine").await?;
    let derived = store.set_derived_title(chat.id, "ignored").await?;
    let deleted = store.delete_chat(chat.id).await?;
    store.restore_chat(chat.id).await?;

    assert!(pinned.pinned);
    assert!(renamed.title_set_by_user);
    assert_eq!(derived.title, "mine");
    assert_eq!(deleted.updated_at, chat.updated_at);
    let now: Chat = store.get_chat(chat.id).await?.expect("exists");
    assert_eq!(now.updated_at, chat.updated_at);
    assert_eq!(now.created_at, chat.created_at);
    Ok(())
}

#[tokio::test]
async fn a_turn_starting_or_ending_moves_updated_at() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("c")).await?;
    tick().await;

    let queued = store.append_turn(turn(chat.id, "a", true)).await?;
    assert_eq!(queued.status, TurnStatus::Queued);
    let job = queued.job_id.expect("job written");
    let kind: String = sqlx_kind(&store, job.to_string()).await?;
    assert_eq!(kind, CHAT_TURN_JOB);
    let unchanged = store.get_chat(chat.id).await?.expect("exists");
    assert_eq!(unchanged.updated_at, chat.updated_at);

    let running = store.start_chat_turn(queued.id).await?;
    assert_eq!(running.status, TurnStatus::Running);
    let started = store.get_chat(chat.id).await?.expect("exists").updated_at;
    assert!(started > chat.updated_at);
    assert!(matches!(
        store.start_chat_turn(queued.id).await,
        Err(StoreError::Invalid(_))
    ));

    tick().await;
    let done = store
        .finish_chat_turn(queued.id, TurnStatus::Completed, Some("ok"), Some(0.25))
        .await?;
    assert_eq!(done.cost_usd, Some(0.25));
    assert!(done.finished_at.is_some());
    assert!(store.get_chat(chat.id).await?.expect("exists").updated_at > started);
    assert!(matches!(
        store
            .finish_chat_turn(queued.id, TurnStatus::Failed, None, None)
            .await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

async fn sqlx_kind(store: &Store, id: String) -> anyhow::Result<String> {
    let kind: (String,) = sqlx::query_as("SELECT kind FROM jobs WHERE id = ?1")
        .bind(id)
        .fetch_one(store.pool())
        .await?;
    Ok(kind.0)
}

#[tokio::test]
async fn queued_turns_come_out_in_fifo_order_and_can_be_edited_or_removed() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("c")).await?;
    let running = store.append_turn(turn(chat.id, "one", true)).await?;
    store.start_chat_turn(running.id).await?;
    let two = store.append_turn(turn(chat.id, "two", false)).await?;
    let three = store.append_turn(turn(chat.id, "three", false)).await?;
    let four = store.append_turn(turn(chat.id, "four", false)).await?;
    assert_eq!([running.seq, two.seq, three.seq, four.seq], [1, 2, 3, 4]);
    assert!(two.job_id.is_none());
    assert_eq!(
        store.active_chat_turn(chat.id).await?.map(|t| t.id),
        Some(running.id)
    );

    assert_eq!(
        store.next_queued_turn(chat.id).await?.map(|t| t.id),
        Some(two.id)
    );
    let edited = store
        .edit_queued_turn(
            two.id,
            TurnEdit {
                prompt: Some("two, revised".to_owned()),
                access: Some(ChatAccess::FullAccess),
                ..TurnEdit::default()
            },
        )
        .await?;
    assert_eq!(edited.prompt, "two, revised");
    assert_eq!(edited.access, ChatAccess::FullAccess);
    assert_eq!(edited.seq, 2);

    store.remove_queued_turn(two.id).await?;
    assert_eq!(
        store.next_queued_turn(chat.id).await?.map(|t| t.id),
        Some(three.id)
    );
    // Seq is never reused by a later turn.
    let five = store.append_turn(turn(chat.id, "five", false)).await?;
    assert_eq!(five.seq, 5);

    // Starting the next one gives it a job; only then is it active.
    store
        .finish_chat_turn(running.id, TurnStatus::Completed, None, None)
        .await?;
    let next = store.enqueue_turn_job(three.id).await?;
    assert!(next.job_id.is_some());
    assert!(matches!(
        store.enqueue_turn_job(three.id).await,
        Err(StoreError::Invalid(_))
    ));
    store.start_chat_turn(three.id).await?;
    assert!(matches!(
        store.edit_queued_turn(three.id, TurnEdit::default()).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.remove_queued_turn(three.id).await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(
        store.next_queued_turn(chat.id).await?.map(|t| t.id),
        Some(four.id)
    );
    assert_eq!(store.list_chat_turns(chat.id).await?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn events_come_back_after_a_cursor() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("c")).await?;
    let other = store.create_chat(new_chat("d")).await?;
    let t = store.append_turn(turn(chat.id, "a", true)).await?;

    let e1 = store
        .append_chat_event(chat.id, Some(t.id), "text", &json!({"text": "hi"}))
        .await?;
    store
        .append_chat_event(other.id, None, "text", &json!({}))
        .await?;
    let e2 = store
        .append_chat_event(chat.id, None, "queueChanged", &json!({"n": 1}))
        .await?;
    let e3 = store
        .append_chat_event(chat.id, Some(t.id), "finished", &json!({}))
        .await?;
    assert!(e1.id < e2.id && e2.id < e3.id);
    assert_eq!(e1.payload, json!({"text": "hi"}));

    let all = store.chat_events_after(chat.id, 0, 100).await?;
    // The append wrote the turn's own turnAdded first.
    assert_eq!(all[0].kind, "turnAdded");
    assert_eq!(
        all.iter().skip(1).map(|e| e.id).collect::<Vec<_>>(),
        [e1.id, e2.id, e3.id]
    );
    let after = store.chat_events_after(chat.id, e1.id, 100).await?;
    assert_eq!(
        after.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["queueChanged", "finished"]
    );
    let limited = store.chat_events_after(chat.id, 0, 1).await?;
    assert_eq!(limited.len(), 1);
    assert!(
        store
            .chat_events_after(chat.id, e3.id, 100)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn turn_changes_write_their_event_in_causal_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("t")).await?;
    let sent = store.send_chat_turn(turn(chat.id, "one", false)).await?;
    let queued = store.send_chat_turn(turn(chat.id, "two", false)).await?;
    let edited = store
        .edit_queued_turn(
            queued.id,
            TurnEdit {
                prompt: Some("three".to_owned()),
                ..Default::default()
            },
        )
        .await?;
    store.remove_queued_turn(queued.id).await?;
    let started = store.start_chat_turn(sent.id).await?;

    let events = store.chat_events_after(chat.id, 0, 100).await?;
    let kinds: Vec<_> = events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "turnAdded",
            "turnAdded",
            "turnUpdated",
            "turnRemoved",
            "turnUpdated"
        ]
    );
    assert!(events.windows(2).all(|w| w[0].id < w[1].id));
    assert_eq!(events[0].payload, json!({ "turn": sent }));
    assert_eq!(events[2].payload, json!({ "turn": edited }));
    assert_eq!(events[3].payload, json!({ "turnId": queued.id }));
    assert_eq!(events[4].payload, json!({ "turn": started }));
    Ok(())
}

#[tokio::test]
async fn a_chat_remembers_its_pull_request_and_a_fork_copies_it() -> anyhow::Result<()> {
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
    let chat = store
        .create_chat(NewChat {
            targets: vec![checkout.id],
            ..new_chat("ship it")
        })
        .await?;
    assert!(chat.pull_requests.is_empty());

    let first = "https://github.com/acme/app/pull/1";
    let set = store.set_chat_pr_url(chat.id, first).await?;
    assert_eq!(set.first_pull_request_url(), Some(first));
    assert_eq!(set.updated_at, chat.updated_at);

    // Latest wins.
    let second = "https://github.com/acme/app/pull/2";
    store.set_chat_pr_url(chat.id, second).await?;
    let read = store
        .get_chat(chat.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(read.first_pull_request_url(), Some(second));

    store.set_chat_resume_session(chat.id, "session-1").await?;
    let fork = store.fork_chat(chat.id).await?;
    assert_eq!(fork.first_pull_request_url(), Some(second));

    assert!(matches!(
        store.set_chat_pr_url(ChatId::new_v7(), first).await.err(),
        Some(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_child_chat_names_its_parent_and_is_listed_with_its_state() -> anyhow::Result<()> {
    use ot_api::domain::ChildState;

    let (_dir, store) = store().await?;
    let parent = store.create_chat(new_chat("parent")).await?;
    assert!(store.child_chats(parent.id).await?.is_empty());

    let first = store
        .create_child_chat(new_chat("first"), parent.id)
        .await?;
    tick().await;
    let second = store
        .create_child_chat(new_chat("second"), parent.id)
        .await?;
    assert_eq!(first.parent_chat_id, Some(parent.id));
    assert_eq!(parent.parent_chat_id, None);

    let children = store.child_chats(parent.id).await?;
    let ids: Vec<ChatId> = children.iter().map(|c| c.item.chat.id).collect();
    assert_eq!(ids, vec![first.id, second.id]);
    assert!(children.iter().all(|c| c.state == ChildState::Idle));

    // A running turn makes the child Running; a finished one, Done with its outcome.
    let t = store.send_chat_turn(turn(first.id, "go", false)).await?;
    let children = store.child_chats(parent.id).await?;
    assert_eq!(children[0].state, ChildState::Running);
    store.start_chat_turn(t.id).await?;
    store
        .finish_chat_turn(t.id, TurnStatus::Failed, Some("boom"), None)
        .await?;
    let children = store.child_chats(parent.id).await?;
    assert_eq!(children[0].state, ChildState::Failed);
    assert_eq!(children[0].outcome.as_deref(), Some("boom"));

    // A deleted child leaves the list; an unknown parent is refused.
    store.delete_chat(second.id).await?;
    assert_eq!(store.child_chats(parent.id).await?.len(), 1);
    assert!(matches!(
        store
            .create_child_chat(new_chat("orphan"), ChatId::new_v7())
            .await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn the_access_ceiling_is_the_lowest_mode_above_a_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut top = new_chat("top");
    top.access = ChatAccess::AutoAcceptEdits;
    let top = store.create_chat(top).await?;
    let mut mid = new_chat("mid");
    mid.access = ChatAccess::FullAccess;
    let mid = store.create_child_chat(mid, top.id).await?;
    let leaf = store.create_child_chat(new_chat("leaf"), mid.id).await?;

    assert_eq!(store.access_ceiling(top.id).await?, None);
    assert_eq!(
        store.access_ceiling(mid.id).await?.map(|c| c.access),
        Some(ChatAccess::AutoAcceptEdits)
    );
    // The grandparent's mode binds even though the parent's allows more.
    assert_eq!(
        store.access_ceiling(leaf.id).await?.map(|c| c.access),
        Some(ChatAccess::AutoAcceptEdits)
    );
    Ok(())
}

#[tokio::test]
async fn descendants_are_every_chat_below_nearest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let top = store.create_chat(new_chat("top")).await?;
    let a = store.create_child_chat(new_chat("a"), top.id).await?;
    let b = store.create_child_chat(new_chat("b"), top.id).await?;
    let a1 = store.create_child_chat(new_chat("a1"), a.id).await?;
    let below = store.descendant_chats(top.id).await?;
    assert_eq!(below.len(), 3);
    assert_eq!(below.last(), Some(&a1.id));
    assert!(below[..2].contains(&a.id) && below[..2].contains(&b.id));
    assert!(store.running_descendants(top.id).await?.is_empty());
    store.send_chat_turn(turn(a1.id, "go", false)).await?;
    assert_eq!(store.running_descendants(top.id).await?, vec![a1.id]);
    assert!(store.descendant_chats(a1.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn groups_append_rename_reorder_and_validate_names() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let a = store.create_chat_group("  Alpha ").await?;
    let b = store.create_chat_group("Beta").await?;
    let c = store.create_chat_group("Gamma").await?;
    assert_eq!(a.name, "Alpha");
    assert_eq!(
        (a.sort_order, b.sort_order, c.sort_order),
        (1000, 2000, 3000)
    );
    for bad in ["", "   ", &"x".repeat(81)] {
        assert!(matches!(
            store.create_chat_group(bad).await,
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            store.rename_chat_group(a.id, bad).await,
            Err(StoreError::Invalid(_))
        ));
    }
    assert_eq!(
        store.create_chat_group(&"é".repeat(80)).await?.name.len(),
        160
    );
    assert_eq!(store.rename_chat_group(a.id, " Ay ").await?.name, "Ay");
    assert!(matches!(
        store
            .rename_chat_group(ot_api::domain::ChatGroupId::new_v7(), "x")
            .await,
        Err(StoreError::NotFound(_))
    ));

    // Unknown and repeated ids are skipped; groups left out keep their order after the named ones.
    let order = store
        .reorder_chat_groups(&[c.id, ot_api::domain::ChatGroupId::new_v7(), c.id, b.id])
        .await?;
    assert_eq!(
        order.iter().map(|g| g.id).collect::<Vec<_>>()[..3],
        [c.id, b.id, a.id]
    );
    let listed = store.list_chat_groups().await?;
    assert_eq!(listed[..3], order[..3]);
    assert_eq!(listed[0].sort_order, 1000);
    // A group created now still appends at the end.
    let d = store.create_chat_group("Delta").await?;
    assert!(d.sort_order > listed.last().map_or(0, |g| g.sort_order));
    Ok(())
}

#[tokio::test]
async fn pinning_and_grouping_are_exclusive_and_leave_updated_at_alone() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("c")).await?;
    let group = store.create_chat_group("G").await?;
    tick().await;

    let grouped = store.set_chat_group(chat.id, Some(group.id)).await?;
    assert_eq!(grouped.group_id, Some(group.id));
    assert!(!grouped.pinned);

    let pinned = store.pin_chat(chat.id, true).await?;
    assert!(pinned.pinned && pinned.group_id.is_none());

    let grouped = store.set_chat_group(chat.id, Some(group.id)).await?;
    assert!(!grouped.pinned && grouped.group_id == Some(group.id));
    // Unpinning an already grouped chat keeps the group.
    assert_eq!(
        store.pin_chat(chat.id, false).await?.group_id,
        Some(group.id)
    );

    let ungrouped = store.set_chat_group(chat.id, None).await?;
    assert_eq!(ungrouped.group_id, None);
    assert_eq!(ungrouped.updated_at, chat.updated_at);

    assert!(matches!(
        store
            .set_chat_group(chat.id, Some(ot_api::domain::ChatGroupId::new_v7()))
            .await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.set_chat_group(ChatId::new_v7(), None).await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn deleting_a_group_ungroups_its_chats_without_moving_them() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let inside = store.create_chat(new_chat("in")).await?;
    let outside = store.create_chat(new_chat("out")).await?;
    let group = store.create_chat_group("G").await?;
    let other = store.create_chat_group("H").await?;
    store.set_chat_group(inside.id, Some(group.id)).await?;
    store.set_chat_group(outside.id, Some(other.id)).await?;
    tick().await;

    let mut rx = store.subscribe_chat_list();
    store.delete_chat_group(group.id).await?;

    let after = store.get_chat(inside.id).await?.expect("exists");
    assert_eq!(after.group_id, None);
    assert_eq!(after.updated_at, inside.updated_at);
    assert_eq!(
        store.get_chat(outside.id).await?.expect("exists").group_id,
        Some(other.id)
    );
    let left = store.list_chat_groups().await?;
    assert_eq!(left.iter().map(|g| g.id).collect::<Vec<_>>(), [other.id]);
    // The affected chat, and only it, is announced again.
    match rx.recv().await? {
        ot_store::ChatStreamItem::ListChanged(item) => {
            assert_eq!((item.chat.id, item.chat.group_id), (inside.id, None));
        }
        other => anyhow::bail!("unexpected {other:?}"),
    }
    assert!(rx.try_recv().is_err());
    assert!(matches!(
        store.delete_chat_group(group.id).await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

async fn plan(store: &Store) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?
        .id)
}

#[tokio::test]
async fn a_plans_chat_is_found_by_its_plan() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (one, other) = (plan(&store).await?, plan(&store).await?);
    let plain = store.create_chat(new_chat("plain")).await?;
    assert_eq!(plain.plan_id, None);
    assert!(store.get_plan_chat_item(one).await?.is_none());

    let chat = store.create_plan_chat(new_chat("for one"), one).await?;
    assert_eq!(chat.plan_id, Some(one));
    assert_eq!(
        store.get_chat(chat.id).await?.map(|c| c.plan_id),
        Some(Some(one))
    );
    let found = store
        .get_plan_chat_item(one)
        .await?
        .map(|item| item.chat.id);
    assert_eq!(found, Some(chat.id));
    assert!(store.get_plan_chat_item(other).await?.is_none());
    // The chat without a plan is untouched.
    assert_eq!(
        store.get_chat(plain.id).await?.map(|c| c.plan_id),
        Some(None)
    );
    Ok(())
}

#[tokio::test]
async fn a_deleted_plan_chat_is_not_found_and_the_newest_wins() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let first = store.create_plan_chat(new_chat("first"), plan).await?;
    tick().await;
    let second = store.create_plan_chat(new_chat("second"), plan).await?;
    let found = store
        .get_plan_chat_item(plan)
        .await?
        .map(|item| item.chat.id);
    assert_eq!(found, Some(second.id));

    store.delete_chat(second.id).await?;
    let found = store
        .get_plan_chat_item(plan)
        .await?
        .map(|item| item.chat.id);
    assert_eq!(found, Some(first.id));
    store.delete_chat(first.id).await?;
    assert!(store.get_plan_chat_item(plan).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn a_chat_for_an_unknown_plan_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let result = store
        .create_plan_chat(new_chat("orphan"), PlanId::new_v7())
        .await;
    assert!(matches!(result, Err(StoreError::NotFound("plan"))));
    Ok(())
}

#[tokio::test]
async fn pins_keep_an_order_that_reorder_rewrites_and_unpinning_clears() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut ids = Vec::new();
    for n in 0..4 {
        ids.push(store.create_chat(new_chat(&format!("chat {n}"))).await?.id);
        tick().await;
    }
    // Each pin goes to the top.
    for id in &ids[..3] {
        store.pin_chat(*id, true).await?;
    }
    let order = |chats: Vec<Chat>| {
        let mut pinned: Vec<_> = chats.into_iter().filter(|c| c.pinned).collect();
        pinned.sort_by_key(|c| c.pin_order);
        pinned.into_iter().map(|c| c.id).collect::<Vec<_>>()
    };
    let all = |store: &Store| {
        let store = store.clone();
        async move {
            store
                .page_chats(None, 10, ChatListView::Active)
                .await
                .map(|p| p.items)
        }
    };
    assert_eq!(order(all(&store).await?), vec![ids[2], ids[1], ids[0]]);

    // Unknown, repeated and unpinned ids are skipped; the pin left out follows.
    let answer = store
        .reorder_pinned_chats(&[ids[0], ChatId::new_v7(), ids[0], ids[3], ids[1]])
        .await?;
    assert_eq!(answer, vec![ids[0], ids[1], ids[2]]);
    assert_eq!(order(all(&store).await?), vec![ids[0], ids[1], ids[2]]);

    // Pinning again keeps the place; unpinning clears it.
    let again = store.pin_chat(ids[1], true).await?;
    assert_eq!(again.pin_order, Some(2000));
    let unpinned = store.pin_chat(ids[1], false).await?;
    assert_eq!(unpinned.pin_order, None);
    assert_eq!(order(all(&store).await?), vec![ids[0], ids[2]]);
    Ok(())
}

#[tokio::test]
async fn a_pinned_group_sorts_first_and_a_reorder_never_crosses_the_boundary() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let a = store.create_chat_group("A").await?;
    let b = store.create_chat_group("B").await?;
    let c = store.create_chat_group("C").await?;

    let pinned = store.pin_chat_group(c.id, true).await?;
    assert!(pinned.pinned);
    let order =
        |groups: Vec<ot_api::domain::ChatGroup>| groups.iter().map(|g| g.id).collect::<Vec<_>>();
    assert_eq!(order(store.list_chat_groups().await?), [c.id, a.id, b.id]);

    // Dragging an unpinned group to the top is not a pin: the pinned one stays first.
    let moved = store.reorder_chat_groups(&[b.id, a.id, c.id]).await?;
    assert_eq!(order(moved), [c.id, b.id, a.id]);

    // Unpinning puts it back among the others by its own sort_order.
    store.pin_chat_group(c.id, false).await?;
    assert_eq!(order(store.list_chat_groups().await?), [c.id, b.id, a.id]);
    assert!(matches!(
        store
            .pin_chat_group(ot_api::domain::ChatGroupId::new_v7(), true)
            .await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_delegated_chat_joins_its_parents_group_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let one = store.create_chat_group("One").await?;
    let two = store.create_chat_group("Two").await?;
    let parent = store.create_chat(new_chat("parent")).await?;
    let loose = store
        .create_child_chat(new_chat("loose child"), parent.id)
        .await?;
    assert_eq!(loose.group_id, None);

    store.set_chat_group(parent.id, Some(one.id)).await?;
    let child = store
        .create_child_chat(new_chat("child"), parent.id)
        .await?;
    assert_eq!(child.group_id, Some(one.id));
    let grandchild = store
        .create_child_chat(new_chat("grandchild"), child.id)
        .await?;
    assert_eq!(grandchild.group_id, Some(one.id));

    // Moving the parent later leaves the children where they are.
    store.set_chat_group(parent.id, Some(two.id)).await?;
    let child = store.get_chat(child.id).await?.expect("child");
    assert_eq!(child.group_id, Some(one.id));

    // A pinned parent has no group, so its child has none.
    store.pin_chat(parent.id, true).await?;
    let pinned_child = store
        .create_child_chat(new_chat("pinned child"), parent.id)
        .await?;
    assert_eq!(pinned_child.group_id, None);
    Ok(())
}

#[tokio::test]
async fn auto_is_stored_on_a_chat_and_its_turn_and_a_child_is_capped_at_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store
        .create_chat(NewChat {
            access: ChatAccess::Auto,
            ..new_chat("auto")
        })
        .await?;
    assert_eq!(chat.access, ChatAccess::Auto);
    let queued = store
        .append_turn(NewChatTurn {
            access: ChatAccess::Auto,
            ..turn(chat.id, "go", true)
        })
        .await?;
    assert_eq!(
        store.get_chat(chat.id).await?.map(|c| c.access),
        Some(ChatAccess::Auto)
    );
    assert_eq!(queued.access, ChatAccess::Auto);
    assert_eq!(
        ChatAccess::FullAccess.capped_at(ChatAccess::Auto),
        ChatAccess::Auto
    );
    Ok(())
}

#[tokio::test]
async fn a_fork_records_its_kind_and_leaves_the_source_alone() -> anyhow::Result<()> {
    use ot_api::domain::AgentSessionEnd;

    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("source")).await?;
    // Nothing to carry yet: a fork through the handoff is refused.
    assert!(store.fork_chat_with_history(chat.id).await.is_err());

    let sent = store.send_chat_turn(turn(chat.id, "first", true)).await?;
    store.start_chat_turn(sent.id).await?;
    store
        .finish_chat_turn(sent.id, TurnStatus::Completed, Some("done"), None)
        .await?;
    let before = store.agent_sessions(chat.id).await?;

    // No driver session: through the handoff, with no session to fork.
    let history = store.fork_chat_with_history(chat.id).await?;
    assert_eq!(store.chat_fork_session(history.id).await?, None);
    let sessions = store.agent_sessions(history.id).await?;
    assert_eq!(sessions.len(), 2);
    assert_eq!(
        sessions[0].end_reason,
        Some(AgentSessionEnd::ForkedWithHistory)
    );
    assert_eq!(sessions[1].after_turn_seq, 1);
    assert_eq!(sessions[1].session_id, None);

    // With a session: the agent's own fork, which still starts no session of its own.
    store.set_chat_resume_session(chat.id, "session-1").await?;
    let native = store.fork_chat(chat.id).await?;
    assert_eq!(
        store.chat_fork_session(native.id).await?.as_deref(),
        Some("session-1")
    );
    let sessions = store.agent_sessions(native.id).await?;
    assert_eq!(sessions[0].end_reason, Some(AgentSessionEnd::Forked));

    // The source's session is as it was.
    let after = store.agent_sessions(chat.id).await?;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].session_id.as_deref(), Some("session-1"));
    assert!(before.len() <= 1);
    Ok(())
}

#[tokio::test]
async fn recent_sent_prompts_are_the_users_own_newest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let first = store.create_chat(new_chat("first")).await?;
    let second = store.create_chat(new_chat("second")).await?;
    store.send_chat_turn(turn(first.id, "mine", false)).await?;
    tick().await;
    let app = store
        .send_app_chat_turn(turn(first.id, "delegated", false))
        .await?;
    assert!(app.app_sent);
    tick().await;
    store
        .send_chat_turn(turn(second.id, "newer", false))
        .await?;
    assert_eq!(store.recent_sent_prompts(10).await?, ["newer", "mine"]);
    store.delete_chat(second.id).await?;
    assert_eq!(store.recent_sent_prompts(10).await?, ["mine"]);
    Ok(())
}

#[tokio::test]
async fn a_steered_message_is_taken_once_or_waits_again() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("c")).await?;
    let running = store.append_turn(turn(chat.id, "one", true)).await?;
    let waiting = store.append_turn(turn(chat.id, "two", false)).await?;
    // Nothing runs yet.
    assert!(matches!(
        store.request_steer(waiting.id, running.id).await,
        Err(StoreError::Invalid(_))
    ));
    store.start_chat_turn(running.id).await?;

    assert!(store.request_steer(waiting.id, running.id).await?.steering);
    // Asking again changes nothing.
    store.request_steer(waiting.id, running.id).await?;
    let pending = store.pending_steers(running.id).await?;
    assert_eq!(
        pending.iter().map(|t| t.id).collect::<Vec<_>>(),
        [waiting.id]
    );
    // While it is on its way it can be neither changed nor started on its own.
    assert!(matches!(
        store
            .edit_queued_turn(waiting.id, TurnEdit::default())
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.remove_queued_turn(waiting.id).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.enqueue_turn_job(waiting.id).await,
        Err(StoreError::Invalid(_))
    ));

    // Not taken: it waits again.
    store.release_steer(waiting.id).await?;
    assert!(store.pending_steers(running.id).await?.is_empty());
    assert!(!store.take_steer(waiting.id, running.id).await?);
    assert_eq!(store.list_chat_turns(chat.id).await?.len(), 2);

    // Taken: it leaves the queue for the running turn's history, once.
    store.request_steer(waiting.id, running.id).await?;
    assert!(store.take_steer(waiting.id, running.id).await?);
    assert!(!store.take_steer(waiting.id, running.id).await?);
    assert_eq!(store.list_chat_turns(chat.id).await?.len(), 1);
    let steered: Vec<_> = store
        .chat_events_after(chat.id, 0, 500)
        .await?
        .into_iter()
        .filter(|event| event.kind == "steered")
        .collect();
    assert_eq!(steered.len(), 1);
    assert_eq!(steered[0].turn_id, Some(running.id));
    assert_eq!(steered[0].payload["text"], "two");

    // The turn ends first: the message is back in the queue, unmarked.
    let late = store.append_turn(turn(chat.id, "three", false)).await?;
    store.request_steer(late.id, running.id).await?;
    store
        .finish_chat_turn(running.id, TurnStatus::Completed, None, None)
        .await?;
    let next = store.next_queued_turn(chat.id).await?;
    assert_eq!(next.map(|t| (t.id, t.steering)), Some((late.id, false)));
    assert!(!store.take_steer(late.id, running.id).await?);
    store.enqueue_turn_job(late.id).await?;
    Ok(())
}
