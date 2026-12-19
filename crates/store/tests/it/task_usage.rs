//! Per-task usage (plan 01a28f12): attempts and turns written, read back, and an unreported cost
//! or token count kept as null, never 0.

use ot_api::domain::{
    AttemptEnding, NewPlan, NewTask, NewTaskAttempt, NewTaskTurn, PlanId, RunId, RunStatus,
    SessionId, TaskAttemptFinish, TaskAttemptKind, TaskCheckOutcome, TaskId, TaskTurnKind,
    TurnCheck, TurnOutcome, TurnTokens, UnixMillis,
};
use ot_store::{NewRun, Store, StoreError};

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    plan_id: PlanId,
    task_id: TaskId,
    run_id: RunId,
    session_id: SessionId,
}

async fn fixture() -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "implementation".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let task_id = store.create_task(NewTask::new(plan.id, "t")).await?.id;
    let run_id = RunId::new_v7();
    let mut tx = store.begin().await?;
    store
        .create_run_in(
            &mut tx,
            NewRun {
                id: run_id,
                plan_id: plan.id,
                driver: "claude".to_owned(),
                model: None,
                branch: None,
                status: RunStatus::InProgress,
                job_id: None,
                loop_id: None,
            },
        )
        .await?;
    tx.commit().await?;
    let session_id = store
        .begin_task_session(plan.id, task_id, Some("opus"))
        .await?
        .id;
    Ok(Fixture {
        _dir: dir,
        store,
        plan_id: plan.id,
        task_id,
        run_id,
        session_id,
    })
}

fn attempt(f: &Fixture) -> NewTaskAttempt {
    NewTaskAttempt {
        session_id: f.session_id,
        run_id: f.run_id,
        kind: TaskAttemptKind::Task,
        round_id: None,
        driver: "claude".to_owned(),
        model: None,
        effort: Some("high".to_owned()),
        category: "implementation".to_owned(),
    }
}

fn turn(f: &Fixture, kind: TaskTurnKind) -> NewTaskTurn {
    NewTaskTurn {
        run_id: f.run_id,
        task_id: f.task_id,
        attempt_id: Some(f.session_id),
        kind,
        candidate: None,
        driver: "claude".to_owned(),
        model: Some("opus".to_owned()),
        effort: Some("high".to_owned()),
        agent_session_id: Some("agent-1".to_owned()),
        outcome: TurnOutcome::Success,
        turns: Some(12),
        tokens: Some(TurnTokens {
            input: 100,
            output: 50,
            cache_read: 4000,
            cache_write: 300,
        }),
        cost_usd: Some(0.42),
        started_at: UnixMillis(1_000),
        duration_ms: 90_000,
        check: Some(TurnCheck::Failed),
    }
}

#[tokio::test]
async fn an_attempt_and_its_turns_are_written_and_read_back() -> anyhow::Result<()> {
    let f = fixture().await?;
    let begun = f.store.begin_task_attempt(attempt(&f)).await?;
    assert_eq!(begun.plan_id, f.plan_id);
    assert_eq!(begun.task_id, f.task_id);
    assert_eq!(begun.ending, None);
    assert_eq!(begun.ended_at, None);
    assert_eq!(begun.model, None);

    let first = f
        .store
        .record_task_turn(turn(&f, TaskTurnKind::Task))
        .await?;
    let mut fix = turn(&f, TaskTurnKind::ValidationFix);
    fix.started_at = UnixMillis(2_000);
    fix.check = Some(TurnCheck::Passed);
    f.store.record_task_turn(fix).await?;

    let finished = f
        .store
        .finish_task_attempt(
            f.session_id,
            TaskAttemptFinish {
                ending: AttemptEnding::Committed,
                check_outcome: Some(TaskCheckOutcome::PassedAfterFix),
                winner_candidate: None,
                model: Some("opus".to_owned()),
                agent_ms: 120_000,
                validation_ms: 30_000,
            },
        )
        .await?;
    assert_eq!(finished.ending, Some(AttemptEnding::Committed));
    assert_eq!(
        finished.check_outcome,
        Some(TaskCheckOutcome::PassedAfterFix)
    );
    assert_eq!(finished.model.as_deref(), Some("opus"));
    assert_eq!(finished.agent_ms, 120_000);
    assert!(finished.ended_at.is_some());
    assert_eq!(
        f.store.task_attempts_of_run(f.run_id).await?,
        vec![finished]
    );

    // An attempt ends once.
    let again = f
        .store
        .finish_task_attempt(
            f.session_id,
            TaskAttemptFinish {
                ending: AttemptEnding::Blocked,
                check_outcome: None,
                winner_candidate: None,
                model: None,
                agent_ms: 0,
                validation_ms: 0,
            },
        )
        .await;
    assert!(matches!(again, Err(StoreError::Invalid(_))));

    let turns = f.store.task_turns_of_task(f.task_id).await?;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0], first);
    assert_eq!(turns[0].tokens.map(|t| t.cache_read), Some(4000));
    assert_eq!(turns[0].cost_usd, Some(0.42));
    assert_eq!(turns[1].kind, TaskTurnKind::ValidationFix);
    assert_eq!(turns[1].check, Some(TurnCheck::Passed));
    assert_eq!(f.store.task_turns_of_run(f.run_id).await?, turns);
    Ok(())
}

#[tokio::test]
async fn an_unreported_cost_turns_and_tokens_stay_null() -> anyhow::Result<()> {
    let f = fixture().await?;
    f.store.begin_task_attempt(attempt(&f)).await?;
    let mut unreported = turn(&f, TaskTurnKind::Task);
    unreported.outcome = TurnOutcome::Error;
    unreported.turns = None;
    unreported.tokens = None;
    unreported.cost_usd = None;
    unreported.agent_session_id = None;
    unreported.check = None;
    f.store.record_task_turn(unreported).await?;

    let read = f.store.task_turns_of_task(f.task_id).await?;
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].cost_usd, None);
    assert_eq!(read[0].turns, None);
    assert_eq!(read[0].tokens, None);
    assert_eq!(read[0].check, None);

    // Null in the row itself, not a 0 the read turned back into None.
    let (cost, input): (Option<f64>, Option<i64>) =
        sqlx::query_as("SELECT cost_usd, input FROM task_turns WHERE id = ?1")
            .bind(read[0].id)
            .fetch_one(f.store.pool())
            .await?;
    assert_eq!((cost, input), (None, None));

    // The validation that followed it is written once it ran; an unknown turn is refused.
    f.store
        .set_task_turn_check(read[0].id, TurnCheck::Passed)
        .await?;
    let read = f.store.task_turns_of_task(f.task_id).await?;
    assert_eq!(read[0].check, Some(TurnCheck::Passed));
    assert!(matches!(
        f.store
            .set_task_turn_check(read[0].id + 1, TurnCheck::Failed)
            .await,
        Err(StoreError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_final_fix_turn_has_no_attempt_and_others_must() -> anyhow::Result<()> {
    let f = fixture().await?;
    f.store.begin_task_attempt(attempt(&f)).await?;

    let mut final_fix = turn(&f, TaskTurnKind::FinalFix);
    final_fix.attempt_id = None;
    assert!(
        f.store
            .record_task_turn(final_fix)
            .await?
            .attempt_id
            .is_none()
    );

    let mut orphan = turn(&f, TaskTurnKind::Task);
    orphan.attempt_id = None;
    assert!(matches!(
        f.store.record_task_turn(orphan).await,
        Err(StoreError::Invalid(_))
    ));

    let mut candidate = turn(&f, TaskTurnKind::RaceCandidate);
    candidate.candidate = None;
    assert!(matches!(
        f.store.record_task_turn(candidate).await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[tokio::test]
async fn an_attempt_needs_its_work_session_and_a_review_its_round() -> anyhow::Result<()> {
    let f = fixture().await?;
    let mut unknown = attempt(&f);
    unknown.session_id = SessionId::new_v7();
    assert!(matches!(
        f.store.begin_task_attempt(unknown).await,
        Err(StoreError::NotFound("session"))
    ));

    let mut review = attempt(&f);
    review.kind = TaskAttemptKind::Review;
    assert!(matches!(
        f.store.begin_task_attempt(review).await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}
