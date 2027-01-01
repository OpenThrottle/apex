//! `get_task_outcomes` (plan 01a28f12) on seeded attempts and turns: the store writes them before
//! `otd` opens the file, then the tool reads the aggregate through the daemon. A cost the driver
//! did not report stays out of the totals and the median, never counted as $0.

use std::collections::BTreeSet;
use std::path::Path;

use ot_client::domain::{
    AttemptEnding, NewPlan, NewRepository, NewTask, NewTaskAttempt, NewTaskTurn, PlanId, RunId,
    RunStatus, TaskAttemptFinish, TaskAttemptKind, TaskCheckOutcome, TaskTurnKind, TurnOutcome,
    TurnTokens, UnixMillis,
};
use ot_store::{NewRun, Store};
use serde_json::{Value, json};

use crate::session::{Daemon, Session, connect};

/// One task worked once in its own run: its first pass, its turns as `(kind, cost, turns)`, and
/// how its gate ended.
struct Seed<'a> {
    plan_id: PlanId,
    driver: &'a str,
    model: Option<&'a str>,
    category: &'a str,
    turns: &'a [(TaskTurnKind, Option<f64>, Option<u32>)],
    check: TaskCheckOutcome,
}

async fn seed(store: &Store, seed: Seed<'_>) -> anyhow::Result<()> {
    let task_id = store.create_task(NewTask::new(seed.plan_id, "t")).await?.id;
    let run_id = RunId::new_v7();
    let mut tx = store.begin().await?;
    store
        .create_run_in(
            &mut tx,
            NewRun {
                id: run_id,
                plan_id: seed.plan_id,
                driver: seed.driver.to_owned(),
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
        .begin_task_session(seed.plan_id, task_id, seed.model)
        .await?
        .id;
    store
        .begin_task_attempt(NewTaskAttempt {
            session_id,
            run_id,
            kind: TaskAttemptKind::Task,
            round_id: None,
            driver: seed.driver.to_owned(),
            model: seed.model.map(str::to_owned),
            effort: None,
            category: seed.category.to_owned(),
        })
        .await?;
    for &(kind, cost_usd, turns) in seed.turns {
        store
            .record_task_turn(NewTaskTurn {
                run_id,
                task_id,
                attempt_id: Some(session_id),
                kind,
                candidate: None,
                driver: seed.driver.to_owned(),
                model: seed.model.map(str::to_owned),
                effort: None,
                agent_session_id: Some("agent-session".to_owned()),
                outcome: TurnOutcome::Success,
                turns,
                tokens: Some(TurnTokens {
                    input: 10,
                    output: 5,
                    cache_read: 0,
                    cache_write: 0,
                }),
                cost_usd,
                started_at: UnixMillis::now(),
                duration_ms: 1_000,
                check: None,
            })
            .await?;
    }
    store
        .finish_task_attempt(
            session_id,
            TaskAttemptFinish {
                ending: AttemptEnding::Committed,
                check_outcome: Some(seed.check),
                winner_candidate: None,
                model: None,
                agent_ms: 1_000,
                validation_ms: 0,
            },
        )
        .await?;
    Ok(())
}

/// Two tasks of a plan in the repository on `opus` (one green first time, one after a fix), and
/// one of a plan outside it on Codex, which reports no cost and no model, whose gate failed.
/// Returns the repository's id.
async fn seed_all(db: &Path) -> anyhow::Result<String> {
    let store = Store::open(db).await?;
    let repository = store
        .register_repository(NewRepository {
            name: "widgets".to_owned(),
            remote_url: Some("git@github.com:acme/widgets.git".to_owned()),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let plan = |repository_id: Option<String>| NewPlan {
        title: "p".to_owned(),
        author: "visormatt".to_owned(),
        category: "implementation".to_owned(),
        repository_id,
        ..NewPlan::default()
    };
    let inside = store
        .create_plan(plan(Some(repository.id.to_string())))
        .await?
        .id;
    let outside = store.create_plan(plan(None)).await?.id;
    seed(
        &store,
        Seed {
            plan_id: inside,
            driver: "claude",
            model: Some("opus"),
            category: "implementation",
            turns: &[
                (TaskTurnKind::Task, Some(1.0), Some(10)),
                (TaskTurnKind::CommitFix, Some(0.5), Some(2)),
            ],
            check: TaskCheckOutcome::Passed,
        },
    )
    .await?;
    seed(
        &store,
        Seed {
            plan_id: inside,
            driver: "claude",
            model: Some("opus"),
            category: "implementation",
            turns: &[
                (TaskTurnKind::Task, Some(3.0), Some(20)),
                (TaskTurnKind::ValidationFix, Some(1.0), Some(6)),
            ],
            check: TaskCheckOutcome::PassedAfterFix,
        },
    )
    .await?;
    seed(
        &store,
        Seed {
            plan_id: outside,
            driver: "codex",
            model: None,
            category: "bugfix",
            turns: &[(TaskTurnKind::Task, None, None)],
            check: TaskCheckOutcome::Failed,
        },
    )
    .await?;
    drop(store);
    Ok(repository.id.to_string())
}

fn group(list: &Value, key: Value) -> anyhow::Result<&Value> {
    list.as_array()
        .and_then(|groups| groups.iter().find(|g| g["key"] == key))
        .ok_or_else(|| anyhow::anyhow!("no group {key} in {list}"))
}

#[tokio::test]
async fn get_task_outcomes_aggregates_seeded_tasks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let repository = seed_all(&root.join("otd.db")).await?;
    let daemon = Daemon::start(&root).await?;
    let running = connect(&daemon.socket, &root).await?;
    let mut s = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };

    let all = s.ok("get_task_outcomes", json!({})).await?;
    let summary = &all["taskOutcomes"];
    let totals = &summary["totals"];
    assert_eq!(totals["tasks"], json!(3), "{all}");
    // $1.50 and $4.00 known; the Codex task's cost is unknown, not $0.
    assert_eq!(totals["totalCostUsd"], json!(5.5), "{all}");
    assert_eq!(totals["medianCostUsd"], json!(2.75), "{all}");
    assert_eq!(totals["tasksWithoutCost"], json!(1), "{all}");
    assert_eq!(totals["unknownCostTurns"], json!(1), "{all}");
    assert_eq!(totals["medianTurns"], json!(19.0), "{all}");
    assert_eq!(totals["tasksWithoutTurns"], json!(1), "{all}");
    assert_eq!(
        totals["gate"],
        json!({ "passedFirstTime": 1, "passedAfterFix": 1, "failed": 1, "unchecked": 0 }),
        "{all}"
    );
    assert!(totals["medianWallMs"].is_number(), "{all}");

    let opus = group(&summary["models"], json!("opus"))?;
    assert_eq!(opus["tasks"], json!(2));
    assert_eq!(opus["gateShare"]["passedFirstTime"], json!(0.5));
    let unknown = group(&summary["models"], Value::Null)?;
    assert_eq!(unknown["tasks"], json!(1));
    assert_eq!(unknown["totalCostUsd"], Value::Null, "unknown, never $0");
    assert_eq!(unknown["medianCostUsd"], Value::Null);
    assert_eq!(unknown["gateShare"]["failed"], json!(1.0));
    let bugfix = group(&summary["categories"], json!("bugfix"))?;
    assert_eq!(bugfix["tasks"], json!(1));
    assert_eq!(
        group(&summary["categories"], json!("implementation"))?["tasks"],
        json!(2)
    );

    let inside = s
        .ok("get_task_outcomes", json!({ "repositoryId": repository }))
        .await?;
    assert_eq!(
        inside["taskOutcomes"]["totals"]["tasks"],
        json!(2),
        "{inside}"
    );
    assert_eq!(inside["taskOutcomes"]["repository"], json!(repository));

    let bad = s
        .err("get_task_outcomes", json!({ "repositoryId": "nope" }))
        .await?;
    assert!(bad.contains("repositoryId"), "{bad}");
    running.cancel().await?;
    Ok(())
}
