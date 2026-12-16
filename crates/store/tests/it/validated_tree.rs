//! The tree a run's final validation passed on (OT plan 01a27fb1).

use ot_api::domain::NewPlan;
use ot_store::Store;

async fn run() -> anyhow::Result<(tempfile::TempDir, Store, ot_api::domain::RunId)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "feature".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let run = store
        .register_run(plan.id, "stub".to_owned(), None, None)
        .await?;
    Ok((dir, store, run.id))
}

#[tokio::test]
async fn a_run_with_no_pass_has_no_tree() -> anyhow::Result<()> {
    let (_dir, store, run) = run().await?;
    assert_eq!(store.run_validated_tree(run).await?, None);
    assert!(!store.tree_passed_for_run(run, "abc").await?);
    Ok(())
}

#[tokio::test]
async fn the_recorded_tree_is_the_one_that_passed() -> anyhow::Result<()> {
    let (_dir, store, run) = run().await?;
    store.set_run_validated_tree(run, "abc").await?;
    assert!(store.tree_passed_for_run(run, "abc").await?);
    assert!(!store.tree_passed_for_run(run, "def").await?);
    store.set_run_validated_tree(run, "def").await?;
    assert!(store.tree_passed_for_run(run, "def").await?);
    assert!(!store.tree_passed_for_run(run, "abc").await?);
    Ok(())
}
