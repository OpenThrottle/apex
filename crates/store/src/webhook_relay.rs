//! otd's end of the webhook relay (plan 01a2a1b8, W4 to W6): the account it registered, the
//! deliveries it pulled, and which automations' senders need a new URL.
//!
//! A pulled delivery is written to the inbox before otd tells the relay to drop its copy. The inbox
//! key is the relay's, so a pull repeated after a lost acknowledgement inserts nothing: the intake
//! pipeline sees each delivery once.

use ot_api::domain::{AutomationId, UnixMillis, WEBHOOK_BODY_RETENTION_MILLIS};

use crate::{Store, StoreError};

/// The relay account this otd holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookRelayAccount {
    pub account: String,
    /// The relay it was registered on.
    pub url: String,
    pub registered_at: UnixMillis,
    pub last_pull_at: Option<UnixMillis>,
    /// Deliveries the relay dropped unseen (24 hours, a full mailbox) since the user last dismissed
    /// the notice; zero when there is no gap.
    pub gap_expired: u64,
    pub gap_dropped: u64,
    /// When the gap was last noticed.
    pub gap_at: Option<UnixMillis>,
}

/// A decrypted delivery to write to the inbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewInboxDelivery {
    pub relay_delivery_id: u64,
    pub token_hash: String,
    pub received_at: UnixMillis,
    /// `accepted`, `tooLarge` or `rateLimited`, as the relay says.
    pub status: String,
    pub size: u64,
    /// The sealed request, opened, as JSON.
    pub request: Vec<u8>,
}

/// A delivery in the inbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxDelivery {
    pub relay_url: String,
    pub account: String,
    pub relay_delivery_id: u64,
    pub token_hash: String,
    pub received_at: UnixMillis,
    pub status: String,
    pub size: u64,
    pub request: Vec<u8>,
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Store {
    /// The relay account this otd holds, if it has registered one.
    pub async fn webhook_relay_account(&self) -> Result<Option<WebhookRelayAccount>, StoreError> {
        let row = sqlx::query!(
            "SELECT account, url, registered_at, last_pull_at, gap_expired, gap_dropped, gap_at
             FROM webhook_relay_account WHERE id = 1"
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| WebhookRelayAccount {
            account: row.account,
            url: row.url,
            registered_at: UnixMillis(row.registered_at),
            last_pull_at: row.last_pull_at.map(UnixMillis),
            gap_expired: unsigned(row.gap_expired),
            gap_dropped: unsigned(row.gap_dropped),
            gap_at: row.gap_at.map(UnixMillis),
        }))
    }

    /// Record the account otd registered. A different account or relay than before starts the
    /// counters and the gap over (they are the old relay's); the same one keeps them.
    pub async fn set_webhook_relay_account(
        &self,
        account: &str,
        url: &str,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let registered = now.0;
        let mut tx = self.begin().await?;
        let same = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM webhook_relay_account
                              WHERE id = 1 AND account = ?1 AND url = ?2) AS "same!: bool""#,
            account,
            url
        )
        .fetch_one(&mut *tx)
        .await?;
        if !same {
            sqlx::query!("DELETE FROM webhook_relay_account WHERE id = 1")
                .execute(&mut *tx)
                .await?;
            sqlx::query!(
                "INSERT INTO webhook_relay_account (id, account, url, registered_at)
                 VALUES (1, ?1, ?2, ?3)",
                account,
                url,
                registered,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// A pull answered at `now` with the relay's cumulative counts. What grew since the last pull
    /// joins the gap.
    pub async fn note_webhook_pull(
        &self,
        expired_total: u64,
        dropped_total: u64,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let at = now.0;
        let expired = signed(expired_total);
        let dropped = signed(dropped_total);
        sqlx::query!(
            "UPDATE webhook_relay_account SET
                 last_pull_at = ?1,
                 gap_expired = gap_expired + MAX(?2 - expired_seen, 0),
                 gap_dropped = gap_dropped + MAX(?3 - dropped_seen, 0),
                 gap_at = CASE WHEN ?2 > expired_seen OR ?3 > dropped_seen THEN ?1 ELSE gap_at END,
                 expired_seen = ?2,
                 dropped_seen = ?3
             WHERE id = 1",
            at,
            expired,
            dropped,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The user has seen the gap notice.
    pub async fn dismiss_webhook_gap(&self) -> Result<(), StoreError> {
        sqlx::query!(
            "UPDATE webhook_relay_account SET gap_expired = 0, gap_dropped = 0, gap_at = NULL
             WHERE id = 1"
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Write a pulled delivery. Returns whether it was new: one already there (a pull repeated
    /// because its acknowledgement was lost) is left as it is.
    pub async fn record_pulled_delivery(
        &self,
        relay_url: &str,
        account: &str,
        delivery: &NewInboxDelivery,
        now: UnixMillis,
    ) -> Result<bool, StoreError> {
        let id = signed(delivery.relay_delivery_id);
        let received = delivery.received_at.0;
        let size = signed(delivery.size);
        let created = now.0;
        let result = sqlx::query!(
            "INSERT OR IGNORE INTO webhook_inbox
                 (relay_url, account, relay_delivery_id, token_hash, received_at, status, size,
                  request, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            relay_url,
            account,
            id,
            delivery.token_hash,
            received,
            delivery.status,
            size,
            delivery.request,
            created,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Deliveries written and not yet handled by the intake, oldest first.
    pub async fn webhook_inbox_pending(&self) -> Result<Vec<InboxDelivery>, StoreError> {
        Ok(sqlx::query!(
            "SELECT relay_url, account, relay_delivery_id, token_hash, received_at, status, size,
                    request
             FROM webhook_inbox WHERE handled_at IS NULL
             ORDER BY created_at, relay_delivery_id"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| InboxDelivery {
            relay_url: row.relay_url,
            account: row.account,
            relay_delivery_id: unsigned(row.relay_delivery_id),
            token_hash: row.token_hash,
            received_at: UnixMillis(row.received_at),
            status: row.status,
            size: unsigned(row.size),
            request: row.request,
        })
        .collect())
    }

    /// The intake has decided this delivery: it leaves the pending list. The row stays for now, so
    /// a delivery the relay sends again after a lost acknowledgement is still recognised;
    /// [`Store::prune_webhook_inbox`] deletes it later.
    pub async fn mark_webhook_inbox_handled(
        &self,
        relay_url: &str,
        account: &str,
        relay_delivery_id: u64,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let id = signed(relay_delivery_id);
        let at = now.0;
        sqlx::query!(
            "UPDATE webhook_inbox SET handled_at = ?4
             WHERE relay_url = ?1 AND account = ?2 AND relay_delivery_id = ?3",
            relay_url,
            account,
            id,
            at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Delete the rows handled more than [`WEBHOOK_BODY_RETENTION_MILLIS`] before `now`, which is
    /// well past the 24 hours the relay can send a delivery again. A row not yet handled stays,
    /// however old. Returns how many rows were deleted.
    pub async fn prune_webhook_inbox(&self, now: UnixMillis) -> Result<u64, StoreError> {
        let handled_before = now.0 - WEBHOOK_BODY_RETENTION_MILLIS;
        // A null `handled_at` never compares less than anything.
        let result = sqlx::query!(
            "DELETE FROM webhook_inbox WHERE handled_at < ?1",
            handled_before
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Every delivery still in the inbox, handled or not, oldest first.
    pub async fn webhook_inbox_all(&self) -> Result<Vec<InboxDelivery>, StoreError> {
        Ok(sqlx::query!(
            "SELECT relay_url, account, relay_delivery_id, token_hash, received_at, status, size,
                    request
             FROM webhook_inbox ORDER BY created_at, relay_delivery_id"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| InboxDelivery {
            relay_url: row.relay_url,
            account: row.account,
            relay_delivery_id: unsigned(row.relay_delivery_id),
            token_hash: row.token_hash,
            received_at: UnixMillis(row.received_at),
            status: row.status,
            size: unsigned(row.size),
            request: row.request,
        })
        .collect())
    }

    /// Every live webhook automation, with its name: those that need a URL at the relay.
    pub async fn webhook_automations(&self) -> Result<Vec<(AutomationId, String)>, StoreError> {
        sqlx::query!(
            r#"SELECT id AS "id!", name FROM automations
               WHERE deleted_at IS NULL AND json_extract(spec, '$.kind') = 'webhook'
               ORDER BY created_at, id"#
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| Ok((row.id.parse().map_err(StoreError::corrupt)?, row.name)))
        .collect()
    }

    /// Mark a webhook automation's sender as needing the new URL (or clear it).
    pub async fn set_webhook_sender_update(
        &self,
        automation_id: AutomationId,
        needed: bool,
    ) -> Result<(), StoreError> {
        let id = automation_id.to_string();
        sqlx::query!(
            "UPDATE automation_webhooks SET sender_update_needed = ?2 WHERE automation_id = ?1",
            id,
            needed,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The live automations whose senders need updating, with their names.
    pub async fn webhook_sender_updates(&self) -> Result<Vec<(AutomationId, String)>, StoreError> {
        sqlx::query!(
            r#"SELECT w.automation_id AS "id!", s.name AS "name!"
               FROM automation_webhooks w
               JOIN automations s ON s.id = w.automation_id AND s.deleted_at IS NULL
               WHERE w.sender_update_needed = 1
               ORDER BY s.created_at, s.id"#
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| Ok((row.id.parse().map_err(StoreError::corrupt)?, row.name)))
        .collect()
    }
}

impl Store {
    /// How many pulled deliveries wait for the intake.
    pub async fn webhook_inbox_pending_count(&self) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!: i64" FROM webhook_inbox WHERE handled_at IS NULL"#
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(unsigned(count))
    }
}
