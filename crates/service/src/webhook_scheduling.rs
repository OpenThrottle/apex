//! The webhook half of the `scheduling.*` methods (plan 01a2a1b8, W7 to W11): make and edit a
//! webhook schedule, show its URL and secret once, rotate either, page its deliveries, render a
//! sample without firing, and fire one from this machine.
//!
//! An agent never reaches any of this (`ot-mcp` has no tool for it and the methods are not in an
//! agent's set); the callers here are local clients, checked again in each method.

use ot_api::domain::{
    DeliveryOutcome, NewSchedule, ScheduleDraft, ScheduleId, ScheduleSpec, UnixMillis,
    WEBHOOK_VIEW_LIMIT, WebhookConfig, WebhookDelivery, WebhookDeliveryId,
};
use ot_api::{
    ApiError, Cursor, FieldError, Page, RpcResult, ScheduleField, ScheduleListItem,
    ScheduleRunStarted, WEBHOOK_DELIVERIES_DEFAULT, WebhookCreated, WebhookInfo, WebhookRotated,
    WebhookTestResult,
};
use ot_webhook::{RenderInput, condition_holds, render_prompt};
use serde_json::Value;

use crate::Service;
use crate::agent_switches::schedule_repositories;
use crate::command_events::WebhookCall;
use crate::rpc::store_error;
use crate::webhook_intake::random_nonce;

/// The largest sample or local payload: the relay's own cap (W4).
const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;

fn spec_error(message: impl Into<String>) -> ApiError {
    ApiError::Field(FieldError::new(ScheduleField::Spec, message))
}

/// Whether a webhook config is allowed, as the editor's field on the timing.
fn check_config(config: &WebhookConfig) -> RpcResult<()> {
    config.validate().map_err(spec_error)?;
    Ok(())
}

impl Service {
    /// Make a webhook schedule and its endpoint; the URL and secret come back once.
    pub(crate) async fn create_webhook_schedule(
        &self,
        schedule: NewSchedule,
        config: WebhookConfig,
    ) -> RpcResult<WebhookCreated> {
        if schedule.draft.spec != ScheduleSpec::Webhook {
            return Err(spec_error("a webhook schedule's timing is {\"kind\":\"webhook\"}").into());
        }
        check_config(&config)?;
        let now = self.now();
        self.validate_schedule(&schedule.draft, now).await?;
        let created = self
            .store
            .create_schedule(schedule, now)
            .await
            .map_err(store_error)?;
        let (url, secret) = match self
            .issue_webhook_locally(created.id, config, true, true)
            .await
        {
            Ok((Some(url), Some(secret))) => (url, secret),
            Ok(_) => {
                self.discard_schedule(created.id).await;
                return Err(ApiError::Internal("no URL or secret was issued".to_owned()).into());
            }
            Err(message) => {
                // No endpoint, no schedule: it would only wait for deliveries nothing can send.
                self.discard_schedule(created.id).await;
                return Err(ApiError::Internal(format!(
                    "the webhook's URL and secret could not be made: {message}"
                ))
                .into());
            }
        };
        self.schedule_changed.notify_one();
        let created = self
            .store
            .get_schedule(created.id)
            .await
            .map_err(store_error)?
            .unwrap_or(created);
        Ok(WebhookCreated {
            item: self.schedule_item(created).await?,
            url,
            secret,
        })
    }

    /// Enabling a webhook schedule a v1 import brought in: it has settings but no endpoint, since
    /// v1's token and secret are never imported. Issue a new URL and secret and flag the schedule
    /// as needing its sender updated, so the app lists them to paste.
    pub(crate) async fn issue_imported_webhook(
        &self,
        id: ScheduleId,
        spec: &ScheduleSpec,
    ) -> RpcResult<()> {
        if *spec != ScheduleSpec::Webhook
            || self
                .store
                .get_schedule_webhook(id)
                .await
                .map_err(store_error)?
                .is_some()
        {
            return Ok(());
        }
        let config = self
            .store
            .imported_webhook_config(id)
            .await
            .map_err(store_error)?
            .unwrap_or_default();
        self.issue_webhook_locally(id, config, true, true)
            .await
            .map_err(|message| {
                ApiError::Internal(format!(
                    "the webhook's URL and secret could not be made: {message}"
                ))
            })?;
        self.store
            .set_webhook_sender_update(id, true)
            .await
            .map_err(store_error)?;
        self.store
            .clear_imported_webhook_config(id)
            .await
            .map_err(store_error)?;
        Ok(())
    }

    async fn discard_schedule(&self, id: ScheduleId) {
        if let Err(err) = self.store.delete_schedule(id, self.now()).await {
            tracing::warn!(%err, "could not remove a webhook schedule that was never usable");
        }
    }

    /// Replace a webhook schedule's fields and its config; the URL and secret stay.
    pub(crate) async fn update_webhook_schedule(
        &self,
        id: ScheduleId,
        draft: ScheduleDraft,
        config: WebhookConfig,
    ) -> RpcResult<ScheduleListItem> {
        let current = self
            .store
            .get_schedule(id)
            .await
            .map_err(store_error)?
            .filter(|schedule| schedule.deleted_at.is_none())
            .ok_or_else(|| ApiError::NotFound("schedule".to_owned()))?;
        if current.draft.spec != ScheduleSpec::Webhook || draft.spec != ScheduleSpec::Webhook {
            return Err(spec_error("a webhook schedule stays a webhook schedule").into());
        }
        check_config(&config)?;
        let now = self.now();
        self.validate_schedule(&draft, now).await?;
        self.store
            .update_schedule(id, draft, now)
            .await
            .map_err(store_error)?;
        self.store
            .set_webhook_config(id, &config, now)
            .await
            .map_err(store_error)?;
        self.schedule_changed.notify_one();
        let updated = self
            .store
            .get_schedule(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("schedule".to_owned()))?;
        self.schedule_item(updated).await
    }

    /// A webhook schedule's settings: never the token or the secret.
    pub(crate) async fn webhook_info(&self, id: ScheduleId) -> RpcResult<Option<WebhookInfo>> {
        let Some(endpoint) = self
            .store
            .get_schedule_webhook(id)
            .await
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        let needs_sender_update = self
            .store
            .webhook_sender_updates()
            .await
            .map_err(store_error)?
            .iter()
            .any(|(flagged, _)| *flagged == id);
        Ok(Some(WebhookInfo {
            schedule_id: id,
            config: endpoint.config,
            relay_url: self.webhook_relay_base_url(),
            rotated_at: endpoint.rotated_at,
            needs_sender_update,
        }))
    }

    /// Replace the token or the secret; the old one stops working before this returns.
    pub(crate) async fn rotate_webhook(
        &self,
        id: ScheduleId,
        token: bool,
    ) -> RpcResult<WebhookRotated> {
        let endpoint = self
            .store
            .get_schedule_webhook(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("webhook endpoint".to_owned()))?;
        let (url, secret) = self
            .issue_webhook_locally(id, endpoint.config, token, !token)
            .await
            .map_err(ApiError::Internal)?;
        Ok(WebhookRotated { url, secret })
    }

    /// One page of a schedule's recorded deliveries, newest first.
    pub(crate) async fn webhook_deliveries_page(
        &self,
        schedule_id: ScheduleId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> RpcResult<Page<WebhookDelivery>> {
        let limit = limit
            .unwrap_or(WEBHOOK_DELIVERIES_DEFAULT)
            .clamp(1, WEBHOOK_VIEW_LIMIT) as usize;
        let all = self
            .store
            .list_webhook_deliveries(schedule_id, self.now())
            .await
            .map_err(store_error)?;
        let start = match after {
            Some(cursor) => {
                let (at, id) = cursor.decode::<WebhookDeliveryId>()?;
                let key = (at.0, id.to_string());
                all.iter()
                    .position(|d| (d.received_at.0, d.id.to_string()) < key)
                    .unwrap_or(all.len())
            }
            None => 0,
        };
        let items: Vec<WebhookDelivery> = all.into_iter().skip(start).collect();
        let more = items.len() > limit;
        let items: Vec<WebhookDelivery> = items.into_iter().take(limit).collect();
        let next = more
            .then(|| items.last().map(|d| Cursor::new(d.received_at, d.id)))
            .flatten();
        Ok(Page { items, next })
    }

    /// Render a sample through a schedule's filters and template, firing nothing.
    pub(crate) async fn webhook_test(
        &self,
        schedule_id: ScheduleId,
        headers: Vec<(String, String)>,
        payload: &str,
    ) -> RpcResult<WebhookTestResult> {
        let schedule = self
            .store
            .get_schedule(schedule_id)
            .await
            .map_err(store_error)?
            .filter(|schedule| schedule.deleted_at.is_none())
            .ok_or_else(|| ApiError::NotFound("schedule".to_owned()))?;
        let config = self
            .store
            .get_schedule_webhook(schedule_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("webhook endpoint".to_owned()))?
            .config;
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(ApiError::Invalid("the sample is over 1 MiB".to_owned()).into());
        }
        let runs_command = schedule.draft.command().is_some();
        let parsed: Value = match serde_json::from_str(payload) {
            Ok(parsed) => parsed,
            Err(err) => {
                return Ok(WebhookTestResult {
                    outcome: DeliveryOutcome::InvalidJson,
                    reason: Some(format!("the body is not JSON: {err}")),
                    prompt: None,
                    runs_command,
                });
            }
        };
        let refused = config
            .conditions
            .iter()
            .find(|condition| !condition_holds(condition, &headers, &parsed))
            .map(|condition| {
                format!(
                    "the {} {} {} condition did not hold",
                    condition.source, condition.path, condition.operator
                )
            });
        let prompt = (!runs_command).then(|| {
            render_prompt(
                &schedule.draft.prompt,
                &RenderInput {
                    payload: &parsed,
                    headers: &headers,
                },
                &random_nonce(),
            )
        });
        Ok(WebhookTestResult {
            outcome: if refused.is_some() {
                DeliveryOutcome::Filtered
            } else {
                DeliveryOutcome::Accepted
            },
            reason: refused,
            prompt,
            runs_command,
        })
    }

    /// `ot schedule fire`: the same templating as a delivery, or for a command the same event file;
    /// trigger `webhook`, no signature. It waits its turn on a schedule that queues.
    pub(crate) async fn fire_webhook_locally(
        &self,
        id: ScheduleId,
        payload: Option<String>,
    ) -> RpcResult<ScheduleRunStarted> {
        let schedule = self
            .store
            .get_schedule(id)
            .await
            .map_err(store_error)?
            .filter(|schedule| schedule.deleted_at.is_none())
            .ok_or_else(|| ApiError::NotFound("schedule".to_owned()))?;
        if schedule.draft.spec != ScheduleSpec::Webhook {
            return Err(spec_error("only a webhook schedule is fired this way").into());
        }
        self.refuse_agent_off(
            &schedule.draft.driver,
            &schedule_repositories(&schedule.draft),
        )
        .await?;
        let text = payload.unwrap_or_else(|| "{}".to_owned());
        if text.len() > MAX_PAYLOAD_BYTES {
            return Err(ApiError::Invalid("the payload is over 1 MiB".to_owned()).into());
        }
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|err| ApiError::Invalid(format!("the payload is not JSON: {err}")))?;
        let _starting = self.start_lock().await;
        let wait = self.wait_by_hand(&schedule).await?;
        if schedule.draft.command().is_some() {
            let call = WebhookCall::new(None, &[], &[], &text, Some(&parsed));
            let run = self
                .fire_webhook_command(&schedule, call, None, wait.as_deref(), self.now())
                .await
                .map_err(store_error)?;
            self.schedule_changed.notify_one();
            return Ok(ScheduleRunStarted {
                run,
                chat: None,
                turn: None,
                queued: wait.is_some(),
            });
        }
        let prompt = render_prompt(
            &schedule.draft.prompt,
            &RenderInput {
                payload: &parsed,
                headers: &[],
            },
            &random_nonce(),
        );
        let now: UnixMillis = self.now();
        if let Some(reason) = &wait {
            let run = self
                .queue_webhook_prompt(&schedule, &prompt, None, reason, now)
                .await
                .map_err(store_error)?;
            return Ok(ScheduleRunStarted {
                run,
                chat: None,
                turn: None,
                queued: true,
            });
        }
        let fired = self
            .store
            .fire_webhook_schedule(id, &prompt, None, now)
            .await
            .map_err(store_error)?;
        self.steer_fired_run(&schedule, &fired).await;
        let run = self
            .store
            .get_schedule_run(fired.run.id)
            .await
            .map_err(store_error)?
            .unwrap_or(fired.run);
        self.schedule_changed.notify_one();
        Ok(ScheduleRunStarted {
            queued: fired.turn.job_id.is_none(),
            run,
            chat: Some(fired.chat),
            turn: Some(fired.turn),
        })
    }
}
