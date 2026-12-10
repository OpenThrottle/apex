//! The outside-agent feed (plan 01a23a7f): chat turns settled, input requested, pull requests
//! opened and plan runs settled land in the durable `events` log, and a reader resumes with
//! `since` without repeats or gaps.

use ot_api::domain::{
    ChatAccess, ChatId, ChatTurnId, CheckoutId, CheckoutKind, NewChat, NewChatTurn, NewCheckout,
    NewPlan, NewRepository, PlanId, Question, RunStatus, TurnStatus,
};
use ot_api::{FeedItem, FeedKind, InputKind};
use ot_store::{FeedFilter, FeedRead, Store};
use serde_json::json;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan(store: &Store) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "feature".to_owned(),
            ..NewPlan::default()
        })
        .await?
        .id)
}

/// A registered checkout for a chat to work in: a pull request is kept per repository.
async fn a_checkout(store: &Store, path: &str) -> anyhow::Result<CheckoutId> {
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(checkout.id)
}

fn new_chat() -> NewChat {
    NewChat {
        id: None,
        title: "t".to_owned(),
        title_set_by_user: false,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
    }
}

/// A `RUNNING` turn of `chat`.
async fn running_turn(store: &Store, chat: ChatId) -> anyhow::Result<ChatTurnId> {
    let turn = store
        .append_turn(NewChatTurn {
            chat_id: chat,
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
    store.start_chat_turn(turn.id).await?;
    Ok(turn.id)
}

async fn read(store: &Store, after: i64, filter: &FeedFilter) -> anyhow::Result<FeedRead> {
    Ok(store.feed_after(after, filter, 100).await?)
}

fn kinds(read: &FeedRead) -> Vec<FeedKind> {
    read.events.iter().map(|event| event.item.kind()).collect()
}

#[tokio::test]
async fn every_kind_is_recorded_once_in_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let target = a_checkout(&store, "/w/app").await?;
    let chat = store
        .create_plan_chat(
            NewChat {
                targets: vec![target],
                ..new_chat()
            },
            plan,
        )
        .await?
        .id;
    let turn = running_turn(&store, chat).await?;

    store
        .record_permission_request(turn, "p1", "Bash", &json!({}), None, None)
        .await?;
    let question = Question {
        question: "Which?".to_owned(),
        header: None,
        options: Vec::new(),
        multi_select: false,
    };
    store
        .record_question(turn, "q1", &[question], &json!({}))
        .await?;
    let url = "https://github.com/o/r/pull/9";
    store.set_chat_pr_url(chat, url).await?;
    // The same URL again changes nothing, so it records nothing.
    store.set_chat_pr_url(chat, url).await?;
    store
        .finish_chat_turn(turn, TurnStatus::Completed, Some("done"), None)
        .await?;
    let run = store
        .register_run(plan, "claude".into(), "m".to_owned(), "b".to_owned())
        .await?;
    store
        .settle_run(
            run.id,
            RunStatus::Completed,
            Some("abc"),
            Some(9),
            None,
            None,
        )
        .await?;
    // Settling again is a no-op, and records nothing.
    store
        .settle_run(run.id, RunStatus::Failed, None, None, None, None)
        .await?;

    let all = read(&store, 0, &FeedFilter::default()).await?;
    assert_eq!(
        kinds(&all),
        [
            FeedKind::InputRequested,
            FeedKind::InputRequested,
            FeedKind::PrOpened,
            FeedKind::TurnSettled,
            FeedKind::RunSettled,
        ]
    );
    assert!(!all.more);
    assert_eq!(
        all.events[0].item,
        FeedItem::InputRequested {
            chat_id: chat,
            turn_id: turn,
            request_id: "p1".to_owned(),
            input: InputKind::Approval,
        }
    );
    assert!(matches!(
        all.events[1].item,
        FeedItem::InputRequested {
            input: InputKind::Question,
            ..
        }
    ));
    assert_eq!(
        all.events[3].item,
        FeedItem::TurnSettled {
            chat_id: chat,
            turn_id: turn,
            status: TurnStatus::Completed,
            outcome: Some("done".to_owned()),
        }
    );
    assert_eq!(
        all.events[4].item,
        FeedItem::RunSettled {
            plan_id: plan,
            run_id: run.id,
            status: RunStatus::Completed,
            pr_number: Some(9),
        }
    );

    // The plan's chat carries the plan, so a plan filter sees the chat's events and the run's.
    let by_plan = read(
        &store,
        0,
        &FeedFilter {
            plan_id: Some(plan),
            ..FeedFilter::default()
        },
    )
    .await?;
    assert_eq!(by_plan.events, all.events);
    Ok(())
}

#[tokio::test]
async fn a_reader_resumes_after_a_gap_without_repeats_and_filters_hold() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let one = store.create_chat(new_chat()).await?.id;
    let target = a_checkout(&store, "/w/app").await?;
    let two = store
        .create_chat(NewChat {
            targets: vec![target],
            ..new_chat()
        })
        .await?
        .id;

    let first_turn = running_turn(&store, one).await?;
    store
        .finish_chat_turn(first_turn, TurnStatus::Failed, Some("boom"), None)
        .await?;
    let first = read(&store, 0, &FeedFilter::default()).await?;
    assert_eq!(kinds(&first), [FeedKind::TurnSettled]);

    // Away for a while: other events land, including ones a filter will skip.
    for chat in [two, one, two] {
        let turn = running_turn(&store, chat).await?;
        store
            .finish_chat_turn(turn, TurnStatus::Completed, None, None)
            .await?;
    }
    store
        .set_chat_pr_url(two, "https://github.com/o/r/pull/1")
        .await?;

    let only_one = FeedFilter {
        chat_id: Some(one),
        ..FeedFilter::default()
    };
    let resumed = read(&store, first.next, &only_one).await?;
    assert_eq!(resumed.events.len(), 1);
    assert_eq!(resumed.events[0].item.chat_id(), Some(one));
    // The cursor moved past the rows the filter skipped, so polling again reads nothing.
    let again = read(&store, resumed.next, &only_one).await?;
    assert!(again.events.is_empty());
    assert_eq!(again.next, resumed.next);

    let prs = read(
        &store,
        first.next,
        &FeedFilter {
            kinds: vec![FeedKind::PrOpened],
            ..FeedFilter::default()
        },
    )
    .await?;
    assert_eq!(kinds(&prs), [FeedKind::PrOpened]);
    Ok(())
}

#[tokio::test]
async fn a_full_page_says_more_and_stops_at_its_last_event() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?.id;
    for _ in 0..3 {
        let turn = running_turn(&store, chat).await?;
        store
            .finish_chat_turn(turn, TurnStatus::Completed, None, None)
            .await?;
    }
    let page = store.feed_after(0, &FeedFilter::default(), 2).await?;
    assert_eq!(page.events.len(), 2);
    assert!(page.more);
    assert_eq!(page.next, page.events[1].event_id);
    let rest = store
        .feed_after(page.next, &FeedFilter::default(), 2)
        .await?;
    assert_eq!(rest.events.len(), 1);
    assert!(!rest.more);
    Ok(())
}

#[tokio::test]
async fn task_status_and_entity_readers_never_see_feed_events() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat()).await?.id;
    let turn = running_turn(&store, chat).await?;
    store
        .finish_chat_turn(turn, TurnStatus::Completed, None, None)
        .await?;
    assert!(store.events_after(0, None, 100).await?.is_empty());
    assert!(store.changes_after(0, 100).await?.is_empty());
    Ok(())
}
