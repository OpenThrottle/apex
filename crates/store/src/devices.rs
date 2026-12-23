//! The `devices` table: paired phones and the hash of each one's token (ADR-10).
//!
//! This layer never sees a token, only the hash of its secret half; deciding whether a presented
//! token matches is the service's job.

use ot_api::domain::{Device, DeviceId, DeviceScopes, UnixMillis};

use crate::{Store, StoreError};

/// `last_seen_at` is rewritten at most this often per device, so authenticating does not turn
/// every connection into a write.
const LAST_SEEN_GRANULARITY_MS: i64 = 60_000;

struct DeviceRow {
    id: String,
    name: String,
    created_at: i64,
    last_seen_at: Option<i64>,
    scopes: String,
}

impl TryFrom<DeviceRow> for Device {
    type Error = StoreError;

    fn try_from(row: DeviceRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            created_at: UnixMillis(row.created_at),
            last_seen_at: row.last_seen_at.map(UnixMillis),
            scopes: DeviceScopes::from_csv(&row.scopes).ok_or_else(|| {
                StoreError::corrupt(format!("unknown device scopes {:?}", row.scopes))
            })?,
        })
    }
}

impl Store {
    /// Record a newly paired device. `token_hash` is the lower-case hex SHA-256 of the token's
    /// secret half.
    pub async fn create_device(
        &self,
        id: DeviceId,
        name: &str,
        token_hash: &str,
        scopes: DeviceScopes,
    ) -> Result<Device, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let scopes_text = scopes.to_csv();
        sqlx::query!(
            "INSERT INTO devices (id, name, token_hash, created_at, scopes) VALUES (?1, ?2, ?3, ?4, ?5)",
            id_text,
            name,
            token_hash,
            now,
            scopes_text,
        )
        .execute(&self.pool)
        .await?;
        Ok(Device {
            id,
            name: name.to_owned(),
            created_at: UnixMillis(now),
            last_seen_at: None,
            scopes,
        })
    }

    /// Every paired device, oldest first.
    pub async fn list_devices(&self) -> Result<Vec<Device>, StoreError> {
        sqlx::query_as!(
            DeviceRow,
            "SELECT id, name, created_at, last_seen_at, scopes FROM devices ORDER BY created_at, id"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Device::try_from)
        .collect()
    }

    /// One device, if it is still paired.
    pub async fn get_device(&self, id: DeviceId) -> Result<Option<Device>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            DeviceRow,
            "SELECT id, name, created_at, last_seen_at, scopes FROM devices WHERE id = ?1",
            id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Device::try_from)
        .transpose()
    }

    /// The stored token hash of a device that is still paired; `None` once it is revoked.
    pub async fn device_token_hash(&self, id: DeviceId) -> Result<Option<String>, StoreError> {
        let id = id.to_string();
        Ok(
            sqlx::query_scalar!("SELECT token_hash FROM devices WHERE id = ?1", id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// How many devices are paired.
    pub async fn count_devices(&self) -> Result<u32, StoreError> {
        let count = sqlx::query_scalar!(r#"SELECT count(*) AS "n!: i64" FROM devices"#)
            .fetch_one(&self.pool)
            .await?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Note that the device just authenticated (at most once a minute per device).
    pub async fn touch_device(&self, id: DeviceId) -> Result<(), StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let stale_before = now - LAST_SEEN_GRANULARITY_MS;
        sqlx::query!(
            "UPDATE devices SET last_seen_at = ?2
             WHERE id = ?1 AND (last_seen_at IS NULL OR last_seen_at < ?3)",
            id,
            now,
            stale_before,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Replace a device's scopes. Returns whether it is still paired.
    pub async fn set_device_scopes(
        &self,
        id: DeviceId,
        scopes: DeviceScopes,
    ) -> Result<bool, StoreError> {
        let id = id.to_string();
        let scopes = scopes.to_csv();
        let done = sqlx::query!("UPDATE devices SET scopes = ?2 WHERE id = ?1", id, scopes)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Rename a device. Returns whether it is still paired.
    pub async fn rename_device(&self, id: DeviceId, name: &str) -> Result<bool, StoreError> {
        let id = id.to_string();
        let done = sqlx::query!("UPDATE devices SET name = ?2 WHERE id = ?1", id, name)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Revoke a device by deleting it. Returns whether it was paired.
    pub async fn delete_device(&self, id: DeviceId) -> Result<bool, StoreError> {
        let id = id.to_string();
        sqlx::query!("DELETE FROM machine_offers WHERE device_id = ?1", id)
            .execute(&self.pool)
            .await?;
        let done = sqlx::query!("DELETE FROM devices WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }
}
