//! The machines whose devices `otd` uses over SSH (migration 0154, plan 01a2a1bd).

use ot_api::domain::UnixMillis;

use crate::{Store, StoreError};

/// A machine and the devices it had when it was listed last, as the JSON it was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSourceRow {
    pub target: String,
    pub seen: String,
}

impl Store {
    /// Every machine, in the order they were added.
    pub async fn device_sources(&self) -> Result<Vec<DeviceSourceRow>, StoreError> {
        Ok(sqlx::query_as!(
            DeviceSourceRow,
            r#"SELECT target AS "target!", seen AS "seen!" FROM device_sources
               ORDER BY rowid"#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Add a machine. False when it was there already, which changes nothing.
    pub async fn add_device_source(&self, target: &str) -> Result<bool, StoreError> {
        let now = UnixMillis::now().0;
        let added = sqlx::query!(
            "INSERT INTO device_sources (target, created_at) VALUES (?1, ?2)
             ON CONFLICT (target) DO NOTHING",
            target,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(added.rows_affected() > 0)
    }

    /// Forget a machine. False when there was none.
    pub async fn remove_device_source(&self, target: &str) -> Result<bool, StoreError> {
        let removed = sqlx::query!("DELETE FROM device_sources WHERE target = ?1", target)
            .execute(&self.pool)
            .await?;
        Ok(removed.rows_affected() > 0)
    }

    /// Keep the devices a machine has now. Nothing for one that was removed meanwhile.
    pub async fn see_device_source(&self, target: &str, seen: &str) -> Result<(), StoreError> {
        sqlx::query!(
            "UPDATE device_sources SET seen = ?2 WHERE target = ?1 AND seen <> ?2",
            target,
            seen,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
