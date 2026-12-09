//! Migration 0070 replaces the single loop queue with loops and chains: every plan with runs gets
//! one loop holding them all, shaped by its latest run, and the queue's row and entries become a
//! chain named "Queue" with the same settings and entries.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{ChainEntryState, ChainState, LoopState, OnFailure, PlanId};
use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

/// A `chain_entries` row: chain, plan, position, state, loop and run.
type EntryRow = (String, String, i64, String, Option<String>, Option<String>);

const DONE_PLAN: &str = "01a25266-0000-7000-8000-0000000000f1";
const FAILED_PLAN: &str = "01a25266-0000-7000-8000-0000000000f2";
const QUEUED_PLAN: &str = "01a25266-0000-7000-8000-0000000000f3";
const OLD_RUN: &str = "01a25266-0000-7000-8000-0000000000e1";
const NEW_RUN: &str = "01a25266-0000-7000-8000-0000000000e2";
const FAILED_RUN: &str = "01a25266-0000-7000-8000-0000000000e3";

#[tokio::test]
async fn the_queue_becomes_a_chain_and_runs_get_loops() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("t.db");
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(69, &pool).await?;
    for plan in [DONE_PLAN, FAILED_PLAN, QUEUED_PLAN] {
        sqlx::query(
            "INSERT INTO plans (id, title, author, category, created_at, updated_at)
             VALUES (?1, 'p', 'me', 'feature', 1, 1)",
        )
        .bind(plan)
        .execute(&pool)
        .await?;
    }
    for (id, plan, status, created, reason) in [
        (OLD_RUN, DONE_PLAN, "FAILED", 10, Some("first try")),
        (NEW_RUN, DONE_PLAN, "COMPLETED", 20, None),
        (FAILED_RUN, FAILED_PLAN, "FAILED", 30, Some("tests failed")),
    ] {
        sqlx::query(
            "INSERT INTO plan_runs
                 (id, plan_id, driver, status, created_at, updated_at, settled_at, settled_reason)
             VALUES (?1, ?2, 'stub', ?3, ?4, ?4, ?4, ?5)",
        )
        .bind(id)
        .bind(plan)
        .bind(status)
        .bind(created)
        .bind(reason)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        "UPDATE loop_queue SET state = 'PAUSED', stack = 0, on_failure = 'SKIP',
             model = 'opus', updated_at = 99",
    )
    .execute(&pool)
    .await?;
    for (plan, position, state, run) in [
        (FAILED_PLAN, 1, "FAILED", Some(FAILED_RUN)),
        (QUEUED_PLAN, 2, "QUEUED", None),
    ] {
        sqlx::query(
            "INSERT INTO loop_queue_entries
                 (plan_id, position, state, run_id, failure_reason, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'why', 5, 6)",
        )
        .bind(plan)
        .bind(position)
        .bind(state)
        .bind(run)
        .execute(&pool)
        .await?;
    }
    // Up to 0070 only: 0076 drops its one-running-entry index, checked below.
    migrator.run_to(70, &pool).await?;

    // One loop per plan with runs, holding every run, its state from the latest.
    let loops: Vec<(String, String, String, Option<String>, i64)> = sqlx::query_as(
        "SELECT id, plan_id, state, failure_reason, created_at FROM loops ORDER BY plan_id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(loops.len(), 2, "the plan without runs has no loop");
    let (done_loop, _, done_state, done_reason, done_created) = &loops[0];
    assert_eq!(loops[0].1, DONE_PLAN);
    assert_eq!(done_state.parse::<LoopState>()?, LoopState::Done);
    assert_eq!(*done_reason, None);
    assert_eq!(*done_created, 10, "a loop starts with its first run");
    let (failed_loop, _, failed_state, failed_reason, _) = &loops[1];
    assert_eq!(failed_state.parse::<LoopState>()?, LoopState::Failed);
    assert_eq!(failed_reason.as_deref(), Some("tests failed"));
    let links: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT id, loop_id FROM plan_runs ORDER BY id")
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        links,
        [
            (OLD_RUN.to_owned(), Some(done_loop.clone())),
            (NEW_RUN.to_owned(), Some(done_loop.clone())),
            (FAILED_RUN.to_owned(), Some(failed_loop.clone())),
        ]
    );
    for (id, ..) in &loops {
        id.parse::<ot_api::domain::LoopId>()?;
    }

    // The queue is the chain "Queue", with its settings and entries.
    let (chain_id, name, state, stack, on_failure, model, updated): (
        String,
        String,
        String,
        i64,
        String,
        Option<String>,
        i64,
    ) = sqlx::query_as("SELECT id, name, state, stack, on_failure, model, updated_at FROM chains")
        .fetch_one(&pool)
        .await?;
    chain_id.parse::<ot_api::domain::ChainId>()?;
    assert_eq!(name, ot_api::domain::MIGRATED_QUEUE_CHAIN_NAME);
    assert_eq!(state.parse::<ChainState>()?, ChainState::Paused);
    assert_eq!(stack, 0);
    assert_eq!(on_failure.parse::<OnFailure>()?, OnFailure::Skip);
    assert_eq!(model.as_deref(), Some("opus"));
    assert_eq!(updated, 99);
    let entries: Vec<EntryRow> = sqlx::query_as(
        "SELECT chain_id, plan_id, position, state, loop_id, run_id FROM chain_entries
             ORDER BY position",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        entries,
        [
            (
                chain_id.clone(),
                FAILED_PLAN.to_owned(),
                1,
                ChainEntryState::Failed.as_str().to_owned(),
                Some(failed_loop.clone()),
                Some(FAILED_RUN.to_owned()),
            ),
            (
                chain_id.clone(),
                QUEUED_PLAN.to_owned(),
                2,
                ChainEntryState::Queued.as_str().to_owned(),
                None,
                None,
            ),
        ]
    );
    let old_tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE name IN ('loop_queue', 'loop_queue_entries')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(old_tables, 0, "the queue's tables are gone");

    // One running entry per chain, not per daemon.
    let other_chain = "01a25266-0000-7000-8000-0000000000c2";
    sqlx::query("INSERT INTO chains (id, name, created_at, updated_at) VALUES (?1, 'b', 1, 1)")
        .bind(other_chain)
        .execute(&pool)
        .await?;
    let insert = "INSERT INTO chain_entries (chain_id, plan_id, position, state, created_at,
                                             updated_at)
                  VALUES (?1, ?2, 1, 'RUNNING', 1, 1)";
    sqlx::query("UPDATE chain_entries SET state = 'RUNNING' WHERE plan_id = ?1")
        .bind(QUEUED_PLAN)
        .execute(&pool)
        .await?;
    sqlx::query(insert)
        .bind(other_chain)
        .bind(DONE_PLAN)
        .execute(&pool)
        .await?;
    assert!(
        sqlx::query("UPDATE chain_entries SET state = 'RUNNING' WHERE plan_id = ?1")
            .bind(FAILED_PLAN)
            .execute(&pool)
            .await
            .is_err(),
        "a second running entry in one chain is refused"
    );

    // At most one active loop per plan.
    let new_loop = "INSERT INTO loops (id, plan_id, state, created_at, updated_at)
                    VALUES (?1, ?2, 'WAITING', 1, 1)";
    sqlx::query(new_loop)
        .bind("01a25266-0000-7000-8000-0000000000a1")
        .bind(QUEUED_PLAN)
        .execute(&pool)
        .await?;
    assert!(
        sqlx::query(new_loop)
            .bind("01a25266-0000-7000-8000-0000000000a2")
            .bind(QUEUED_PLAN)
            .execute(&pool)
            .await
            .is_err(),
        "a second active loop of one plan is refused"
    );
    pool.close().await;

    // The store reads the migrated chain like any other.
    let store = Store::open(&path).await?;
    let id = store
        .chain_named(ot_api::domain::MIGRATED_QUEUE_CHAIN_NAME)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no Queue chain"))?;
    let queue = store.chain(id).await?;
    assert_eq!(queue.chain.state, ot_api::domain::ChainState::Paused);
    assert_eq!(
        queue
            .entries
            .iter()
            .map(|item| item.entry.plan_id)
            .collect::<Vec<_>>(),
        [
            FAILED_PLAN.parse::<PlanId>()?,
            QUEUED_PLAN.parse::<PlanId>()?
        ]
    );
    Ok(())
}
