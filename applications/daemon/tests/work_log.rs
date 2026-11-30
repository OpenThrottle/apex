//! Work sessions, plan output and plan messages through a real `otd`.

mod common;

use common::{Daemon, Timing, is_code, plan_with_tasks};
use ot_client::domain::{MessageKind, MessageStatus, PlanId, RunId, SessionId, TaskId};
use ot_client::{OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

#[tokio::test]
async fn beginning_a_task_ends_the_open_session_and_end_is_idempotent() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 2).await?;
    let (_, elsewhere) = plan_with_tasks(&client, 1).await?;

    let first = client
        .session_begin_task(plan.id, tasks[0].id, Some("opus".to_owned()))
        .await?;
    assert_eq!(
        (first.task_id, first.model.as_deref(), first.ended_at),
        (tasks[0].id, Some("opus"), None)
    );
    let second = client
        .session_begin_task(plan.id, tasks[1].id, None)
        .await?;

    let sessions = client.session_list(plan.id).await?;
    assert_eq!(
        sessions.iter().map(|s| s.id).collect::<Vec<_>>(),
        [first.id, second.id]
    );
    assert!(
        sessions[0].ended_at.is_some(),
        "the first was ended by the second"
    );
    assert_eq!(sessions[1].ended_at, None);

    let ended = client.session_end(second.id).await?;
    assert!(ended.ended_at.is_some());
    assert_eq!(client.session_end(second.id).await?, ended);

    let stranger = client
        .session_begin_task(plan.id, elsewhere[0].id, None)
        .await;
    assert!(is_code(&stranger, codes::NOT_FOUND), "{stranger:?}");
    let ghost = client.session_end(SessionId::new_v7()).await;
    assert!(is_code(&ghost, codes::NOT_FOUND), "{ghost:?}");
    assert!(client.session_list(PlanId::new_v7()).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn output_is_appended_paged_by_cursor_and_deleted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 2).await?;

    let a = client
        .output_append(plan.id, "starting".to_owned(), None, None)
        .await?;
    let b = client
        .output_append(plan.id, "task 0".to_owned(), Some(tasks[0].id), Some(1))
        .await?;
    let c = client
        .output_append(plan.id, "task 1".to_owned(), Some(tasks[1].id), None)
        .await?;
    let d = client
        .output_append(
            plan.id,
            "task 0 again".to_owned(),
            Some(tasks[0].id),
            Some(2),
        )
        .await?;
    assert!(a.id < b.id && b.id < c.id && c.id < d.id);
    assert_eq!((b.task_id, b.iteration), (Some(tasks[0].id), Some(1)));

    let ids =
        |chunks: &[ot_client::domain::OutputChunk]| chunks.iter().map(|c| c.id).collect::<Vec<_>>();
    assert_eq!(
        ids(&client.output_list(plan.id, None, None, None).await?),
        [a.id, b.id, c.id, d.id]
    );
    assert_eq!(
        ids(&client.output_list(plan.id, Some(b.id), None, None).await?),
        [c.id, d.id]
    );
    assert_eq!(
        ids(&client
            .output_list(plan.id, None, Some(tasks[0].id), None)
            .await?),
        [b.id, d.id]
    );
    assert_eq!(
        ids(&client.output_list(plan.id, None, None, Some(2)).await?),
        [a.id, b.id]
    );

    assert_eq!(client.output_delete(plan.id, Some(a.id), None).await?, 1);
    assert_eq!(
        client
            .output_delete(plan.id, None, Some(tasks[0].id))
            .await?,
        2
    );
    assert_eq!(
        ids(&client.output_list(plan.id, None, None, None).await?),
        [c.id]
    );
    assert_eq!(client.output_delete(plan.id, None, None).await?, 1);
    assert!(
        client
            .output_list(plan.id, None, None, None)
            .await?
            .is_empty()
    );

    let empty = client
        .output_append(plan.id, String::new(), None, None)
        .await;
    assert!(is_code(&empty, codes::INVALID), "{empty:?}");
    let ghost_plan = client
        .output_append(PlanId::new_v7(), "x".to_owned(), None, None)
        .await;
    assert!(is_code(&ghost_plan, codes::NOT_FOUND), "{ghost_plan:?}");
    let ghost_task = client
        .output_append(plan.id, "x".to_owned(), Some(TaskId::new_v7()), None)
        .await;
    assert!(is_code(&ghost_task, codes::NOT_FOUND), "{ghost_task:?}");
    Ok(())
}

#[tokio::test]
async fn a_claim_delivers_each_message_once_steers_first() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 1).await?;
    let run = client
        .run_register(plan.id, Some("opus".to_owned()), Some("b".to_owned()), None)
        .await?;

    let queued = client
        .message_post(plan.id, MessageKind::Queue, "then this".to_owned())
        .await?;
    assert_eq!(
        (queued.status, queued.delivered_at),
        (MessageStatus::Pending, None)
    );
    client
        .message_post(plan.id, MessageKind::Steer, "stop that".to_owned())
        .await?;
    client
        .message_post(plan.id, MessageKind::Queue, "and this".to_owned())
        .await?;

    // A second client claims at the same moment as the first: between them, each message once.
    let other = otd.tcp().await?;
    let (mine, theirs) = tokio::join!(
        client.message_claim(plan.id, Some(run.id), Some(tasks[0].id)),
        other.message_claim(plan.id, None, None),
    );
    let (mine, theirs) = (mine?, theirs?);
    assert_eq!(mine.len() + theirs.len(), 3);
    let winner = if mine.is_empty() { &theirs } else { &mine };
    assert_eq!(
        winner.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(),
        ["stop that", "then this", "and this"],
        "steers first, then oldest first"
    );
    assert!(
        winner
            .iter()
            .all(|m| m.status == MessageStatus::Delivered && m.delivered_at.is_some())
    );
    if !mine.is_empty() {
        assert!(mine.iter().all(|m| {
            m.delivered_to_run_id == Some(run.id) && m.delivered_to_task_id == Some(tasks[0].id)
        }));
    }
    assert!(
        client.message_claim(plan.id, None, None).await?.is_empty(),
        "nothing left"
    );

    // The plan's next message goes to its next claim.
    client
        .message_post(plan.id, MessageKind::Steer, "one more".to_owned())
        .await?;
    assert_eq!(
        client
            .message_claim(plan.id, Some(run.id), None)
            .await?
            .len(),
        1
    );

    let blank = client
        .message_post(plan.id, MessageKind::Steer, "  ".to_owned())
        .await;
    assert!(is_code(&blank, codes::INVALID), "{blank:?}");
    let ghost = client
        .message_post(PlanId::new_v7(), MessageKind::Steer, "x".to_owned())
        .await;
    assert!(is_code(&ghost, codes::NOT_FOUND), "{ghost:?}");
    let ghost_run = client
        .message_claim(plan.id, Some(RunId::new_v7()), None)
        .await;
    assert!(is_code(&ghost_run, codes::NOT_FOUND), "{ghost_run:?}");
    Ok(())
}
