//! What becomes of a pulled delivery (plan 01a2a1b8, W8 to W10): verify → filter → dedupe →
//! coalesce → rate cap → overlap → render → fire, or wait its turn (`automation_queue`). A command
//! automation has no prompt to render: its command gets the original request in its event file
//! instead (plan 735b50a9, C4).
//!
//! The rules are pure functions in `ot-webhook`; this reads what they need from the store and the
//! secret store, and writes exactly one outcome per delivery. Only `accepted` writes a run, in the
//! same transaction as the delivery's row (`Store::fire_webhook_automation`). A delivery nothing is
//! left to decide for (its automation was deleted, its token revoked) is marked handled and logged.

use ot_api::domain::{
    Automation, AutomationRun, AutomationRunId, AutomationRunTrigger, DeliveryOutcome,
    NewWebhookDelivery, UnixMillis, WebhookEndpoint,
};
use ot_store::{InboxDelivery, StoreError, WaitingFire};
use ot_webhook::{
    DEDUPE_MEMORY_MILLIS, Facts, HOUR_MILLIS, MINUTE_MILLIS, RenderInput, Screened, admit,
    nonce_from_bytes, redact_headers, relay_refusal, render_prompt, screen,
};
use ot_webhook_wire::SealedRequest;

use crate::Service;
use crate::automation_queue::Admission;
use crate::command_events::WebhookCall;

impl Service {
    /// Decide every delivery in the inbox, oldest first. A store failure leaves the rest pending
    /// for the next pass; nothing is decided twice, since the delivery's row is unique.
    pub(crate) async fn process_webhook_inbox(&self) {
        let pending = match self.store.webhook_inbox_pending().await {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "could not read the webhook inbox");
                return;
            }
        };
        for delivery in pending {
            if let Err(err) = self.intake_delivery(&delivery).await {
                tracing::warn!(%err, id = delivery.relay_delivery_id, "a webhook delivery could not be decided");
                return;
            }
            if let Err(err) = self
                .store
                .mark_webhook_inbox_handled(
                    &delivery.relay_url,
                    &delivery.account,
                    delivery.relay_delivery_id,
                    self.now(),
                )
                .await
            {
                tracing::warn!(%err, "could not mark a webhook delivery handled");
                return;
            }
        }
    }

    /// One delivery's one outcome. `Ok` means it is decided (recorded, or nothing to record).
    pub(crate) async fn intake_delivery(
        &self,
        delivery: &InboxDelivery,
    ) -> Result<Option<DeliveryOutcome>, StoreError> {
        let Some(automation_id) = self
            .store
            .webhook_automation_for_token(&delivery.token_hash)
            .await?
        else {
            tracing::info!(
                id = delivery.relay_delivery_id,
                "a webhook delivery's automation is gone"
            );
            return Ok(None);
        };
        let (Some(automation), Some(endpoint)) = (
            self.store.get_automation(automation_id).await?,
            self.store.get_automation_webhook(automation_id).await?,
        ) else {
            return Ok(None);
        };
        let request: SealedRequest = serde_json::from_slice(&delivery.request)
            .map_err(|err| StoreError::Invalid(format!("an unreadable delivery: {err}")))?;
        let body = decode_body(&request.body);
        let mut record = NewWebhookDelivery {
            relay_delivery_id: format!(
                "{}#{}:{}",
                delivery.relay_url, delivery.account, delivery.relay_delivery_id
            ),
            received_at: delivery.received_at,
            outcome: DeliveryOutcome::Accepted,
            reason: None,
            headers: redact_headers(&request.headers),
            body: Some(body.clone()),
            dedupe_key: None,
        };

        // What the relay itself refused or held too long: nothing to check.
        let now = self.now();
        if let Some(refusal) = relay_refusal(&delivery.status, delivery.received_at.0, now.0) {
            if refusal.outcome == DeliveryOutcome::TooLarge {
                record.body = None;
            }
            return self
                .refuse_delivery(&automation, record, refusal.outcome, refusal.reason)
                .await;
        }

        let secret =
            match ot_agents::secrets::get(&self.mcp.secrets, endpoint.secret_ref.as_str()).await {
                Ok(Some(secret)) => secret,
                // No secret to check against: nothing can pass, so nothing runs.
                Ok(None) | Err(_) => {
                    let reason = "the webhook's secret is missing from the secret store".to_owned();
                    return self
                        .refuse_delivery(&automation, record, DeliveryOutcome::BadSignature, reason)
                        .await;
                }
            };
        let screened = match screen(
            &endpoint.config,
            secret.expose().as_bytes(),
            &request.headers,
            &body,
            delivery.received_at.0 / 1000,
        ) {
            Ok(screened) => screened,
            Err(refusal) => {
                return self
                    .refuse_delivery(&automation, record, refusal.outcome, refusal.reason)
                    .await;
            }
        };
        record.dedupe_key.clone_from(&screened.key);

        let _starting = self.start_lock().await;
        let (overlap, wait) = match self.admission(&automation).await? {
            Admission::Start => (None, None),
            Admission::Wait(why) => (None, Some(why)),
            Admission::Skip(why) => (Some(why), None),
        };
        let facts = self
            .webhook_facts(
                &automation,
                &endpoint,
                &screened,
                delivery.received_at,
                overlap,
            )
            .await?;
        if let Err(refusal) = admit(&endpoint.config, &screened, &facts, delivery.received_at.0) {
            return self
                .refuse_delivery(&automation, record, refusal.outcome, refusal.reason)
                .await;
        }

        if let Some(why) = self.automation_agent_refusal(&automation).await? {
            return self
                .refuse_delivery(&automation, record, DeliveryOutcome::Filtered, why)
                .await;
        }

        let fired = if automation.draft.command().is_some() {
            let token_ref = self.webhook_token_ref(automation.id);
            let token = ot_agents::secrets::get(&self.mcp.secrets, token_ref)
                .await
                .ok()
                .flatten();
            let call = WebhookCall::new(
                Some(&request.method),
                &request.headers,
                &[
                    secret.expose(),
                    token.as_ref().map_or("", |token| token.expose()),
                ],
                // JSON, or it would not have been screened, and so UTF-8.
                std::str::from_utf8(&body).unwrap_or_default(),
                Some(&screened.payload),
            );
            let fired = self
                .fire_webhook_command(&automation, call, Some(&record), wait.as_deref(), now)
                .await;
            // The scheduler keeps the Mac awake while it runs.
            self.automation_changed().notify_one();
            fired.map(drop)
        } else {
            let prompt = render_prompt(
                &automation.draft.prompt,
                &RenderInput {
                    payload: &screened.payload,
                    headers: &request.headers,
                },
                &random_nonce(),
            );
            match &wait {
                Some(reason) => self
                    .queue_webhook_prompt(&automation, &prompt, Some(&record), reason, now)
                    .await
                    .map(drop),
                None => self
                    .store
                    .fire_webhook_automation(automation.id, &prompt, Some(&record), now)
                    .await
                    .map(drop),
            }
        };
        match fired {
            Ok(()) => Ok(Some(DeliveryOutcome::Accepted)),
            // Recorded before (a crash between the fire and marking the inbox): decided.
            Err(StoreError::Invalid(message)) if message.contains("already recorded") => Ok(None),
            Err(StoreError::Invalid(message)) => {
                let reason = format!("could not start a run: {message}");
                self.refuse_delivery(&automation, record, DeliveryOutcome::Filtered, reason)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    /// Record a webhook run that waits its turn, with the prompt it will send.
    pub(crate) async fn queue_webhook_prompt(
        &self,
        automation: &Automation,
        prompt: &str,
        delivery: Option<&NewWebhookDelivery>,
        reason: &str,
        now: UnixMillis,
    ) -> Result<AutomationRun, StoreError> {
        let fire = WaitingFire {
            run_id: AutomationRunId::new_v7(),
            trigger: AutomationRunTrigger::Webhook,
            scheduled_for: now,
            prompt: Some(prompt),
            delivery,
            item: None,
            reason,
            as_agent: false,
        };
        self.queue_run(automation, fire, None, now).await
    }

    async fn webhook_facts(
        &self,
        automation: &Automation,
        endpoint: &WebhookEndpoint,
        screened: &Screened,
        received: UnixMillis,
        overlap: Option<String>,
    ) -> Result<Facts, StoreError> {
        let key_seen = match &screened.key {
            Some(key) => {
                self.store
                    .webhook_key_seen(
                        automation.id,
                        key,
                        UnixMillis(received.0 - DEDUPE_MEMORY_MILLIS),
                    )
                    .await?
            }
            None => false,
        };
        let (last_minute, _) = self
            .store
            .webhook_accepted_since(automation.id, UnixMillis(received.0 - MINUTE_MILLIS))
            .await?;
        let (last_hour, _) = self
            .store
            .webhook_accepted_since(automation.id, UnixMillis(received.0 - HOUR_MILLIS))
            .await?;
        let window = i64::from(endpoint.config.coalesce_window_secs) * 1000;
        let last_accepted_at = if window > 0 {
            self.store
                .webhook_accepted_since(automation.id, UnixMillis(received.0 - window))
                .await?
                .1
                .map(|at| at.0)
        } else {
            None
        };
        Ok(Facts {
            key_seen,
            accepted_last_minute: last_minute,
            accepted_last_hour: last_hour,
            last_accepted_at,
            overlap,
        })
    }

    async fn refuse_delivery(
        &self,
        automation: &Automation,
        mut record: NewWebhookDelivery,
        outcome: DeliveryOutcome,
        reason: String,
    ) -> Result<Option<DeliveryOutcome>, StoreError> {
        record.outcome = outcome;
        record.reason = Some(reason);
        match self
            .store
            .record_webhook_delivery(automation.id, &record, self.now())
            .await
        {
            Ok(_) => Ok(Some(outcome)),
            Err(StoreError::Invalid(message)) if message.contains("already recorded") => Ok(None),
            Err(err) => Err(err),
        }
    }
}

fn decode_body(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap_or_default()
}

pub(crate) fn random_nonce() -> String {
    let mut bytes = [0u8; 16];
    // A failure leaves the zero nonce, which a sender still cannot guess is the one in use only if
    // randomness never fails; treat it as fatal for the tag's secrecy by mixing in the clock.
    if getrandom::fill(&mut bytes).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        bytes = now.to_le_bytes();
    }
    nonce_from_bytes(bytes)
}
