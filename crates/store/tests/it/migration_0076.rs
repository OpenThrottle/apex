//! Migration 0076 gives each chain entry a parent (OT plan 01a25910): a chain that stacks reads
//! back as a line with the branches and states it had, one that does not has no parents, several
//! entries of one chain may run at once, and deleting an entry re-parents its children to its own
//! parent, however it is deleted.

use std::path::Path;
use std::str::FromStr;

use ot_api::ChainDetail;
use ot_api::domain::{ChainEntryState, NewPlan, PlanId};
use ot_store::{NewChain, Store};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const STACKED: &str = "01a25910-0000-7000-8000-0000000000c1";
const FLAT: &str = "01a25910-0000-7000-8000-0000000000c2";
const FIRST: &str = "01a25910-0000-7000-8000-0000000000f1";
const SECOND: &str = "01a25910-0000-7000-8000-0000000000f2";
const THIRD: &str = "01a25910-0000-7000-8000-0000000000f3";
const FLAT_A: &str = "01a25910-0000-7000-8000-0000000000f4";
const FLAT_B: &str = "01a25910-0000-7000-8000-0000000000f5";

/// Each entry's plan, parent, state and branch, in the chain's order.
fn shape(detail: &ChainDetail) -> Vec<(PlanId, Option<PlanId>, ChainEntryState, Option<&str>)> {
    detail
        .entries
        .iter()
        .map(|item| {
            (
                item.entry.plan_id,
                item.entry.parent_plan_id,
                item.entry.state,
                item.entry.branch.as_deref(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_stacked_chain_becomes_a_line() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("t.db");
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(75, &pool).await?;
    for plan in [FIRST, SECOND, THIRD, FLAT_A, FLAT_B] {
        sqlx::query(
            "INSERT INTO plans (id, title, author, category, created_at, updated_at)
             VALUES (?1, 'p', 'me', 'feature', 1, 1)",
        )
        .bind(plan)
        .execute(&pool)
        .await?;
    }
    for (id, stack) in [(STACKED, 1), (FLAT, 0)] {
        sqlx::query(
            "INSERT INTO chains (id, name, stack, created_at, updated_at)
             VALUES (?1, 'c', ?2, 1, 1)",
        )
        .bind(id)
        .bind(stack)
        .execute(&pool)
        .await?;
    }
    // Inserted out of order: the line follows position, not insertion.
    for (chain, plan, position, state, branch) in [
        (STACKED, THIRD, 3, "QUEUED", None),
        (STACKED, FIRST, 1, "DONE", Some("ot/first")),
        (STACKED, SECOND, 2, "RUNNING", Some("ot/second")),
        (FLAT, FLAT_A, 1, "DONE", Some("ot/a")),
        (FLAT, FLAT_B, 2, "QUEUED", None),
    ] {
        sqlx::query(
            "INSERT INTO chain_entries (chain_id, plan_id, position, state, branch, created_at,
                                        updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, 1)",
        )
        .bind(chain)
        .bind(plan)
        .bind(position)
        .bind(state)
        .bind(branch)
        .execute(&pool)
        .await?;
    }
    migrator.run(&pool).await?;

    // Two entries of one chain may now run at once.
    sqlx::query("UPDATE chain_entries SET state = 'RUNNING' WHERE plan_id = ?1")
        .bind(THIRD)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE chain_entries SET state = 'QUEUED' WHERE plan_id = ?1")
        .bind(THIRD)
        .execute(&pool)
        .await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let (first, second, third) = (FIRST.parse()?, SECOND.parse()?, THIRD.parse()?);
    let stacked = store.chain(STACKED.parse()?).await?;
    assert_eq!(
        shape(&stacked),
        [
            (first, None, ChainEntryState::Done, Some("ot/first")),
            (
                second,
                Some(first),
                ChainEntryState::Running,
                Some("ot/second")
            ),
            (third, Some(second), ChainEntryState::Queued, None),
        ]
    );
    let flat = store.chain(FLAT.parse()?).await?;
    assert_eq!(
        shape(&flat),
        [
            (FLAT_A.parse()?, None, ChainEntryState::Done, Some("ot/a")),
            (FLAT_B.parse()?, None, ChainEntryState::Queued, None),
        ]
    );
    Ok(())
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

fn parents(detail: &ChainDetail) -> Vec<(PlanId, Option<PlanId>)> {
    detail
        .entries
        .iter()
        .map(|item| (item.entry.plan_id, item.entry.parent_plan_id))
        .collect()
}

#[tokio::test]
async fn deleting_a_parent_moves_its_children_up() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(plan(&store).await?);
    }
    let [a, b, c, d, e] = ids[..] else {
        anyhow::bail!("five plans");
    };
    // A flat list is a line in a chain that stacks, appends included.
    let chain = store
        .create_chain(NewChain {
            name: "line".to_owned(),
            plan_ids: vec![a, b, c],
            ..NewChain::default()
        })
        .await?;
    let id = chain.chain.id;
    let added = store.chain_add(id, &[d, e]).await?;
    assert_eq!(
        parents(&added),
        [
            (a, None),
            (b, Some(a)),
            (c, Some(b)),
            (d, Some(c)),
            (e, Some(d))
        ]
    );

    // Removing an entry: its child takes its parent.
    let removed = store.chain_remove(id, b).await?;
    assert_eq!(
        parents(&removed),
        [(a, None), (c, Some(a)), (d, Some(c)), (e, Some(d))]
    );

    // Deleting a plan deletes its entry the same way.
    store.delete_plan(d).await?;
    assert_eq!(
        parents(&store.chain(id).await?),
        [(a, None), (c, Some(a)), (e, Some(c))]
    );

    // Clearing finished entries removes a parent and grandparent in one go: what stays starts
    // from the default branch.
    store.start_chain(id).await?;
    for done in [a, c] {
        store
            .begin_chain_entry(
                id,
                done,
                ot_store::ChainEntryStart {
                    loop_id: ot_api::domain::LoopId::new_v7(),
                    run_id: store
                        .register_run(done, "stub".to_owned(), None, None)
                        .await?
                        .id,
                    branch: None,
                    base_branch: None,
                    base_plan_id: None,
                },
            )
            .await?;
        store
            .finish_chain_entry(id, done, ChainEntryState::Done, None)
            .await?;
    }
    let cleared = store.chain_clear_finished(id).await?;
    assert_eq!(parents(&cleared), [(e, None)]);

    // A chain that does not stack appends without parents.
    let flat = store
        .create_chain(NewChain {
            name: "flat".to_owned(),
            plan_ids: vec![a, c],
            settings: ot_api::domain::ChainSettings {
                stack: false,
                ..ot_api::domain::ChainSettings::default()
            },
            ..NewChain::default()
        })
        .await?;
    assert_eq!(parents(&flat), [(a, None), (c, None)]);
    Ok(())
}
