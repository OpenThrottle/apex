//! The Simlock pools whose devices are leased (plan 01a2a1bd): one row each, without the token.

use ot_store::Store;

#[tokio::test]
async fn a_pool_is_kept_once_across_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let store = Store::open(&path).await?;
    assert!(store.add_device_pool("pool.example.com").await?);
    assert!(!store.add_device_pool("pool.example.com").await?);
    assert!(store.add_device_pool("lab.example.com:8443").await?);
    drop(store);

    let store = Store::open(&path).await?;
    let kept = store.device_pools().await?;
    assert_eq!(kept, ["pool.example.com", "lab.example.com:8443"]);
    assert!(store.remove_device_pool("pool.example.com").await?);
    assert!(!store.remove_device_pool("pool.example.com").await?);
    assert_eq!(store.device_pools().await?.len(), 1);
    Ok(())
}
