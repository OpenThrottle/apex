//! Webhook automations against a real SQLite file (plan 01a2a1b8, W7 to W10).

use ot_api::domain::{
    Automation, AutomationDraft, AutomationRunTrigger, AutomationSpec, ChatAccess, CheckoutKind,
    DeliveryOutcome, Destination, NewAutomation, NewCheckout, NewRepository, NewWebhookDelivery,
    UnixMillis, WEBHOOK_BODY_RETENTION_MILLIS, WEBHOOK_ROW_RETENTION_MILLIS, WebhookConfig,
    Workspace,
};
use ot_store::{NewWebhookEndpoint, Store, StoreError};

/// Tuesday 2026-12-01 12:00 UTC.
const NOW: UnixMillis = UnixMillis(1_796_126_400_000);

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn webhook_automation(store: &Store) -> anyhow::Result<Automation> {
    let repository = store
        .register_repository(NewRepository {
            id: None,
            name: "apex".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/work/apex".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let draft = AutomationDraft {
        name: "On push".to_owned(),
        prompt: "A push happened: {{payload.ref}}".to_owned(),
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::AutoAcceptEdits,
        destination: Destination::NewChat,
        when_busy: Default::default(),
        compact_between_runs: true,
        workspace: Workspace::Checkout {
            repository_id: repository.id,
            checkout_id: checkout.id,
        },
        spec: AutomationSpec::Webhook,
        timezone: "UTC".to_owned(),
        misfire: Default::default(),
        action: Default::default(),
        overlap: Default::default(),
        if_interrupted: Default::default(),
        agent_access: Default::default(),
        timeout_minutes: 15,
        notify_on_success: false,
        allowed_commands: Vec::new(),
        keep_worktrees: 5,
        keep_days: None,
        tags: Vec::new(),
    };
    let new = NewAutomation {
        id: None,
        draft,
        enabled: true,
        imported_cron: None,
        idempotency_key: None,
    };
    Ok(store.create_automation(new, NOW).await?)
}

fn endpoint(token: char) -> NewWebhookEndpoint {
    NewWebhookEndpoint {
        relay_endpoint_id: "acct-1".to_owned(),
        token_hash: token.to_string().repeat(64),
        secret_ref: "webhook-secret-1".to_owned(),
        config: WebhookConfig::default(),
    }
}

fn delivery(id: &str, at: UnixMillis, outcome: DeliveryOutcome) -> NewWebhookDelivery {
    NewWebhookDelivery {
        relay_delivery_id: id.to_owned(),
        received_at: at,
        outcome,
        reason: None,
        headers: vec![("x-github-event".to_owned(), "push".to_owned())],
        body: Some(br#"{"ref":"main"}"#.to_vec()),
        dedupe_key: Some(id.to_owned()),
    }
}

#[tokio::test]
async fn a_webhook_automation_has_no_next_fire_and_stays_enabled_after_a_delivery()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    assert_eq!(automation.next_fire_at, None);
    assert!(automation.enabled);
    assert_eq!(store.earliest_next_fire().await?, None);
    assert!(
        store
            .due_automations(UnixMillis(i64::MAX))
            .await?
            .is_empty()
    );

    store
        .set_automation_webhook(automation.id, endpoint('a'), NOW)
        .await?;
    let d = delivery("d1", NOW, DeliveryOutcome::Accepted);
    let fired = store
        .fire_webhook_automation(automation.id, "A push happened: main", Some(&d), NOW)
        .await?;
    assert_eq!(fired.run.trigger, AutomationRunTrigger::Webhook);
    assert!(fired.turn.prompt.contains("A push happened: main"));

    let after = store
        .get_automation(automation.id)
        .await?
        .expect("automation");
    assert!(
        after.enabled,
        "a delivery must not turn a webhook automation off"
    );
    assert_eq!(after.next_fire_at, None);
    Ok(())
}

#[tokio::test]
async fn an_accepted_delivery_and_its_run_land_together_and_a_repeat_is_refused()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    let d = delivery("relay-1", NOW, DeliveryOutcome::Accepted);
    let fired = store
        .fire_webhook_automation(automation.id, "prompt one", Some(&d), NOW)
        .await?;

    let listed = store.list_webhook_deliveries(automation.id, NOW).await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].outcome, DeliveryOutcome::Accepted);
    assert_eq!(listed[0].run_id, Some(fired.run.id));
    assert_eq!(listed[0].rendered_prompt.as_deref(), Some("prompt one"));
    assert_eq!(listed[0].headers, d.headers);

    // The same relay delivery again: refused, and no second run is left behind.
    let err = store
        .fire_webhook_automation(automation.id, "prompt one", Some(&d), NOW)
        .await
        .expect_err("a repeat is refused");
    assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
    let runs = store.page_automation_runs(automation.id, None, 50).await?;
    assert_eq!(runs.items.len(), 1);

    // A refused delivery is recorded without a run, and also only once.
    let bad = delivery("relay-2", NOW, DeliveryOutcome::BadSignature);
    store
        .record_webhook_delivery(automation.id, &bad, NOW)
        .await?;
    assert!(
        store
            .record_webhook_delivery(automation.id, &bad, NOW)
            .await
            .is_err()
    );
    assert_eq!(
        store
            .page_automation_runs(automation.id, None, 50)
            .await?
            .items
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn only_a_webhook_automation_fires_from_a_delivery_and_only_that_way() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    let err = store
        .fire_automation(automation.id, AutomationRunTrigger::Schedule, NOW, NOW)
        .await
        .expect_err("a clock cannot fire a webhook automation");
    assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");

    let accepted = delivery("x", NOW, DeliveryOutcome::Accepted);
    let err = store
        .record_webhook_delivery(automation.id, &accepted, NOW)
        .await
        .expect_err("accepted goes with a run");
    assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn deleting_an_automation_leaves_no_webhook_rows_and_queues_its_token() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    store
        .set_automation_webhook(automation.id, endpoint('b'), NOW)
        .await?;
    store
        .fire_webhook_automation(
            automation.id,
            "p",
            Some(&delivery("d1", NOW, DeliveryOutcome::Accepted)),
            NOW,
        )
        .await?;
    store
        .record_webhook_delivery(
            automation.id,
            &delivery("d2", NOW, DeliveryOutcome::Filtered),
            NOW,
        )
        .await?;

    store.delete_automation(automation.id, NOW).await?;

    assert_eq!(store.get_automation_webhook(automation.id).await?, None);
    assert!(
        store
            .list_webhook_deliveries(automation.id, NOW)
            .await?
            .is_empty()
    );
    assert_eq!(
        store.webhook_automation_for_token(&"b".repeat(64)).await?,
        None
    );
    let pending = store.pending_webhook_revocations().await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].token_hash, "b".repeat(64));
    store
        .complete_webhook_revocation(&pending[0].token_hash)
        .await?;
    assert!(store.pending_webhook_revocations().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn rotating_the_token_queues_the_old_one() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    store
        .set_automation_webhook(automation.id, endpoint('a'), NOW)
        .await?;
    // The same token again is not a rotation.
    store
        .set_automation_webhook(automation.id, endpoint('a'), NOW)
        .await?;
    assert!(store.pending_webhook_revocations().await?.is_empty());

    store
        .set_automation_webhook(automation.id, endpoint('c'), NOW)
        .await?;
    let pending = store.pending_webhook_revocations().await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].token_hash, "a".repeat(64));
    assert_eq!(
        store.webhook_automation_for_token(&"c".repeat(64)).await?,
        Some(automation.id)
    );
    assert_eq!(
        store.webhook_automation_for_token(&"a".repeat(64)).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn pruning_empties_bodies_after_seven_days_and_deletes_rows_after_thirty()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    let day = 24 * 60 * 60 * 1000;
    let at = |days_ago: i64| UnixMillis(NOW.0 - days_ago * day);
    for (id, days) in [("fresh", 1), ("week", 8), ("old", 31)] {
        store
            .record_webhook_delivery(
                automation.id,
                &delivery(id, at(days), DeliveryOutcome::Filtered),
                at(days),
            )
            .await?;
    }
    assert!(8 * day > WEBHOOK_BODY_RETENTION_MILLIS && 31 * day > WEBHOOK_ROW_RETENTION_MILLIS);

    let (emptied, deleted) = store.prune_webhook_deliveries(NOW).await?;
    assert_eq!((emptied, deleted), (1, 1));

    // The view shows the last 7 days: the 8-day-old row is out of it, but its outcome row is kept.
    let listed = store.list_webhook_deliveries(automation.id, NOW).await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].relay_delivery_id, "fresh");
    assert!(listed[0].body.is_some());
    let listed = store
        .list_webhook_deliveries(automation.id, at(-30))
        .await?;
    assert_eq!(listed.len(), 0);
    Ok(())
}

#[tokio::test]
async fn dedupe_and_rate_queries_read_accepted_deliveries() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    let before = UnixMillis(NOW.0 - 1);
    assert!(!store.webhook_key_seen(automation.id, "k1", before).await?);
    store
        .fire_webhook_automation(
            automation.id,
            "p",
            Some(&NewWebhookDelivery {
                dedupe_key: Some("k1".to_owned()),
                ..delivery("d1", NOW, DeliveryOutcome::Accepted)
            }),
            NOW,
        )
        .await?;
    assert!(store.webhook_key_seen(automation.id, "k1", before).await?);
    assert!(!store.webhook_key_seen(automation.id, "k2", before).await?);
    assert!(
        !store
            .webhook_key_seen(automation.id, "k1", UnixMillis(NOW.0 + 1))
            .await?
    );
    assert_eq!(
        store.webhook_accepted_since(automation.id, before).await?,
        (1, Some(NOW))
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_cannot_make_a_webhook_automation() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let automation = webhook_automation(&store).await?;
    let mut draft = automation.draft.clone();
    draft.name = "Agent made".to_owned();
    let new = NewAutomation {
        id: None,
        draft,
        enabled: false,
        imported_cron: None,
        idempotency_key: Some("key-1".to_owned()),
    };
    assert!(store.create_automation_as_agent(new, NOW).await.is_err());
    Ok(())
}
