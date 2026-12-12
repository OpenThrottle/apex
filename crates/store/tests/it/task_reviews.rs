//! A task's recorded commits and the draft comments on them (migration 0085).

use anyhow::Context;
use ot_api::domain::LoopOverrides;
use ot_store::domain::{
    MAX_TASK_REVIEW_COMMENT_BYTES, MessageKind, NewPlan, NewRepository, NewTask,
    NewTaskReviewComment, PlanPatch, RepositoryId, ReviewSide, RunStatus, Task, TaskId, TaskPatch,
    TaskReviewCommentId, TaskReviewState, WorkStatus,
};
use ot_store::{Change, NewLoop, PlanPageQuery, Store, StoreError};

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    task: Task,
    repository: RepositoryId,
}

async fn fixture() -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let plan = store
        .create_plan(NewPlan {
            title: "Review".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let task = store.create_task(NewTask::new(plan.id, "Do it")).await?;
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id;
    Ok(Fixture {
        _dir: dir,
        store,
        task,
        repository,
    })
}

fn draft(body: &str) -> NewTaskReviewComment {
    NewTaskReviewComment {
        commit_sha: "a".repeat(40),
        path: "src/lib.rs".to_owned(),
        side: ReviewSide::New,
        line: 12,
        line_text: "    let x = 1;".to_owned(),
        body: body.to_owned(),
    }
}

#[tokio::test]
async fn a_commit_is_recorded_once_and_in_order() -> anyhow::Result<()> {
    let f = fixture().await?;
    let (one, two) = ("1".repeat(40), "2".repeat(40));
    for sha in [&one, &two, &one] {
        f.store
            .record_task_commit(f.task.plan_id, f.task.id, None, f.repository, sha)
            .await?;
    }
    let shas: Vec<String> = f
        .store
        .task_commits(f.task.id)
        .await?
        .into_iter()
        .map(|c| c.sha)
        .collect();
    assert_eq!(shas, [one, two]);
    let stray = f
        .store
        .record_task_commit(
            f.task.plan_id,
            TaskId::new_v7(),
            None,
            f.repository,
            &"3".repeat(40),
        )
        .await;
    assert!(matches!(stray, Err(StoreError::NotFound("task"))));
    f.store.delete_task(f.task.id).await?;
    assert!(f.store.task_commits(f.task.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_draft_is_written_changed_and_deleted_and_each_is_announced() -> anyhow::Result<()> {
    let f = fixture().await?;
    let mut changes = f.store.subscribe_changes();
    let first = f
        .store
        .add_task_review_comment(f.task.id, &draft("  Why?  "))
        .await?;
    assert_eq!(first.body, "Why?");
    assert!(first.round_id.is_none(), "a draft");
    assert_eq!((first.side, first.line), (ReviewSide::New, 12));
    assert_eq!(first.line_text, "    let x = 1;");
    let second = f
        .store
        .add_task_review_comment(f.task.id, &draft("Second"))
        .await?;
    let edited = f
        .store
        .update_task_review_comment(first.id, "Why one?")
        .await?;
    assert_eq!(edited.body, "Why one?");
    assert_eq!(
        f.store.task_review_comments(f.task.id).await?,
        [edited, second.clone()],
        "an edit keeps its place"
    );
    f.store.delete_task_review_comment(first.id).await?;
    assert_eq!(f.store.task_review_comments(f.task.id).await?, [second]);
    for _ in 0..4 {
        let heard = changes.recv().await?;
        assert_eq!(heard.change, Change::TaskReviewChanged(f.task.id));
    }
    // It replays to a client that was away.
    let replayed = f.store.changes_after(0, 100).await?;
    assert_eq!(
        replayed
            .iter()
            .filter(|e| e.change == Change::TaskReviewChanged(f.task.id))
            .count(),
        4
    );
    Ok(())
}

#[tokio::test]
async fn a_comment_that_makes_no_sense_is_refused() -> anyhow::Result<()> {
    let f = fixture().await?;
    let bad = [
        draft("  \n"),
        NewTaskReviewComment {
            commit_sha: "abc".to_owned(),
            ..draft("x")
        },
        NewTaskReviewComment {
            path: String::new(),
            ..draft("x")
        },
        NewTaskReviewComment {
            line: 0,
            ..draft("x")
        },
    ];
    for comment in bad {
        let refused = f.store.add_task_review_comment(f.task.id, &comment).await;
        assert!(
            matches!(refused, Err(StoreError::Invalid(_))),
            "{comment:?}"
        );
    }
    let no_task = f
        .store
        .add_task_review_comment(TaskId::new_v7(), &draft("x"))
        .await;
    assert!(matches!(no_task, Err(StoreError::NotFound(_))));
    let gone = TaskReviewCommentId::new_v7();
    assert!(matches!(
        f.store.update_task_review_comment(gone, "x").await,
        Err(StoreError::NotFound("comment"))
    ));
    Ok(())
}

#[tokio::test]
async fn a_comment_is_bounded_and_its_quoted_line_is_cut() -> anyhow::Result<()> {
    let f = fixture().await?;
    let longest = "x".repeat(MAX_TASK_REVIEW_COMMENT_BYTES);
    let kept = f
        .store
        .add_task_review_comment(f.task.id, &draft(&format!("  {longest}  ")))
        .await?;
    assert_eq!(kept.body.len(), MAX_TASK_REVIEW_COMMENT_BYTES);

    let too_long = format!("{longest}y");
    let refused = f
        .store
        .add_task_review_comment(f.task.id, &draft(&too_long))
        .await;
    let Err(StoreError::Invalid(why)) = refused else {
        anyhow::bail!("a comment over the bound was not refused: {refused:?}");
    };
    assert!(why.contains("at most 16 KiB"), "{why}");
    let refused = f.store.update_task_review_comment(kept.id, &too_long).await;
    assert!(
        matches!(refused, Err(StoreError::Invalid(_))),
        "{refused:?}"
    );
    assert_eq!(f.store.task_review_comments(f.task.id).await?, vec![kept]);

    // A minified line is quoted cut, never mid-character, and the comment is still written.
    let wide = "é".repeat(MAX_TASK_REVIEW_COMMENT_BYTES);
    let quoted = f
        .store
        .add_task_review_comment(
            f.task.id,
            &NewTaskReviewComment {
                line_text: wide.clone(),
                ..draft("Too long a line")
            },
        )
        .await?;
    assert_eq!(quoted.line_text.len(), MAX_TASK_REVIEW_COMMENT_BYTES);
    assert!(wide.starts_with(&quoted.line_text));
    Ok(())
}

#[tokio::test]
async fn a_sent_comment_is_history_and_a_task_has_one_open_round() -> anyhow::Result<()> {
    let f = fixture().await?;
    let comment = f
        .store
        .add_task_review_comment(f.task.id, &draft("Why?"))
        .await?;
    let round = async |state: &str, id: &str| {
        sqlx::query(
            "INSERT INTO task_reviews (id, plan_id, task_id, state, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, 1, CASE WHEN ?4 IN ('ADDRESSED', 'APPROVED') THEN 2 END)",
        )
        .bind(id)
        .bind(f.task.plan_id.to_string())
        .bind(f.task.id.to_string())
        .bind(state)
        .execute(f.store.pool())
        .await
    };
    let id = TaskReviewCommentId::new_v7().to_string();
    round("CHANGES_REQUESTED", &id).await?;
    let another = TaskReviewCommentId::new_v7().to_string();
    assert!(round("AWAITING", &another).await.is_err(), "one open round");
    round("ADDRESSED", &another).await?;
    sqlx::query("UPDATE task_review_comments SET round_id = ?1")
        .bind(&id)
        .execute(f.store.pool())
        .await?;
    assert!(matches!(
        f.store.update_task_review_comment(comment.id, "x").await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        f.store.delete_task_review_comment(comment.id).await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_batch_is_one_steer_only_its_own_task_can_claim() -> anyhow::Result<()> {
    let f = fixture().await?;
    let (plan, id) = (f.task.plan_id, f.task.id);
    let other = f.store.create_task(NewTask::new(plan, "Another")).await?;
    f.store
        .update_task(id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    let empty = f.store.send_task_review(id, &[]).await;
    assert!(matches!(empty, Err(StoreError::Invalid(_))), "{empty:?}");

    let on = |path: &str, line, body: &str| NewTaskReviewComment {
        path: path.to_owned(),
        line,
        ..draft(body)
    };
    for comment in [
        on("z.rs", 1, "third"),
        on("a.rs", 9, "second"),
        on("a.rs", 2, "first"),
    ] {
        f.store.add_task_review_comment(id, &comment).await?;
    }
    let sha = "a".repeat(40);
    let order = ["a.rs", "z.rs"].map(|path| (sha.clone(), path.to_owned()));
    let round = f.store.send_task_review(id, &order).await?;
    assert_eq!(round.state, TaskReviewState::ChangesRequested);
    let comments = f.store.task_review_comments(id).await?;
    assert!(comments.iter().all(|c| c.round_id == Some(round.id)));
    let task = f.store.get_task(id).await?.context("no task")?;
    assert_eq!(task.status, WorkStatus::Pending);
    assert_eq!(task.review.map(|r| r.round_id), Some(round.id));
    let next = f.store.next_task(plan).await?.task.context("no next")?;
    assert_eq!((next.id, next.review), (id, task.review));

    // Another draft may be written, and not sent before the agent answers.
    f.store.add_task_review_comment(id, &draft("more")).await?;
    let again = f.store.send_task_review(id, &order).await;
    assert!(matches!(again, Err(StoreError::Invalid(_))), "{again:?}");

    assert!(f.store.claim_messages(plan, None, None).await?.is_empty());
    let others = f.store.claim_messages(plan, None, Some(other.id)).await?;
    assert!(others.is_empty(), "{others:?}");
    let claimed = f.store.claim_messages(plan, None, Some(id)).await?;
    let [message] = claimed.as_slice() else {
        anyhow::bail!("expected one message: {claimed:?}");
    };
    assert_eq!(Some(message.id), round.message_id);
    assert_eq!(message.kind, MessageKind::Steer);
    assert_eq!(message.task_id, Some(id));
    let bodies: Vec<&str> = message
        .body
        .lines()
        .filter(|line| ["first", "second", "third"].contains(line))
        .collect();
    assert_eq!(bodies, ["first", "second", "third"], "{}", message.body);
    Ok(())
}

#[tokio::test]
async fn a_turn_at_the_gate_is_approved_once_and_by_hand_too() -> anyhow::Result<()> {
    let f = fixture().await?;
    let id = f.task.id;
    let run = f
        .store
        .register_run(f.task.plan_id, "claude".to_owned(), None, None)
        .await?;
    let mut changes = f.store.subscribe_changes();
    let left = f
        .store
        .finish_task_turn(id, run.id, "Did it.", true)
        .await?;
    assert_eq!(left.map(|r| r.state), Some(TaskReviewState::Awaiting));
    assert_eq!(changes.recv().await?.change, Change::TaskReviewChanged(id));
    let task = f.store.get_task(id).await?.context("no task")?;
    assert_eq!(task.status, WorkStatus::InProgress);
    assert_eq!(task.summary.as_deref(), Some("Did it."));
    let page = f
        .store
        .query_plans(PlanPageQuery {
            limit: 10,
            ..PlanPageQuery::default()
        })
        .await?;
    assert_eq!(page.items[0].in_review, [id]);

    f.store
        .update_task(id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    let rounds = f.store.task_review_rounds(id).await?;
    assert_eq!(rounds[0].state, TaskReviewState::Approved);
    assert!(rounds[0].resolved_at.is_some());
    assert!(f.store.approve_task_review(id).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_run_finishes_only_with_no_task_open() -> anyhow::Result<()> {
    let f = fixture().await?;
    let run = f
        .store
        .register_run(f.task.plan_id, "claude".to_owned(), None, None)
        .await?;
    assert!(!f.store.begin_run_finishing(run.id).await?);
    assert_eq!(f.store.task_review_send_refusal(f.task.id).await?, None);
    f.store
        .finish_task_turn(f.task.id, run.id, "Did it.", false)
        .await?;
    assert!(f.store.begin_run_finishing(run.id).await?);
    let refusal = f.store.task_review_send_refusal(f.task.id).await?;
    assert!(refusal.is_some_and(|why| why.contains("finishing")));
    // A run that failed without shipping leaves its tasks open to review.
    f.store
        .settle_run(
            run.id,
            RunStatus::Failed,
            None,
            None,
            None,
            Some("no forge"),
        )
        .await?;
    assert_eq!(f.store.task_review_send_refusal(f.task.id).await?, None);
    Ok(())
}

#[tokio::test]
async fn an_answer_to_a_round_the_user_closed_leaves_the_task_be() -> anyhow::Result<()> {
    let f = fixture().await?;
    let id = f.task.id;
    let run = f
        .store
        .register_run(f.task.plan_id, "claude".to_owned(), None, None)
        .await?;
    f.store.add_task_review_comment(id, &draft("Why?")).await?;
    let round = f.store.send_task_review(id, &[]).await?;
    f.store
        .update_task(id, TaskPatch::status(WorkStatus::Canceled))
        .await?;
    let left = f
        .store
        .answer_task_review(id, round.id, run.id, "Done.", true)
        .await?;
    assert_eq!(left, None);
    let task = f.store.get_task(id).await?.context("no task")?;
    assert_eq!(task.status, WorkStatus::Canceled);
    Ok(())
}

#[tokio::test]
async fn a_loop_at_the_gate_lets_the_mac_sleep() -> anyhow::Result<()> {
    let f = fixture().await?;
    let run = f
        .store
        .register_run(f.task.plan_id, "claude".to_owned(), None, None)
        .await?;
    f.store
        .create_loop(NewLoop {
            plan_id: f.task.plan_id,
            parent_loop_id: None,
            overrides: LoopOverrides::default(),
            access_cap: None,
        })
        .await?;
    sqlx::query("UPDATE loops SET state = 'RUNNING'")
        .execute(f.store.pool())
        .await?;
    assert!(f.store.loops_working().await?);
    f.store
        .finish_task_turn(f.task.id, run.id, "Did it.", true)
        .await?;
    assert!(!f.store.loops_working().await?, "it waits for the user");
    f.store
        .add_task_review_comment(f.task.id, &draft("No."))
        .await?;
    f.store.send_task_review(f.task.id, &[]).await?;
    assert!(f.store.loops_working().await?, "the fix is work");
    Ok(())
}

#[tokio::test]
async fn a_fix_turn_that_completes_its_own_task_goes_back_to_review() -> anyhow::Result<()> {
    let f = fixture().await?;
    let id = f.task.id;
    let run = f
        .store
        .register_run(f.task.plan_id, "claude".to_owned(), None, None)
        .await?;
    f.store
        .finish_task_turn(id, run.id, "Did it.", true)
        .await?;
    f.store.add_task_review_comment(id, &draft("Why?")).await?;
    let round = f.store.send_task_review(id, &[]).await?;
    // The agent marks its own task done during the fix turn.
    f.store
        .update_task(id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    let left = f
        .store
        .answer_task_review(id, round.id, run.id, "Fixed.", true)
        .await?;
    assert_eq!(left.map(|r| r.state), Some(TaskReviewState::Awaiting));
    let task = f.store.get_task(id).await?.context("no task")?;
    assert_eq!(task.status, WorkStatus::InProgress);
    assert!(task.in_review());
    let rounds = f.store.task_review_rounds(id).await?;
    let answered = rounds
        .iter()
        .find(|r| r.id == round.id)
        .context("no round")?;
    assert_eq!(answered.state, TaskReviewState::Addressed);
    assert_eq!(answered.reply.as_deref(), Some("Fixed."));
    assert!(f.store.approve_task_review(id).await.is_ok());
    Ok(())
}

#[tokio::test]
async fn send_reopens_a_completed_task_and_its_plan_and_announces_both() -> anyhow::Result<()> {
    let f = fixture().await?;
    let (plan, id) = (f.task.plan_id, f.task.id);
    f.store
        .update_task(id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    let patch = PlanPatch {
        status: Some(WorkStatus::Completed),
        ..PlanPatch::default()
    };
    f.store.update_plan(plan, patch).await?;
    f.store.add_task_review_comment(id, &draft("Why?")).await?;
    let mut changes = f.store.subscribe_changes();
    let mut statuses = f.store.subscribe();
    f.store.send_task_review(id, &[]).await?;

    let reopened = f.store.get_plan(plan).await?.context("no plan")?;
    assert_eq!(reopened.status, WorkStatus::Pending);
    assert_eq!(reopened.completed_at, None);
    let task = f.store.get_task(id).await?.context("no task")?;
    assert_eq!(task.status, WorkStatus::Pending);
    assert_eq!(statuses.recv().await?.status, WorkStatus::Pending);
    let heard = [changes.recv().await?.change, changes.recv().await?.change];
    assert!(
        heard.contains(&Change::PlanStatusChanged(plan)),
        "{heard:?}"
    );
    assert!(heard.contains(&Change::TaskReviewChanged(id)), "{heard:?}");
    let replayed = f.store.changes_after(0, 100).await?;
    assert!(
        replayed
            .iter()
            .any(|e| e.change == Change::PlanStatusChanged(plan)),
        "a client that was away hears of the reopen"
    );
    Ok(())
}

#[tokio::test]
async fn send_leaves_a_plan_that_was_not_completed_unannounced() -> anyhow::Result<()> {
    let f = fixture().await?;
    let (plan, id) = (f.task.plan_id, f.task.id);
    f.store
        .update_task(id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    f.store.add_task_review_comment(id, &draft("Why?")).await?;
    f.store.send_task_review(id, &[]).await?;
    let replayed = f.store.changes_after(0, 100).await?;
    assert!(
        !replayed
            .iter()
            .any(|e| e.change == Change::PlanStatusChanged(plan)),
        "{replayed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn send_does_not_reopen_a_task_that_was_dropped() -> anyhow::Result<()> {
    for dropped in [
        WorkStatus::Canceled,
        WorkStatus::Skipped,
        WorkStatus::Promoted,
    ] {
        let f = fixture().await?;
        let (plan, id) = (f.task.plan_id, f.task.id);
        f.store.update_task(id, TaskPatch::status(dropped)).await?;
        let patch = PlanPatch {
            status: Some(WorkStatus::Completed),
            ..PlanPatch::default()
        };
        f.store.update_plan(plan, patch).await?;
        f.store.add_task_review_comment(id, &draft("Why?")).await?;
        let refusal = f.store.task_review_send_refusal(id).await?;
        assert!(refusal.is_some(), "{dropped:?}");
        let sent = f.store.send_task_review(id, &[]).await;
        assert!(matches!(sent, Err(StoreError::Invalid(_))), "{sent:?}");
        let task = f.store.get_task(id).await?.context("no task")?;
        assert_eq!(task.status, dropped);
        assert_eq!(task.review, None);
        let plan = f.store.get_plan(plan).await?.context("no plan")?;
        assert_eq!(plan.status, WorkStatus::Completed, "{dropped:?}");
        let drafts = f.store.task_review_comments(id).await?;
        assert!(drafts.iter().all(|c| c.round_id.is_none()), "still drafts");
    }
    Ok(())
}
