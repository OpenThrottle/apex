//! The webhook half of `scheduling.*` (plan 01a2a1b8): creating one reveals the secret once,
//! rotating a token or secret stops the old one at once, deliveries page, a sample renders
//! without firing, and `scheduling.fireWebhook` starts a run through the delivery's templating.

use std::sync::Arc;

use ot_api::OtApiServer as _;
use ot_api::domain::{
    ChatAccess, CheckoutKind, DeliveryOutcome, Destination, NewCheckout, NewRepository,
    NewSchedule, NewWebhookDelivery, ScheduleDraft, ScheduleId, ScheduleRunTrigger, ScheduleSpec,
    UnixMillis, WebhookCondition, WebhookConfig, WebhookOperator, WebhookSource, Workspace,
};
use ot_api::{WebhookCreated, codes};
use ot_service::{Config, MemorySecretStore, SecretStore, Service};

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    secrets: Arc<MemorySecretStore>,
    repository: ot_api::domain::RepositoryId,
    checkout: ot_api::domain::CheckoutId,
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let config = Config {
            model_dir: base.join("no-model"),
            secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
            default_data_dir: Some(base.clone()),
            run_scheduler: false,
            ..Config::default()
        };
        let service = Service::open(&base.join("otd.db"), config).await?;
        let store = service.store();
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
        Ok(Self {
            _dir: dir,
            service,
            secrets,
            repository: repository.id,
            checkout: checkout.id,
        })
    }

    fn draft(&self, spec: ScheduleSpec) -> ScheduleDraft {
        ScheduleDraft {
            name: "On push".to_owned(),
            prompt: "A push to {{payload.ref}}".to_owned(),
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::AutoAcceptEdits,
            destination: Destination::NewChat,
            when_busy: Default::default(),
            compact_between_runs: true,
            workspace: Workspace::Checkout {
                repository_id: self.repository,
                checkout_id: self.checkout,
            },
            spec,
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
        }
    }

    fn schedule(&self, spec: ScheduleSpec) -> NewSchedule {
        NewSchedule {
            id: None,
            draft: self.draft(spec),
            enabled: true,
            imported_cron: None,
            idempotency_key: None,
        }
    }

    async fn webhook(&self) -> anyhow::Result<WebhookCreated> {
        Ok(self
            .service
            .scheduling_create_webhook(
                self.schedule(ScheduleSpec::Webhook),
                WebhookConfig::default(),
            )
            .await?)
    }

    fn stored(&self, id: ScheduleId, what: &str) -> anyhow::Result<String> {
        Ok(self
            .secrets
            .get(&format!("webhook/{id}/{what}"))?
            .ok_or_else(|| anyhow::anyhow!("no {what}"))?
            .expose()
            .to_owned())
    }
}

fn code(err: &jsonrpsee::types::ErrorObjectOwned) -> i32 {
    err.code()
}

#[tokio::test]
async fn the_secret_is_returned_once_at_creation_and_never_again() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.webhook().await?;
    let id = created.item.schedule.id;
    assert_eq!(created.item.schedule.next_fire_at, None);
    assert!(created.url.contains("/h/"), "{}", created.url);
    assert_eq!(created.secret.len(), 64);
    assert_eq!(created.secret, rig.stored(id, "secret")?);
    assert!(created.url.ends_with(&rig.stored(id, "token")?));

    // Reading it back says nothing of the token or the secret.
    let info = rig
        .service
        .scheduling_webhook(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no info"))?;
    let shown = serde_json::to_string(&info)?;
    assert!(!shown.contains(&created.secret), "{shown}");
    assert!(!shown.contains(&rig.stored(id, "token")?), "{shown}");
    let listed = serde_json::to_string(&rig.service.scheduling_get(id).await?)?;
    assert!(!listed.contains(&created.secret), "{listed}");
    Ok(())
}

#[tokio::test]
async fn rotating_the_token_stops_the_old_url_at_once() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.webhook().await?;
    let id = created.item.schedule.id;
    let store = rig.service.store();
    let old_hash = store
        .get_schedule_webhook(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no endpoint"))?
        .token_hash;
    assert_eq!(store.webhook_schedule_for_token(&old_hash).await?, Some(id));

    let rotated = rig.service.scheduling_rotate_webhook_token(id).await?;
    let url = rotated.url.ok_or_else(|| anyhow::anyhow!("no new url"))?;
    assert!(rotated.secret.is_none());
    assert_ne!(url, created.url);
    // The secret is untouched.
    assert_eq!(rig.stored(id, "secret")?, created.secret);
    // The old token maps to nothing and is queued for the relay to drop.
    assert_eq!(store.webhook_schedule_for_token(&old_hash).await?, None);
    let pending = store.pending_webhook_revocations().await?;
    assert!(pending.iter().any(|r| r.token_hash == old_hash));
    let new_hash = store
        .get_schedule_webhook(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no endpoint"))?
        .token_hash;
    assert_eq!(store.webhook_schedule_for_token(&new_hash).await?, Some(id));
    Ok(())
}

#[tokio::test]
async fn rotating_the_secret_replaces_it_and_shows_the_new_one_once() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let created = rig.webhook().await?;
    let id = created.item.schedule.id;
    let rotated = rig.service.scheduling_rotate_webhook_secret(id).await?;
    let secret = rotated
        .secret
        .ok_or_else(|| anyhow::anyhow!("no new secret"))?;
    assert!(rotated.url.is_none());
    assert_ne!(secret, created.secret);
    // What a delivery is checked against is the new secret only.
    assert_eq!(rig.stored(id, "secret")?, secret);
    assert_ne!(rig.stored(id, "secret")?, created.secret);
    Ok(())
}

#[tokio::test]
async fn the_generic_methods_never_make_or_copy_a_webhook_schedule() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let err = rig
        .service
        .scheduling_create(rig.schedule(ScheduleSpec::Webhook))
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("created"))?;
    assert_eq!(code(&err), codes::INVALID_FIELD);

    let created = rig.webhook().await?;
    let id = created.item.schedule.id;
    let err = rig
        .service
        .scheduling_duplicate(id)
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("duplicated"))?;
    assert_eq!(code(&err), codes::INVALID_FIELD);
    let err = rig
        .service
        .scheduling_run_now(id)
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("ran"))?;
    assert_eq!(code(&err), codes::INVALID_FIELD);
    // A webhook schedule does not turn into a clock one, nor the reverse.
    let interval = ScheduleSpec::Interval {
        every: 30,
        unit: ot_api::domain::IntervalUnit::Minutes,
    };
    let err = rig
        .service
        .scheduling_update_webhook(id, rig.draft(interval), WebhookConfig::default())
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("changed kind"))?;
    assert_eq!(code(&err), codes::INVALID_FIELD);
    Ok(())
}

#[tokio::test]
async fn a_webhook_schedule_is_checked_whole_at_save() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let config = WebhookConfig {
        rate_per_minute: 0,
        ..WebhookConfig::default()
    };
    let err = rig
        .service
        .scheduling_create_webhook(rig.schedule(ScheduleSpec::Webhook), config)
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("created"))?;
    assert_eq!(code(&err), codes::INVALID_FIELD);
    // A clock timing is not a webhook one.
    let interval = ScheduleSpec::Interval {
        every: 30,
        unit: ot_api::domain::IntervalUnit::Minutes,
    };
    assert!(
        rig.service
            .scheduling_create_webhook(rig.schedule(interval), WebhookConfig::default())
            .await
            .is_err()
    );
    // Nothing was left behind.
    assert!(rig.service.scheduling_list().await?.is_empty());

    // Edited, it keeps its URL and secret and takes the new config.
    let created = rig.webhook().await?;
    let id = created.item.schedule.id;
    let config = WebhookConfig {
        coalesce_window_secs: 30,
        ..WebhookConfig::default()
    };
    let mut draft = rig.draft(ScheduleSpec::Webhook);
    draft.name = "Renamed".to_owned();
    let item = rig
        .service
        .scheduling_update_webhook(id, draft, config.clone())
        .await?;
    assert_eq!(item.schedule.draft.name, "Renamed");
    let info = rig
        .service
        .scheduling_webhook(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no info"))?;
    assert_eq!(info.config, config);
    assert_eq!(rig.stored(id, "secret")?, created.secret);
    Ok(())
}

#[tokio::test]
async fn deliveries_page_newest_first() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let id = rig.webhook().await?.item.schedule.id;
    let store = rig.service.store();
    let now = UnixMillis::now();
    for n in 0..5 {
        store
            .record_webhook_delivery(
                id,
                &NewWebhookDelivery {
                    relay_delivery_id: format!("d{n}"),
                    received_at: UnixMillis(now.0 - 10_000 + n),
                    outcome: DeliveryOutcome::BadSignature,
                    reason: Some("no".to_owned()),
                    headers: Vec::new(),
                    body: Some(b"{}".to_vec()),
                    dedupe_key: None,
                },
                now,
            )
            .await?;
    }
    let first = rig.service.scheduling_deliveries(id, None, Some(2)).await?;
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.items[0].relay_delivery_id, "d4");
    let second = rig
        .service
        .scheduling_deliveries(id, first.next, Some(2))
        .await?;
    assert_eq!(second.items[0].relay_delivery_id, "d2");
    let third = rig
        .service
        .scheduling_deliveries(id, second.next, Some(2))
        .await?;
    assert_eq!(third.items.len(), 1);
    assert_eq!(third.items[0].relay_delivery_id, "d0");
    assert!(third.next.is_none());
    Ok(())
}

#[tokio::test]
async fn a_sample_renders_without_firing_and_shows_a_filter_refusing_it() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let config = WebhookConfig {
        conditions: vec![WebhookCondition {
            source: WebhookSource::Header,
            path: "x-event".to_owned(),
            operator: WebhookOperator::Equals,
            value: Some("push".to_owned()),
        }],
        ..WebhookConfig::default()
    };
    let created = rig
        .service
        .scheduling_create_webhook(rig.schedule(ScheduleSpec::Webhook), config)
        .await?;
    let id = created.item.schedule.id;
    let ok = rig
        .service
        .scheduling_test_delivery(
            id,
            vec![("x-event".to_owned(), "push".to_owned())],
            r#"{"ref":"refs/heads/main"}"#.to_owned(),
        )
        .await?;
    assert_eq!(ok.outcome, DeliveryOutcome::Accepted);
    let prompt = ok.prompt.unwrap_or_default();
    assert!(prompt.contains("refs/heads/main"), "{prompt}");
    assert!(!ok.runs_command);
    let no = rig
        .service
        .scheduling_test_delivery(id, Vec::new(), r#"{"ref":"x"}"#.to_owned())
        .await?;
    assert_eq!(no.outcome, DeliveryOutcome::Filtered);
    let bad = rig
        .service
        .scheduling_test_delivery(id, Vec::new(), "not json".to_owned())
        .await?;
    assert_eq!(bad.outcome, DeliveryOutcome::InvalidJson);
    // Nothing fired and nothing was recorded.
    let runs = rig.service.store().page_schedule_runs(id, None, 10).await?;
    assert!(runs.items.is_empty());
    assert!(
        rig.service
            .scheduling_deliveries(id, None, None)
            .await?
            .items
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn firing_by_hand_renders_the_payload_into_a_webhook_run() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let id = rig.webhook().await?.item.schedule.id;
    let started = rig
        .service
        .scheduling_fire_webhook(id, Some(r#"{"ref":"refs/heads/topic"}"#.to_owned()))
        .await?;
    assert_eq!(started.run.trigger, ScheduleRunTrigger::Webhook);
    let prompt = started.turn.expect("a turn").prompt;
    assert!(prompt.contains("refs/heads/topic"), "{prompt}");
    assert!(prompt.contains("webhook-data-"), "{prompt}");
    // A payload that is not JSON starts nothing.
    let err = rig
        .service
        .scheduling_fire_webhook(id, Some("nope".to_owned()))
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("fired"))?;
    assert_eq!(code(&err), codes::INVALID);
    Ok(())
}
