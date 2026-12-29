//! Webhook schedules (plan 01a2a1b8, W7 to W10): a schedule's relay endpoint, every delivery
//! otd pulled for it with the one outcome it got, and the relay tokens waiting to be revoked.
//!
//! The store holds no policy about signatures, filters or rate caps: otd's service decides an
//! outcome and writes it here. What the store guarantees is the shape: a delivery and the run
//! it started land in one transaction (`fire_webhook_schedule`), a relay delivery id is recorded
//! once, and deleting a schedule leaves no endpoint or delivery behind and queues its token for
//! revoking, so the relay stops accepting it (v1's follow-up listed the opposite: trigger rows
//! left after a delete).

use ot_api::domain::{
    DeliveryOutcome, NewWebhookDelivery, ScheduleId, ScheduleRunId, UnixMillis,
    WEBHOOK_BODY_RETENTION_MILLIS, WEBHOOK_ROW_RETENTION_MILLIS, WEBHOOK_VIEW_LIMIT, WebhookConfig,
    WebhookDelivery, WebhookDeliveryId, WebhookEndpoint,
};
use sqlx::SqliteConnection;

use crate::events::record_change;
use crate::schedules::live_schedule_in;
use crate::{Change, Store, StoreError};

/// What a delivery's row is written with besides the delivery itself.
pub(crate) struct DeliveryInsert<'a> {
    pub outcome: DeliveryOutcome,
    pub run_id: Option<&'a str>,
    pub rendered_prompt: Option<&'a str>,
}

/// A relay token waiting to be revoked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookRevocation {
    pub token_hash: String,
    pub relay_endpoint_id: String,
}

/// An endpoint to store for a webhook schedule. The token and secret are made by the caller; only
/// the token's hash and the secret's Keychain name are stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewWebhookEndpoint {
    pub relay_endpoint_id: String,
    pub token_hash: String,
    pub secret_ref: String,
    pub config: WebhookConfig,
}

/// Insert a delivery row. A relay delivery id seen before is refused.
pub(crate) async fn insert_delivery_in(
    conn: &mut SqliteConnection,
    schedule_id: &str,
    delivery: &NewWebhookDelivery,
    record: DeliveryInsert<'_>,
    now: UnixMillis,
) -> Result<WebhookDeliveryId, StoreError> {
    let id = WebhookDeliveryId::new_v7();
    let id_text = id.to_string();
    let outcome = record.outcome.as_str();
    let headers = serde_json::to_string(&delivery.headers).map_err(StoreError::corrupt)?;
    let received = delivery.received_at.0;
    let created = now.0;
    let result = sqlx::query!(
        "INSERT INTO webhook_deliveries (id, schedule_id, relay_delivery_id, received_at, outcome,
                                         reason, headers, body, rendered_prompt, dedupe_key,
                                         run_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        id_text,
        schedule_id,
        delivery.relay_delivery_id,
        received,
        outcome,
        delivery.reason,
        headers,
        delivery.body,
        record.rendered_prompt,
        delivery.dedupe_key,
        record.run_id,
        created,
    )
    .execute(conn)
    .await;
    match result {
        Ok(_) => Ok(id),
        Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
            Err(StoreError::Invalid(format!(
                "delivery {} was already recorded",
                delivery.relay_delivery_id
            )))
        }
        Err(err) => Err(StoreError::or_missing(err, "schedule")),
    }
}

/// Remove a schedule's endpoint and deliveries, queueing its relay token for revoking.
pub(crate) async fn remove_webhook_in(
    conn: &mut SqliteConnection,
    schedule_id: &str,
    now: UnixMillis,
) -> Result<(), StoreError> {
    let created = now.0;
    sqlx::query!(
        "INSERT OR IGNORE INTO webhook_revocations (token_hash, relay_endpoint_id, created_at)
         SELECT token_hash, relay_endpoint_id, ?2 FROM schedule_webhooks WHERE schedule_id = ?1",
        schedule_id,
        created,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM schedule_webhooks WHERE schedule_id = ?1",
        schedule_id
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM webhook_deliveries WHERE schedule_id = ?1",
        schedule_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

struct DeliveryRow {
    id: String,
    schedule_id: String,
    relay_delivery_id: String,
    received_at: i64,
    outcome: String,
    reason: Option<String>,
    headers: String,
    body: Option<Vec<u8>>,
    rendered_prompt: Option<String>,
    runs_command: bool,
    run_id: Option<String>,
}

impl TryFrom<DeliveryRow> for WebhookDelivery {
    type Error = StoreError;

    fn try_from(row: DeliveryRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            schedule_id: row.schedule_id.parse().map_err(StoreError::corrupt)?,
            relay_delivery_id: row.relay_delivery_id,
            received_at: UnixMillis(row.received_at),
            outcome: row.outcome.parse().map_err(StoreError::corrupt)?,
            reason: row.reason,
            headers: serde_json::from_str(&row.headers).map_err(StoreError::corrupt)?,
            body: row.body,
            rendered_prompt: row.rendered_prompt,
            runs_command: row.runs_command,
            run_id: row
                .run_id
                .map(|id| id.parse::<ScheduleRunId>())
                .transpose()
                .map_err(StoreError::corrupt)?,
        })
    }
}

impl Store {
    /// Set a webhook schedule's endpoint: its first, or a rotation. A rotation (a different token
    /// hash) queues the old token for revoking, so the old URL stops at once. The schedule must
    /// be live.
    ///
    /// # Errors
    /// `Invalid` for a bad config; `NotFound` when the schedule is not there.
    pub async fn set_schedule_webhook(
        &self,
        schedule_id: ScheduleId,
        endpoint: NewWebhookEndpoint,
        now: UnixMillis,
    ) -> Result<WebhookEndpoint, StoreError> {
        endpoint.config.validate().map_err(StoreError::Invalid)?;
        let id = schedule_id.to_string();
        let config = serde_json::to_string(&endpoint.config).map_err(StoreError::corrupt)?;
        let rotated = now.0;
        let mut tx = self.begin().await?;
        live_schedule_in(&mut tx, &id).await?;
        let old = sqlx::query!(
            "SELECT token_hash, relay_endpoint_id FROM schedule_webhooks WHERE schedule_id = ?1",
            id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(old) = old.filter(|old| old.token_hash != endpoint.token_hash) {
            sqlx::query!(
                "INSERT OR IGNORE INTO webhook_revocations
                     (token_hash, relay_endpoint_id, created_at) VALUES (?1, ?2, ?3)",
                old.token_hash,
                old.relay_endpoint_id,
                rotated,
            )
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query!(
            "INSERT INTO schedule_webhooks (schedule_id, relay_endpoint_id, token_hash, secret_ref,
                                            config, rotated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (schedule_id) DO UPDATE SET
                 relay_endpoint_id = excluded.relay_endpoint_id,
                 token_hash = excluded.token_hash, secret_ref = excluded.secret_ref,
                 config = excluded.config, rotated_at = excluded.rotated_at",
            id,
            endpoint.relay_endpoint_id,
            endpoint.token_hash,
            endpoint.secret_ref,
            config,
            rotated,
        )
        .execute(&mut *tx)
        .await?;
        // A token being re-registered is no longer one to revoke.
        sqlx::query!(
            "DELETE FROM webhook_revocations WHERE token_hash = ?1",
            endpoint.token_hash
        )
        .execute(&mut *tx)
        .await?;
        let change = record_change(&mut tx, Change::ScheduleChanged(schedule_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(WebhookEndpoint {
            schedule_id,
            relay_endpoint_id: endpoint.relay_endpoint_id,
            token_hash: endpoint.token_hash,
            secret_ref: endpoint.secret_ref,
            config: endpoint.config,
            rotated_at: now,
        })
    }

    /// Replace a webhook schedule's config, leaving its token, secret and `rotated_at` as they are.
    ///
    /// # Errors
    /// `Invalid` for a bad config; `NotFound` when the schedule has no endpoint.
    pub async fn set_webhook_config(
        &self,
        schedule_id: ScheduleId,
        config: &WebhookConfig,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        config.validate().map_err(StoreError::Invalid)?;
        let id = schedule_id.to_string();
        let json = serde_json::to_string(config).map_err(StoreError::corrupt)?;
        let mut tx = self.begin().await?;
        live_schedule_in(&mut tx, &id).await?;
        let updated = sqlx::query!(
            "UPDATE schedule_webhooks SET config = ?2 WHERE schedule_id = ?1",
            id,
            json
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(StoreError::NotFound("webhook endpoint"));
        }
        let change = record_change(&mut tx, Change::ScheduleChanged(schedule_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }

    /// A schedule's endpoint, if it has one.
    pub async fn get_schedule_webhook(
        &self,
        schedule_id: ScheduleId,
    ) -> Result<Option<WebhookEndpoint>, StoreError> {
        let id = schedule_id.to_string();
        let row = sqlx::query!(
            "SELECT relay_endpoint_id, token_hash, secret_ref, config, rotated_at
             FROM schedule_webhooks WHERE schedule_id = ?1",
            id
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(WebhookEndpoint {
                schedule_id,
                relay_endpoint_id: row.relay_endpoint_id,
                token_hash: row.token_hash,
                secret_ref: row.secret_ref,
                config: serde_json::from_str(&row.config).map_err(StoreError::corrupt)?,
                rotated_at: UnixMillis(row.rotated_at),
            })
        })
        .transpose()
    }

    /// The schedule an endpoint's token hash belongs to: where a pulled delivery goes.
    pub async fn webhook_schedule_for_token(
        &self,
        token_hash: &str,
    ) -> Result<Option<ScheduleId>, StoreError> {
        let id = sqlx::query_scalar!(
            r#"SELECT w.schedule_id AS "id!" FROM schedule_webhooks w
               JOIN schedules s ON s.id = w.schedule_id AND s.deleted_at IS NULL
               WHERE w.token_hash = ?1"#,
            token_hash
        )
        .fetch_optional(&self.pool)
        .await?;
        id.map(|id| id.parse().map_err(StoreError::corrupt))
            .transpose()
    }

    /// Record a delivery that did not start a run (any outcome but `accepted`). Recording the
    /// relay's delivery id again is refused.
    ///
    /// # Errors
    /// `Invalid` for an `accepted` outcome (that goes through `fire_webhook_schedule`) or a
    /// delivery already recorded.
    pub async fn record_webhook_delivery(
        &self,
        schedule_id: ScheduleId,
        delivery: &NewWebhookDelivery,
        now: UnixMillis,
    ) -> Result<WebhookDelivery, StoreError> {
        if delivery.outcome == DeliveryOutcome::Accepted {
            return Err(StoreError::Invalid(
                "an accepted delivery is recorded with its run".to_owned(),
            ));
        }
        let id = schedule_id.to_string();
        let mut tx = self.begin().await?;
        live_schedule_in(&mut tx, &id).await?;
        let record = DeliveryInsert {
            outcome: delivery.outcome,
            run_id: None,
            rendered_prompt: None,
        };
        let delivery_id = insert_delivery_in(&mut tx, &id, delivery, record, now).await?;
        let change = record_change(&mut tx, Change::ScheduleRunChanged(schedule_id), now).await?;
        let recorded = get_delivery_in(&mut tx, &delivery_id.to_string())
            .await?
            .ok_or(StoreError::NotFound("webhook delivery"))?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(recorded)
    }

    /// A schedule's deliveries, newest first: at most [`WEBHOOK_VIEW_LIMIT`], none older than 7
    /// days (W10).
    pub async fn list_webhook_deliveries(
        &self,
        schedule_id: ScheduleId,
        now: UnixMillis,
    ) -> Result<Vec<WebhookDelivery>, StoreError> {
        let id = schedule_id.to_string();
        let since = now.0 - WEBHOOK_BODY_RETENTION_MILLIS;
        let limit = i64::from(WEBHOOK_VIEW_LIMIT);
        sqlx::query_as!(
            DeliveryRow,
            r#"SELECT id AS "id!", schedule_id AS "schedule_id!",
                      relay_delivery_id AS "relay_delivery_id!",
                      received_at AS "received_at!", outcome AS "outcome!", reason,
                      headers AS "headers!", body, rendered_prompt, run_id,
                      EXISTS (SELECT 1 FROM schedule_runs r
                              WHERE r.id = run_id AND r.command IS NOT NULL)
                          AS "runs_command!: bool"
               FROM webhook_deliveries
               WHERE schedule_id = ?1 AND received_at >= ?2
               ORDER BY received_at DESC, id DESC LIMIT ?3"#,
            id,
            since,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(WebhookDelivery::try_from)
        .collect()
    }

    /// Whether an accepted delivery of this schedule carried `key` at or after `since`: a
    /// duplicate (W9 remembers a key for 7 days).
    pub async fn webhook_key_seen(
        &self,
        schedule_id: ScheduleId,
        key: &str,
        since: UnixMillis,
    ) -> Result<bool, StoreError> {
        let id = schedule_id.to_string();
        let since = since.0;
        let seen = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM webhook_deliveries
                              WHERE schedule_id = ?1 AND dedupe_key = ?2 AND outcome = 'accepted'
                                AND received_at >= ?3) AS "seen!: bool""#,
            id,
            key,
            since,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(seen)
    }

    /// How many deliveries of this schedule were accepted at or after `since`, and when the last
    /// one was: what the rate caps and the coalescing window read.
    pub async fn webhook_accepted_since(
        &self,
        schedule_id: ScheduleId,
        since: UnixMillis,
    ) -> Result<(u32, Option<UnixMillis>), StoreError> {
        let id = schedule_id.to_string();
        let since = since.0;
        let row = sqlx::query!(
            r#"SELECT COUNT(*) AS "count!: i64", MAX(received_at) AS "latest: i64"
               FROM webhook_deliveries
               WHERE schedule_id = ?1 AND outcome = 'accepted' AND received_at >= ?2"#,
            id,
            since,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok((
            u32::try_from(row.count).unwrap_or(u32::MAX),
            row.latest.map(UnixMillis),
        ))
    }

    /// Prune per W10: bodies and rendered prompts after 7 days, outcome rows after 30. Returns
    /// how many rows were emptied and how many deleted.
    pub async fn prune_webhook_deliveries(
        &self,
        now: UnixMillis,
    ) -> Result<(u64, u64), StoreError> {
        let bodies_before = now.0 - WEBHOOK_BODY_RETENTION_MILLIS;
        let rows_before = now.0 - WEBHOOK_ROW_RETENTION_MILLIS;
        let mut tx = self.begin().await?;
        let deleted = sqlx::query!(
            "DELETE FROM webhook_deliveries WHERE received_at < ?1",
            rows_before
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let emptied = sqlx::query!(
            "UPDATE webhook_deliveries SET body = NULL, rendered_prompt = NULL
             WHERE received_at < ?1 AND (body IS NOT NULL OR rendered_prompt IS NOT NULL)",
            bodies_before
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok((emptied, deleted))
    }

    /// Relay tokens waiting to be revoked, oldest first.
    pub async fn pending_webhook_revocations(&self) -> Result<Vec<WebhookRevocation>, StoreError> {
        Ok(sqlx::query!(
            "SELECT token_hash, relay_endpoint_id FROM webhook_revocations
             ORDER BY created_at, token_hash"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| WebhookRevocation {
            token_hash: row.token_hash,
            relay_endpoint_id: row.relay_endpoint_id,
        })
        .collect())
    }

    /// The relay confirmed a revoke: forget it.
    pub async fn complete_webhook_revocation(&self, token_hash: &str) -> Result<(), StoreError> {
        sqlx::query!(
            "DELETE FROM webhook_revocations WHERE token_hash = ?1",
            token_hash
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

async fn get_delivery_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<WebhookDelivery>, StoreError> {
    sqlx::query_as!(
        DeliveryRow,
        r#"SELECT id AS "id!", schedule_id AS "schedule_id!",
                  relay_delivery_id AS "relay_delivery_id!",
                  received_at AS "received_at!", outcome AS "outcome!", reason,
                  headers AS "headers!", body, rendered_prompt, run_id,
                      EXISTS (SELECT 1 FROM schedule_runs r
                              WHERE r.id = run_id AND r.command IS NOT NULL)
                          AS "runs_command!: bool"
           FROM webhook_deliveries WHERE id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(WebhookDelivery::try_from)
    .transpose()
}

impl Store {
    /// Keep the webhook settings a v1 import brought for a schedule, until it is enabled and gets
    /// an endpoint. A re-import replaces them.
    ///
    /// # Errors
    /// `Invalid` for a bad config.
    pub async fn set_imported_webhook_config(
        &self,
        schedule_id: ScheduleId,
        config: &WebhookConfig,
    ) -> Result<(), StoreError> {
        config.validate().map_err(StoreError::Invalid)?;
        let id = schedule_id.to_string();
        let json = serde_json::to_string(config).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "INSERT INTO schedule_webhook_imports (schedule_id, config) VALUES (?1, ?2)
             ON CONFLICT (schedule_id) DO UPDATE SET config = excluded.config",
            id,
            json
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The settings a v1 import left for a schedule that has no endpoint yet.
    pub async fn imported_webhook_config(
        &self,
        schedule_id: ScheduleId,
    ) -> Result<Option<WebhookConfig>, StoreError> {
        let id = schedule_id.to_string();
        let json = sqlx::query_scalar!(
            "SELECT config FROM schedule_webhook_imports WHERE schedule_id = ?1",
            id
        )
        .fetch_optional(&self.pool)
        .await?;
        json.map(|json| serde_json::from_str(&json).map_err(StoreError::corrupt))
            .transpose()
    }

    /// Forget the imported settings once the schedule has its endpoint.
    pub async fn clear_imported_webhook_config(
        &self,
        schedule_id: ScheduleId,
    ) -> Result<(), StoreError> {
        let id = schedule_id.to_string();
        sqlx::query!(
            "DELETE FROM schedule_webhook_imports WHERE schedule_id = ?1",
            id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
