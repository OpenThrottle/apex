//! What an automation's scripts keep between runs (`ot state`, plan 01a2cfe3, B4 and B5).

use ot_api::{Change, SavedValue};
use ot_store::domain::{
    AutomationId, CheckoutKind, MAX_STATE_KEY_CHARS, MAX_STATE_KEYS, MAX_STATE_VALUE_BYTES,
    NewAutomation, NewCheckout, NewRepository, UnixMillis,
};
use ot_store::{Store, StoreError};

const NOW: UnixMillis = UnixMillis(1_796_126_400_000);

async fn store() -> anyhow::Result<(tempfile::TempDir, Store, [AutomationId; 2])> {
    let dir = tempfile::tempdir()?;
    let store = Store::from_pool(ot_store::open_pool(&dir.path().join("otd.db")).await?);
    let repository = store
        .register_repository(NewRepository {
            name: "apex".to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository,
            kind: CheckoutKind::Primary,
            path: "/work/apex".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id;
    let new: NewAutomation = serde_json::from_value(serde_json::json!({
        "name": "Build",
        "action": { "kind": "command", "command": "make" },
        "workspace": { "kind": "checkout", "repositoryId": repository, "checkoutId": checkout },
        "spec": { "kind": "interval", "every": 30, "unit": "minutes" },
        "timezone": "UTC",
    }))?;
    let one = store.create_automation(new.clone(), NOW).await?.id;
    let two = store.create_automation(new, NOW).await?.id;
    Ok((dir, store, [one, two]))
}

fn value(text: &str) -> SavedValue {
    SavedValue(text.to_owned())
}

fn refused(result: Result<(), StoreError>) -> String {
    match result {
        Err(StoreError::Invalid(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_value_is_its_automations_alone_and_goes_with_it() -> anyhow::Result<()> {
    let (_dir, store, [one, two]) = store().await?;
    let odd = "-é\u{0}'\"\n\n";
    store
        .set_automation_state(one, "k", &value("old"), NOW)
        .await?;
    store
        .set_automation_state(two, "k", &value("two"), NOW)
        .await?;
    let later = UnixMillis(NOW.0 + 5);
    let before = store.latest_event_id().await?;
    store
        .set_automation_state(one, "k", &value(odd), later)
        .await?;
    let changes = store.changes_after(before, 9).await?;
    let changes: Vec<Change> = changes.into_iter().map(|event| event.change).collect();
    assert_eq!(changes, [Change::AutomationChanged(one)]);
    assert_eq!(
        store.get_automation_state(one, "k").await?,
        Some(value(odd))
    );
    assert_eq!(
        store.get_automation_state(two, "k").await?,
        Some(value("two"))
    );
    let listed = store.list_automation_state(one).await?;
    let listed: Vec<_> = listed
        .iter()
        .map(|entry| (entry.key.as_str(), entry.bytes, entry.updated_at))
        .collect();
    assert_eq!(listed, [("k", odd.len() as u64, later)]);

    let copy = store.duplicate_automation(one, NOW).await?.id;
    assert_eq!(store.list_automation_state(copy).await?, []);

    store.delete_automation(one, NOW).await?;
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM automation_state")
        .fetch_one(store.pool())
        .await?;
    assert_eq!(left, 1, "only the other automation's");
    // A script that outlives its automation leaves nothing behind.
    for gone in [
        store.set_automation_state(one, "k", &value("x"), NOW).await,
        store.get_automation_state(one, "k").await.map(drop),
        store.list_automation_state(one).await.map(drop),
    ] {
        assert!(matches!(gone, Err(StoreError::NotFound("automation"))));
    }

    store.delete_automation_state(two, "absent", NOW).await?;
    store.delete_automation_state(two, "k", NOW).await?;
    assert_eq!(store.get_automation_state(two, "k").await?, None);
    store
        .set_automation_state(two, "a", &value(""), NOW)
        .await?;
    assert_eq!(store.get_automation_state(two, "a").await?, Some(value("")));
    store.clear_automation_state(two, NOW).await?;
    assert_eq!(store.list_automation_state(two).await?, []);
    Ok(())
}

#[tokio::test]
async fn what_is_past_a_limit_is_refused_and_changes_nothing() -> anyhow::Result<()> {
    let (_dir, store, [one, two]) = store().await?;
    let longest = "k".repeat(MAX_STATE_KEY_CHARS);
    let largest = value(&"é".repeat(MAX_STATE_VALUE_BYTES / 2));
    store
        .set_automation_state(one, &longest, &largest, NOW)
        .await?;
    for n in 1..MAX_STATE_KEYS {
        store
            .set_automation_state(one, &format!("aZ0._-:/{n}"), &value("x"), NOW)
            .await?;
    }
    let full = store.list_automation_state(one).await?;
    assert_eq!(full.len(), MAX_STATE_KEYS);

    let over = store
        .set_automation_state(one, "one-more", &value("x"), NOW)
        .await;
    assert!(refused(over).contains("at most 100 state keys"));
    let large = value(&format!("{}x", largest.0));
    let over = store.set_automation_state(one, &longest, &large, NOW).await;
    let why = refused(over);
    assert!(why.contains("64 KB") && why.contains("65537"), "{why}");
    for bad in ["", "a b", "é", "a\n", "k=v", &format!("{longest}k")] {
        let why = refused(store.set_automation_state(two, bad, &value("x"), NOW).await);
        assert!(why.contains("1 to 100 letters"), "{why}");
        refused(store.get_automation_state(two, bad).await.map(drop));
        refused(store.delete_automation_state(two, bad, NOW).await);
    }
    assert_eq!(store.list_automation_state(one).await?, full);
    assert_eq!(
        store.get_automation_state(one, &longest).await?,
        Some(largest)
    );
    assert_eq!(store.list_automation_state(two).await?, []);

    // A full one still takes a new value for a key it has.
    store
        .set_automation_state(one, &longest, &value("y"), NOW)
        .await?;
    Ok(())
}

#[test]
fn a_value_is_not_in_its_debug() {
    assert_eq!(format!("{:?}", value("secret")), "SavedValue(6 bytes)");
}
