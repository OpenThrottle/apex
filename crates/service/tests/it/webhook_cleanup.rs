//! Stored webhook payloads leave the database on the scheduler's own ticks (plan 01a2a1b8, W10).

use ot_api::domain::{
    AutomationId, DeliveryOutcome, NewAutomation, NewWebhookDelivery, UnixMillis, WebhookDelivery,
};
use ot_service::Clock as _;
use ot_store::NewInboxDelivery;
use serde_json::json;

use crate::scheduler::Rig;

const HOUR: i64 = 60 * 60 * 1000;
const DAY: i64 = 24 * HOUR;
const RELAY: &str = "https://relay.example";
const ACCOUNT: &str = "account";

async fn webhook_automation(rig: &Rig) -> anyhow::Result<AutomationId> {
    let draft = serde_json::from_value(rig.draft("On push", json!({"kind": "webhook"})))?;
    let new = NewAutomation {
        id: None,
        draft,
        enabled: true,
        imported_cron: None,
        idempotency_key: None,
    };
    let now = rig.clock.now();
    Ok(rig.service.store().create_automation(new, now).await?.id)
}

fn delivery(id: &str, at: UnixMillis, outcome: DeliveryOutcome) -> NewWebhookDelivery {
    NewWebhookDelivery {
        relay_delivery_id: id.to_owned(),
        received_at: at,
        outcome,
        reason: None,
        headers: Vec::new(),
        body: Some(b"{}".to_vec()),
        dedupe_key: None,
    }
}

/// A delivery that started a run, so it holds a rendered prompt too.
async fn accept(rig: &Rig, id: AutomationId, name: &str, at: UnixMillis) -> anyhow::Result<()> {
    let new = delivery(name, at, DeliveryOutcome::Accepted);
    rig.service
        .store()
        .fire_webhook_automation(id, "a prompt", Some(&new), at)
        .await?;
    Ok(())
}

async fn pull(rig: &Rig, id: u64, handled: Option<UnixMillis>) -> anyhow::Result<()> {
    let store = rig.service.store();
    let received = UnixMillis(rig.clock.now().0 - 100 * DAY);
    let new = NewInboxDelivery {
        relay_delivery_id: id,
        token_hash: "token".to_owned(),
        received_at: received,
        status: "accepted".to_owned(),
        size: 2,
        request: b"{}".to_vec(),
    };
    store
        .record_pulled_delivery(RELAY, ACCOUNT, &new, received)
        .await?;
    if let Some(at) = handled {
        store
            .mark_webhook_inbox_handled(RELAY, ACCOUNT, id, at)
            .await?;
    }
    Ok(())
}

/// Every delivery still stored, however old: asked as of the epoch, the list leaves none out.
async fn stored(rig: &Rig, id: AutomationId) -> anyhow::Result<Vec<WebhookDelivery>> {
    let store = rig.service.store();
    let mut all = store.list_webhook_deliveries(id, UnixMillis(0)).await?;
    all.sort_by(|a, b| a.relay_delivery_id.cmp(&b.relay_delivery_id));
    Ok(all)
}

/// Each delivery's name, and whether it still has its body and its rendered prompt.
async fn payloads(rig: &Rig, id: AutomationId) -> anyhow::Result<Vec<(String, bool, bool)>> {
    Ok(stored(rig, id)
        .await?
        .into_iter()
        .map(|d| {
            let prompt = d.rendered_prompt.is_some();
            (d.relay_delivery_id, d.body.is_some(), prompt)
        })
        .collect())
}

async fn inbox(rig: &Rig) -> anyhow::Result<Vec<u64>> {
    let mut ids: Vec<u64> = rig
        .service
        .store()
        .webhook_inbox_all()
        .await?
        .iter()
        .map(|row| row.relay_delivery_id)
        .collect();
    ids.sort_unstable();
    Ok(ids)
}

#[tokio::test]
async fn the_hourly_sweep_prunes_old_webhook_payloads() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let id = webhook_automation(&rig).await?;
    let now = rig.clock.now();
    let ago = |millis: i64| UnixMillis(now.0 - millis);
    accept(&rig, id, "ancient", ago(31 * DAY)).await?;
    accept(&rig, id, "old", ago(8 * DAY)).await?;
    accept(&rig, id, "recent", ago(7 * DAY - HOUR / 2)).await?;
    pull(&rig, 1, Some(ago(8 * DAY))).await?;
    pull(&rig, 2, Some(ago(7 * DAY - HOUR / 2))).await?;
    pull(&rig, 3, None).await?;

    // The first tick.
    rig.tick_at(now).await?;
    let old = ("old".to_owned(), false, false);
    let recent = ("recent".to_owned(), true, true);
    assert_eq!(payloads(&rig, id).await?, [old.clone(), recent]);
    assert_eq!(inbox(&rig).await?, [2, 3]);

    // The next look is an hour later, when both recent ones are past their week.
    rig.tick_at(UnixMillis(now.0 + HOUR)).await?;
    let recent = ("recent".to_owned(), false, false);
    assert_eq!(payloads(&rig, id).await?, [old, recent]);
    assert_eq!(inbox(&rig).await?, [3]);
    Ok(())
}

#[tokio::test]
async fn a_cleanup_that_fails_does_not_stop_the_others() -> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let id = webhook_automation(&rig).await?;
    let now = rig.clock.now();
    let old = UnixMillis(now.0 - 8 * DAY);
    let new = delivery("old", old, DeliveryOutcome::Filtered);
    rig.service
        .store()
        .record_webhook_delivery(id, &new, old)
        .await?;
    pull(&rig, 1, Some(old)).await?;
    // The deliveries cannot be emptied, and the inbox is pruned after them.
    let url = format!("sqlite://{}", rig.base().join("otd.db").display());
    let pool = sqlx::SqlitePool::connect(&url).await?;
    sqlx::query(
        "CREATE TRIGGER refuse BEFORE UPDATE ON webhook_deliveries
         BEGIN SELECT RAISE(ABORT, 'refused'); END",
    )
    .execute(&pool)
    .await?;

    rig.tick_at(now).await?;
    assert_eq!(payloads(&rig, id).await?, [("old".to_owned(), true, false)]);
    assert!(inbox(&rig).await?.is_empty());
    Ok(())
}
