//! The machines whose devices are used over SSH (plan 01a2a1bd): one row each, kept across a restart
//! with the devices they had.

use ot_store::Store;

#[tokio::test]
async fn a_machine_is_kept_once_with_what_it_had() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let store = Store::open(&path).await?;
    assert!(store.add_device_source("studio").await?);
    store
        .see_device_source("studio", r#"[{"id":"ios:A"}]"#)
        .await?;
    // Adding it again keeps what it had.
    assert!(!store.add_device_source("studio").await?);
    assert!(store.add_device_source("me@rack:2222").await?);
    // Nothing for one that is not there.
    store.see_device_source("gone", "[]").await?;
    drop(store);

    let store = Store::open(&path).await?;
    let kept = store.device_sources().await?;
    let kept: Vec<_> = kept.iter().map(|row| (&*row.target, &*row.seen)).collect();
    assert_eq!(
        kept,
        [("studio", r#"[{"id":"ios:A"}]"#), ("me@rack:2222", "[]")]
    );

    assert!(store.remove_device_source("studio").await?);
    assert!(!store.remove_device_source("studio").await?);
    assert_eq!(store.device_sources().await?.len(), 1);
    Ok(())
}
