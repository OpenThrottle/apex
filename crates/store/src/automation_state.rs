//! What an automation's scripts keep from one run to the next (`ot state`, plan 01a2cfe3, B4 and B5). It
//! belongs to the automation, not to a run, and goes when the automation is deleted
//! ([`delete_state_in`]).

use ot_api::domain::{
    AutomationId, MAX_STATE_KEY_CHARS, MAX_STATE_KEYS, MAX_STATE_VALUE_BYTES, UnixMillis,
};
use ot_api::{AutomationStateEntry, SavedValue};
use sqlx::SqliteConnection;

use crate::automations::live_automation_in;
use crate::events::record_change;
use crate::{Change, Store, StoreError};

fn check_key(key: &str) -> Result<(), StoreError> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._-:/".contains(c);
    if (1..=MAX_STATE_KEY_CHARS).contains(&key.len()) && key.chars().all(allowed) {
        return Ok(());
    }
    Err(StoreError::Invalid(format!(
        "a state key is 1 to {MAX_STATE_KEY_CHARS} letters (a to z), digits and . _ - : /"
    )))
}

/// Delete all of an automation's state and say whether there was any.
pub(crate) async fn delete_state_in(
    conn: &mut SqliteConnection,
    automation_id: &str,
) -> Result<bool, StoreError> {
    let deleted = sqlx::query!(
        "DELETE FROM automation_state WHERE automation_id = ?1",
        automation_id,
    )
    .execute(conn)
    .await?;
    Ok(deleted.rows_affected() > 0)
}

impl Store {
    /// The value saved under `key`, if there is one.
    ///
    /// # Errors
    /// `NotFound` for an unknown or deleted automation; `Invalid` for a key that may not be one.
    pub async fn get_automation_state(
        &self,
        id: AutomationId,
        key: &str,
    ) -> Result<Option<SavedValue>, StoreError> {
        check_key(key)?;
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        live_automation_in(&mut conn, &id).await?;
        let value = sqlx::query_scalar!(
            "SELECT value FROM automation_state WHERE automation_id = ?1 AND key = ?2",
            id,
            key,
        )
        .fetch_optional(&mut *conn)
        .await?;
        Ok(value.map(SavedValue))
    }

    /// The saved keys in order, without their values.
    ///
    /// # Errors
    /// `NotFound` for an unknown or deleted automation.
    pub async fn list_automation_state(
        &self,
        id: AutomationId,
    ) -> Result<Vec<AutomationStateEntry>, StoreError> {
        let id = id.to_string();
        let mut conn = self.pool.acquire().await?;
        live_automation_in(&mut conn, &id).await?;
        // As bytes: the length of a text counts characters, and stops at a NUL.
        let rows = sqlx::query!(
            r#"SELECT key, length(CAST(value AS BLOB)) AS "bytes!: i64", updated_at
               FROM automation_state WHERE automation_id = ?1 ORDER BY key"#,
            id,
        )
        .fetch_all(&mut *conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(AutomationStateEntry {
                    key: row.key,
                    bytes: u64::try_from(row.bytes).map_err(StoreError::corrupt)?,
                    updated_at: UnixMillis(row.updated_at),
                })
            })
            .collect()
    }

    /// Save `value` under `key`, in place of what was there.
    ///
    /// # Errors
    /// `NotFound` for an unknown or deleted automation, so that a script that outlives it leaves
    /// nothing behind; `Invalid` for a key that may not be one, a value over
    /// [`MAX_STATE_VALUE_BYTES`] and a new key past [`MAX_STATE_KEYS`].
    pub async fn set_automation_state(
        &self,
        automation_id: AutomationId,
        key: &str,
        value: &SavedValue,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        check_key(key)?;
        let value = value.0.as_str();
        if value.len() > MAX_STATE_VALUE_BYTES {
            return Err(StoreError::Invalid(format!(
                "a state value has at most {} KB ({MAX_STATE_VALUE_BYTES} bytes), and this one has {} bytes",
                MAX_STATE_VALUE_BYTES / 1024,
                value.len()
            )));
        }
        let id = automation_id.to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        live_automation_in(&mut tx, &id).await?;
        let others = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!: i64" FROM automation_state
               WHERE automation_id = ?1 AND key <> ?2"#,
            id,
            key,
        )
        .fetch_one(&mut *tx)
        .await?;
        if usize::try_from(others).map_err(StoreError::corrupt)? >= MAX_STATE_KEYS {
            return Err(StoreError::Invalid(format!(
                "an automation keeps at most {MAX_STATE_KEYS} state keys: delete one first"
            )));
        }
        sqlx::query!(
            "INSERT INTO automation_state (automation_id, key, value, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (automation_id, key)
             DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            id,
            key,
            value,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        let change = record_change(&mut tx, Change::AutomationChanged(automation_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }

    /// Forget one key. One that is not there is no error.
    ///
    /// # Errors
    /// As [`Store::get_automation_state`].
    pub async fn delete_automation_state(
        &self,
        automation_id: AutomationId,
        key: &str,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        check_key(key)?;
        let id = automation_id.to_string();
        let mut tx = self.begin().await?;
        live_automation_in(&mut tx, &id).await?;
        let deleted = sqlx::query!(
            "DELETE FROM automation_state WHERE automation_id = ?1 AND key = ?2",
            id,
            key,
        )
        .execute(&mut *tx)
        .await?;
        if deleted.rows_affected() == 0 {
            return Ok(());
        }
        let change = record_change(&mut tx, Change::AutomationChanged(automation_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }

    /// Forget everything an automation's scripts saved.
    ///
    /// # Errors
    /// `NotFound` for an unknown or deleted automation.
    pub async fn clear_automation_state(
        &self,
        automation_id: AutomationId,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let id = automation_id.to_string();
        let mut tx = self.begin().await?;
        live_automation_in(&mut tx, &id).await?;
        if !delete_state_in(&mut tx, &id).await? {
            return Ok(());
        }
        let change = record_change(&mut tx, Change::AutomationChanged(automation_id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(())
    }
}
