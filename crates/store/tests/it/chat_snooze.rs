//! Snoozed chats: a resting state beside settled and archived that ends on its own.

use ot_api::domain::{
    Chat, ChatAccess, ChatId, ChatListView, ChatSettledBy, ChatSort, ChatTurnId, CheckoutId,
    CheckoutKind, NewChat, NewChatTurn, NewCheckout, NewRepository, Question, TurnStatus,
    UnixMillis,
};
use ot_store::{ChatPageQuery, ChatRest, Refusal, Store, StoreError};

const HOUR: i64 = 60 * 60 * 1000;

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

fn turn(chat_id: ChatId) -> NewChatTurn {
    NewChatTurn {
        chat_id,
        prompt: "go".to_owned(),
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

fn from_now(ms: i64) -> UnixMillis {
    UnixMillis(UnixMillis::now().0 + ms)
}

async fn get(store: &Store, id: ChatId) -> anyhow::Result<Chat> {
    store
        .get_chat(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("chat gone"))
}

/// Every chat of `view` in `sort`'s order, read `limit` at a time.
async fn paged(
    store: &Store,
    view: ChatListView,
    sort: ChatSort,
    limit: u32,
) -> anyhow::Result<Vec<ChatId>> {
    let mut ids = Vec::new();
    let mut after = None;
    loop {
        let page = store
            .query_chats(ChatPageQuery {
                after,
                limit,
                view,
                sort,
                ..ChatPageQuery::default()
            })
            .await?;
        ids.extend(page.items.iter().map(|chat| chat.id));
        anyhow::ensure!(ids.len() < 100, "paging does not end");
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(ids),
        }
    }
}

async fn ids(store: &Store, view: ChatListView) -> anyhow::Result<Vec<ChatId>> {
    paged(store, view, ChatSort::Updated, 50).await
}

/// A new chat whose snooze ran out at `at`.
async fn woken(store: &Store, title: &str, at: UnixMillis) -> anyhow::Result<Chat> {
    let chat = store.create_chat(new_chat(title)).await?;
    store.snooze_chat(chat.id, Some(at)).await?;
    let mut woke = store.wake_due_chats(at).await?;
    anyhow::ensure!(woke.len() == 1, "one chat was due");
    Ok(woke.remove(0))
}

/// A snoozed chat, delegated by `parent` when given, with a `RUNNING` turn.
async fn snoozed_running(
    store: &Store,
    parent: Option<ChatId>,
) -> anyhow::Result<(ChatId, ChatTurnId)> {
    let new = new_chat("running");
    let chat = match parent {
        Some(parent) => store.create_child_chat(new, parent).await?,
        None => store.create_chat(new).await?,
    };
    let turn = store.send_chat_turn(turn(chat.id)).await?;
    store.start_chat_turn(turn.id).await?;
    store.snooze_chat(chat.id, None).await?;
    Ok((chat.id, turn.id))
}

fn assert_awake(chat: &Chat) {
    assert_eq!((chat.snoozed_at, chat.snoozed_until), (None, None));
}

#[tokio::test]
async fn snoozing_keeps_the_pin_the_group_and_updated_at_and_moves_the_chat_between_lists()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let pinned = store.create_chat(new_chat("pinned")).await?;
    let grouped = store.create_chat(new_chat("grouped")).await?;
    let group = store.create_chat_group("Work").await?;
    store.pin_chat(pinned.id, true).await?;
    store.set_chat_group(grouped.id, Some(group.id)).await?;
    tick().await;

    let until = from_now(HOUR);
    let chat = store.snooze_chat(pinned.id, Some(until)).await?;
    assert!(chat.snoozed_at.is_some() && chat.pinned);
    assert_eq!(chat.snoozed_until, Some(until));
    assert_eq!(chat.updated_at, pinned.updated_at);
    assert_eq!(ids(&store, ChatListView::Active).await?, [grouped.id]);
    assert_eq!(ids(&store, ChatListView::Snoozed).await?, [pinned.id]);
    let counts = store.count_chat_states(None, None, None).await?;
    assert_eq!((counts.active, counts.snoozed), (2, 1));

    let chat = store.snooze_chat(grouped.id, None).await?;
    assert_eq!((chat.snoozed_until, chat.group_id), (None, Some(group.id)));

    // Snoozing again only changes the time, to none too.
    let first = get(&store, pinned.id).await?;
    tick().await;
    let later = from_now(2 * HOUR);
    let again = store.snooze_chat(pinned.id, Some(later)).await?;
    assert_eq!(
        (again.snoozed_at, again.snoozed_until),
        (first.snoozed_at, Some(later))
    );
    let again = store.snooze_chat(pinned.id, None).await?;
    assert!(again.snoozed_at.is_some() && again.snoozed_until.is_none());

    // The user's wake brings it back where it was, without marking it unread or woken by time.
    let back = store.wake_chat(pinned.id).await?;
    assert_awake(&back);
    assert!(back.pinned && !back.unread);
    assert_eq!((back.woke_at, back.updated_at), (None, pinned.updated_at));
    Ok(())
}

#[tokio::test]
async fn snoozing_is_refused_for_a_past_time_and_for_archived_and_deleted_chats()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("a")).await?;
    let err = store
        .snooze_chat(chat.id, Some(from_now(-1)))
        .await
        .expect_err("in the past");
    assert!(matches!(err, StoreError::Invalid(_)), "{err}");
    assert_awake(&get(&store, chat.id).await?);

    let archived = store.create_chat(new_chat("archived")).await?;
    store.archive_chat(archived.id).await?;
    let deleted = store.create_chat(new_chat("deleted")).await?;
    store.delete_chat(deleted.id).await?;
    for id in [archived.id, deleted.id] {
        let err = store.snooze_chat(id, None).await.expect_err("refused");
        assert!(matches!(err, StoreError::NotFound(_)), "{err}");
        assert_awake(&get(&store, id).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_chat_is_never_snoozed_and_settled_or_archived_at_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("a")).await?;
    store.settle_chat(chat.id, ChatSettledBy::User).await?;
    let snoozed = store.snooze_chat(chat.id, Some(from_now(HOUR))).await?;
    assert!(snoozed.snoozed_at.is_some());
    assert_eq!((snoozed.settled_at, snoozed.settled_by), (None, None));

    let settled = store.settle_chat(chat.id, ChatSettledBy::User).await?;
    assert!(settled.settled_at.is_some());
    assert_awake(&settled);

    store.snooze_chat(chat.id, Some(from_now(HOUR))).await?;
    let archived = store.archive_chat(chat.id).await?;
    assert!(archived.archived_at.is_some());
    assert_awake(&archived);
    Ok(())
}

#[tokio::test]
async fn pinning_and_grouping_leave_a_chat_snoozed() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("a")).await?;
    let group = store.create_chat_group("Work").await?;
    store.snooze_chat(chat.id, None).await?;
    let pinned = store.pin_chat(chat.id, true).await?;
    assert!(pinned.pinned && pinned.snoozed_at.is_some());
    let grouped = store.set_chat_group(chat.id, Some(group.id)).await?;
    assert!(grouped.group_id.is_some() && grouped.snoozed_at.is_some());
    Ok(())
}

#[tokio::test]
async fn a_send_wakes_a_snoozed_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("a")).await?;
    store.snooze_chat(chat.id, Some(from_now(HOUR))).await?;
    store.send_chat_turn(turn(chat.id)).await?;
    assert_awake(&get(&store, chat.id).await?);

    // Also when it only queues behind a running turn.
    let (chat, _) = snoozed_running(&store, None).await?;
    store.send_chat_turn(turn(chat)).await?;
    assert_awake(&get(&store, chat).await?);
    Ok(())
}

#[tokio::test]
async fn a_turn_that_completes_or_is_cancelled_leaves_the_chat_snoozed_and_unread()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    for status in [TurnStatus::Completed, TurnStatus::Cancelled] {
        let (parent, _) = snoozed_running(&store, None).await?;
        let (child, turn) = snoozed_running(&store, Some(parent)).await?;
        store.finish_chat_turn(turn, status, None, None).await?;
        let read = get(&store, child).await?;
        assert!(read.snoozed_at.is_some() && read.unread, "{status}");
        assert!(get(&store, parent).await?.snoozed_at.is_some(), "{status}");
    }
    Ok(())
}

/// What makes a running turn need the user.
#[derive(Clone, Copy, Debug)]
enum Need {
    Permission,
    Question,
    Failure,
}

impl Need {
    async fn raise(self, store: &Store, turn: ChatTurnId) -> anyhow::Result<()> {
        let input = serde_json::json!({});
        match self {
            Self::Permission => {
                store
                    .record_permission_request(turn, "r1", "Bash", &input, None, None)
                    .await?;
            }
            Self::Question => {
                let question = Question {
                    question: "Which?".to_owned(),
                    header: None,
                    options: Vec::new(),
                    multi_select: false,
                };
                store
                    .record_question(turn, "q1", &[question], &input)
                    .await?;
            }
            Self::Failure => {
                store
                    .finish_chat_turn(turn, TurnStatus::Failed, Some("boom"), None)
                    .await?;
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_request_a_question_and_a_failed_turn_wake_the_chat_and_every_chat_above_it()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let bystander = store.create_chat(new_chat("bystander")).await?;
    store.snooze_chat(bystander.id, None).await?;
    for need in [Need::Permission, Need::Question, Need::Failure] {
        let (root, _) = snoozed_running(&store, None).await?;
        let (parent, _) = snoozed_running(&store, Some(root)).await?;
        let (child, turn) = snoozed_running(&store, Some(parent)).await?;
        need.raise(&store, turn).await?;
        for id in [child, parent, root] {
            let chat = get(&store, id).await?;
            assert!(chat.snoozed_at.is_none(), "{need:?}");
            assert!(chat.woke_at.is_none(), "{need:?}: not woken by its time");
        }
    }
    assert!(get(&store, bystander.id).await?.snoozed_at.is_some());
    Ok(())
}

#[tokio::test]
async fn a_childs_failure_leaves_a_settled_parent_settled() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (parent, _) = snoozed_running(&store, None).await?;
    store.settle_chat(parent, ChatSettledBy::User).await?;
    let (_, turn) = snoozed_running(&store, Some(parent)).await?;
    Need::Failure.raise(&store, turn).await?;
    assert!(get(&store, parent).await?.settled_at.is_some());
    Ok(())
}

#[tokio::test]
async fn a_due_chat_wakes_unread_and_first_with_updated_at_unchanged() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chats = [
        store.create_chat(new_chat("due")).await?,
        store.create_chat(new_chat("later")).await?,
        store.create_chat(new_chat("never")).await?,
        store.create_chat(new_chat("deleted")).await?,
    ];
    let [due, later, never, deleted] = &chats;
    tick().await;
    let newest = store.create_chat(new_chat("newest")).await?;
    assert_eq!(store.next_wake().await?, None);

    let soon = from_now(HOUR);
    store.snooze_chat(deleted.id, Some(from_now(1000))).await?;
    store.delete_chat(deleted.id).await?;
    store.snooze_chat(due.id, Some(soon)).await?;
    store
        .snooze_chat(later.id, Some(UnixMillis(soon.0 + HOUR)))
        .await?;
    store.snooze_chat(never.id, None).await?;
    // A deleted chat's wake is nobody's next.
    assert_eq!(store.next_wake().await?, Some(soon));
    assert!(
        store
            .wake_due_chats(UnixMillis(soon.0 - 1))
            .await?
            .is_empty()
    );

    let woke = store.wake_due_chats(soon).await?;
    assert_eq!(woke.iter().map(|c| c.id).collect::<Vec<_>>(), [due.id]);
    assert_awake(&woke[0]);
    assert!(woke[0].unread);
    assert_eq!(woke[0].woke_at, Some(soon));
    assert_eq!(woke[0].updated_at, due.updated_at);
    assert_eq!(woke[0], get(&store, due.id).await?);
    assert_eq!(
        ids(&store, ChatListView::Active).await?,
        [due.id, newest.id]
    );
    assert_eq!(
        ids(&store, ChatListView::Snoozed).await?,
        [later.id, never.id]
    );
    assert_eq!(store.next_wake().await?, Some(UnixMillis(soon.0 + HOUR)));
    // Once only.
    assert!(store.wake_due_chats(soon).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn paging_returns_every_chat_once_when_wake_and_update_times_mix() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let base = UnixMillis::now().0;
    let mut active = Vec::new();
    // Two woken at the same time, some never snoozed, one pinned, and one whose turn started
    // after it woke.
    for (title, woke) in [
        ("b", Some(3 * HOUR)),
        ("A", None),
        ("c", Some(HOUR)),
        ("d", None),
        ("E", Some(2 * HOUR)),
        ("f", None),
    ] {
        let chat = match woke {
            Some(at) => woken(&store, title, UnixMillis(base + at)).await?,
            None => store.create_chat(new_chat(title)).await?,
        };
        active.push(chat);
        tick().await;
    }
    let twins = [
        store.create_chat(new_chat("g")).await?,
        store.create_chat(new_chat("h")).await?,
    ];
    let at = UnixMillis(base + 4 * HOUR);
    for twin in &twins {
        store.snooze_chat(twin.id, Some(at)).await?;
    }
    assert_eq!(store.wake_due_chats(at).await?.len(), 2);
    active.extend(twins);
    // Far enough ahead that a slow machine still snoozes it in time.
    let woke_at = from_now(250);
    let recent = woken(&store, "i", woke_at).await?;
    while UnixMillis::now() <= woke_at {
        tick().await;
    }
    let sent = store.send_chat_turn(turn(recent.id)).await?;
    store.start_chat_turn(sent.id).await?;
    active.push(recent);
    store.pin_chat(active[3].id, true).await?;

    // Snoozed: the same wake time twice, different ones, and none, in no useful order.
    let mut snoozed = Vec::new();
    for (title, until) in [
        ("s", None),
        ("T", Some(5 * HOUR)),
        ("u", Some(9 * HOUR)),
        ("v", Some(5 * HOUR)),
        ("W", None),
        ("x", Some(7 * HOUR)),
    ] {
        let chat = store.create_chat(new_chat(title)).await?;
        let until = until.map(|ms| UnixMillis(base + ms));
        snoozed.push(store.snooze_chat(chat.id, until).await?);
    }
    store.pin_chat(snoozed[0].id, true).await?;

    for (view, chats) in [
        (ChatListView::Active, &active),
        (ChatListView::Snoozed, &snoozed),
    ] {
        let mut expected = Vec::new();
        for chat in chats {
            expected.push(get(&store, chat.id).await?);
        }
        match view {
            ChatListView::Active => expected
                .sort_by_key(|c| std::cmp::Reverse((c.pinned, c.listed_at(), c.id.to_string()))),
            _ => expected.sort_by_key(|c| {
                (
                    c.snoozed_until.map_or(i64::MAX, |at| at.0),
                    std::cmp::Reverse(c.id.to_string()),
                )
            }),
        }
        let expected: Vec<_> = expected.iter().map(|c| c.id).collect();
        for limit in [1, 2, 4, 50] {
            assert_eq!(
                paged(&store, view, ChatSort::Updated, limit).await?,
                expected,
                "{view:?}, {limit} at a time"
            );
        }
        // The other sorts hold exactly the same chats.
        let mut all = expected;
        all.sort_by_key(ToString::to_string);
        for sort in [ChatSort::Created, ChatSort::Title] {
            let mut read = paged(&store, view, sort, 2).await?;
            read.sort_by_key(ToString::to_string);
            assert_eq!(read, all, "{view:?} by {sort:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_idle_sweep_skips_snoozed_chats_and_those_that_woke_within_the_period()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let woke_at = from_now(HOUR);
    let by_time = woken(&store, "by time", woke_at).await?;
    let snoozed = store.create_chat(new_chat("snoozed")).await?;
    store.snooze_chat(snoozed.id, None).await?;
    let by_user = store.create_chat(new_chat("by user")).await?;
    store.snooze_chat(by_user.id, None).await?;
    let settle = async |id: ChatId, cutoff: UnixMillis| {
        store
            .auto_settle_chat(id, ChatSettledBy::Idle, Some(cutoff))
            .await
            .map(|chat| chat.is_some())
    };

    // All were last updated before this cutoff; two came back after it.
    tick().await;
    let cutoff = UnixMillis::now();
    tick().await;
    store.wake_chat(by_user.id).await?;
    assert!(store.idle_settle_candidates(cutoff, 10).await?.is_empty());
    for id in [by_time.id, by_user.id, snoozed.id] {
        assert!(!settle(id, cutoff).await?);
    }

    // A full idle period after the wake they settle; the snoozed one never does.
    let later = UnixMillis(woke_at.0 + 1);
    let mut found = store.idle_settle_candidates(later, 10).await?;
    found.sort_by_key(ToString::to_string);
    assert_eq!(found, [by_time.id, by_user.id]);
    assert!(settle(by_time.id, later).await? && settle(by_user.id, later).await?);
    assert!(!settle(snoozed.id, later).await?);
    Ok(())
}

#[tokio::test]
async fn the_pull_request_sweep_skips_snoozed_chats_and_those_that_woke_after_the_link()
-> anyhow::Result<()> {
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
    let with_pr = async |title: &str| -> anyhow::Result<ChatId> {
        let mut chat = new_chat(title);
        chat.targets = vec![checkout.id];
        let chat = store.create_chat(chat).await?;
        let url = "https://github.com/acme/app/pull/1";
        store
            .upsert_chat_pull_request(chat.id, repository.id, url, Some(1))
            .await?;
        Ok(chat.id)
    };
    let plain = with_pr("plain").await?;
    let snoozed = with_pr("snoozed").await?;
    let back = with_pr("woken").await?;
    store.snooze_chat(snoozed, None).await?;
    let at = from_now(HOUR);
    store.snooze_chat(back, Some(at)).await?;
    store.wake_due_chats(at).await?;

    let found = store.pr_settle_candidates(10).await?;
    assert_eq!(found.iter().map(|c| c.id).collect::<Vec<_>>(), [plain]);
    for (id, settles) in [(plain, true), (snoozed, false), (back, false)] {
        let settled = store
            .auto_settle_chat(id, ChatSettledBy::PrMerged, None)
            .await?;
        assert_eq!(settled.is_some(), settles);
    }
    Ok(())
}

fn moved_on<T>(result: Result<T, StoreError>) -> bool {
    matches!(
        result,
        Err(StoreError::Refused(Refusal::ChatActiveSince { .. }))
    )
}

#[tokio::test]
async fn a_late_action_applies_to_a_chat_left_alone_since() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("quiet")).await?;
    // The user acted after everything that happened to the chat.
    let acted = from_now(HOUR);
    let until = Some(from_now(5 * HOUR));
    let id = chat.id;
    let snoozed = store
        .rest_chat_since(id, ChatRest::Snooze(until), acted)
        .await?;
    assert!(snoozed.snoozed_at.is_some() && snoozed.snoozed_until == until);
    let settled = store.rest_chat_since(id, ChatRest::Settle, acted).await?;
    assert_eq!(settled.settled_by, Some(ChatSettledBy::User));
    assert_awake(&settled);
    let back = store.rest_chat_since(id, ChatRest::Unsettle, acted).await?;
    assert!(back.settled_at.is_none());
    store
        .rest_chat_since(id, ChatRest::Snooze(None), acted)
        .await?;
    assert_awake(&store.rest_chat_since(id, ChatRest::Wake, acted).await?);
    Ok(())
}

#[tokio::test]
async fn a_late_action_leaves_a_chat_that_moved_on_alone() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    // Every change below is later than this.
    let acted = from_now(-HOUR);
    let all = [
        ChatRest::Settle,
        ChatRest::Unsettle,
        ChatRest::Snooze(None),
        ChatRest::Wake,
    ];

    let talked = store.create_chat(new_chat("talked")).await?;
    store.send_chat_turn(turn(talked.id)).await?;
    let settled = store.create_chat(new_chat("settled")).await?;
    store.settle_chat(settled.id, ChatSettledBy::User).await?;
    let snoozed = store.create_chat(new_chat("snoozed")).await?;
    store.snooze_chat(snoozed.id, Some(from_now(HOUR))).await?;
    let back = store.create_chat(new_chat("back")).await?;
    store.settle_chat(back.id, ChatSettledBy::User).await?;
    store.unsettle_chat(back.id).await?;
    for id in [talked.id, settled.id, snoozed.id, back.id] {
        let before = get(&store, id).await?;
        for rest in all {
            let result = store.rest_chat_since(id, rest, acted).await;
            // Asking for what already is so is no conflict, and changes nothing either.
            assert!(
                moved_on(result) || {
                    let at_rest = before.settled_at.is_some() || before.snoozed_at.is_some();
                    match rest {
                        ChatRest::Settle => before.settled_at.is_some(),
                        ChatRest::Snooze(_) => false,
                        ChatRest::Unsettle | ChatRest::Wake => !at_rest,
                    }
                },
                "{} {rest:?}",
                before.title
            );
            assert_eq!(get(&store, id).await?, before, "{rest:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_repeat_of_a_late_action_changes_nothing_even_after_its_own_effect() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("twice")).await?;
    // The action's own effect is later than the time it was asked at.
    let acted = chat.updated_at;
    let until = Some(from_now(HOUR));
    for rest in [ChatRest::Settle, ChatRest::Snooze(until)] {
        let chat = store.create_chat(new_chat("twice")).await?;
        let acted = chat.updated_at;
        let first = store.rest_chat_since(chat.id, rest, acted).await?;
        tick().await;
        assert_eq!(
            store.rest_chat_since(chat.id, rest, acted).await?,
            first,
            "{rest:?}"
        );
    }
    store.archive_chat(chat.id).await?;
    let archived = store
        .rest_chat_since(chat.id, ChatRest::Settle, acted)
        .await;
    assert!(
        matches!(archived, Err(StoreError::NotFound(_))),
        "{archived:?}"
    );
    store.unarchive_chat(chat.id).await?;
    store.delete_chat(chat.id).await?;
    let deleted = store.rest_chat_since(chat.id, ChatRest::Wake, acted).await;
    assert!(
        matches!(deleted, Err(StoreError::NotFound(_))),
        "{deleted:?}"
    );
    Ok(())
}
