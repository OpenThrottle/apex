//! The Simlock pools `otd` leases devices from (migration 0155, plan 01a2a1bd). Their tokens are not here.

use ot_api::domain::UnixMillis;

use crate::{Store, StoreError};

impl Store {
    /// The address of every pool, in the order they were added.
    pub async fn device_pools(&self) -> Result<Vec<String>, StoreError> {
        Ok(
            sqlx::query_scalar!(r#"SELECT address AS "address!" FROM device_pools ORDER BY rowid"#)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Add a pool. False when it was there already.
    pub async fn add_device_pool(&self, address: &str) -> Result<bool, StoreError> {
        let now = UnixMillis::now().0;
        let added = sqlx::query!(
            "INSERT INTO device_pools (address, created_at) VALUES (?1, ?2)
             ON CONFLICT (address) DO NOTHING",
            address,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(added.rows_affected() > 0)
    }

    /// Forget a pool. False when there was none.
    pub async fn remove_device_pool(&self, address: &str) -> Result<bool, StoreError> {
        let removed = sqlx::query!("DELETE FROM device_pools WHERE address = ?1", address)
            .execute(&self.pool)
            .await?;
        Ok(removed.rows_affected() > 0)
    }
}
