//! The `machines` table: other daemons this one is linked to (plan 01a2a1cb, R11). The device
//! token is not here; the service keeps it in the secret store.

use ot_api::RemoteChild;
use ot_api::domain::{ChatId, DeviceScopes, UnixMillis};

use crate::{Store, StoreError};

/// A linked machine's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineRecord {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
    /// This daemon's device id on the other machine.
    pub device_id: String,
    /// What the other side lets this daemon do; `None` for a machine imported from a hand-made
    /// file, which does not say.
    pub scopes: Option<DeviceScopes>,
    pub created_at: UnixMillis,
    pub last_seen_at: Option<UnixMillis>,
}

struct Row {
    id: String,
    name: String,
    fingerprint: String,
    addresses: String,
    device_id: String,
    scopes: String,
    created_at: i64,
    last_seen_at: Option<i64>,
}

impl TryFrom<Row> for MachineRecord {
    type Error = StoreError;

    fn try_from(row: Row) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id,
            name: row.name,
            fingerprint: row.fingerprint,
            addresses: serde_json::from_str(&row.addresses).map_err(StoreError::corrupt)?,
            device_id: row.device_id,
            scopes: if row.scopes.is_empty() {
                None
            } else {
                Some(DeviceScopes::from_csv(&row.scopes).ok_or_else(|| {
                    StoreError::corrupt(format!("unknown machine scopes {:?}", row.scopes))
                })?)
            },
            created_at: UnixMillis(row.created_at),
            last_seen_at: row.last_seen_at.map(UnixMillis),
        })
    }
}

impl Store {
    /// Record a linked machine. The name must be free (compared without regard to case).
    pub async fn create_machine(&self, machine: &MachineRecord) -> Result<(), StoreError> {
        let addresses = serde_json::to_string(&machine.addresses).map_err(StoreError::corrupt)?;
        let scopes = machine.scopes.map(DeviceScopes::to_csv).unwrap_or_default();
        let created = machine.created_at.0;
        let seen = machine.last_seen_at.map(|at| at.0);
        sqlx::query!(
            "INSERT INTO machines (id, name, fingerprint, addresses, device_id, scopes, created_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            machine.id,
            machine.name,
            machine.fingerprint,
            addresses,
            machine.device_id,
            scopes,
            created,
            seen,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Every linked machine, by name.
    pub async fn list_machines(&self) -> Result<Vec<MachineRecord>, StoreError> {
        sqlx::query_as!(
            Row,
            "SELECT id, name, fingerprint, addresses, device_id, scopes, created_at, last_seen_at
             FROM machines ORDER BY name"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(MachineRecord::try_from)
        .collect()
    }

    /// The machine called `name`, if there is one.
    pub async fn get_machine(&self, name: &str) -> Result<Option<MachineRecord>, StoreError> {
        sqlx::query_as!(
            Row,
            "SELECT id, name, fingerprint, addresses, device_id, scopes, created_at, last_seen_at
             FROM machines WHERE name = ?1",
            name
        )
        .fetch_optional(&self.pool)
        .await?
        .map(MachineRecord::try_from)
        .transpose()
    }

    /// Rename a machine. Returns whether there was one called `name`.
    pub async fn rename_machine(&self, name: &str, new_name: &str) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "UPDATE machines SET name = ?2 WHERE name = ?1",
            name,
            new_name
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Note that a client connected to the machine, and the addresses it now advertises (kept
    /// as they are when `addresses` is `None`).
    pub async fn touch_machine(
        &self,
        name: &str,
        addresses: Option<&[String]>,
    ) -> Result<bool, StoreError> {
        let now = UnixMillis::now().0;
        let addresses = addresses
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        let done = sqlx::query!(
            "UPDATE machines SET last_seen_at = ?2, addresses = coalesce(?3, addresses) WHERE name = ?1",
            name,
            now,
            addresses,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Forget a machine. Returns whether there was one called `name`.
    pub async fn delete_machine(&self, name: &str) -> Result<bool, StoreError> {
        sqlx::query!(
            "DELETE FROM machine_offers WHERE machine_id IN (SELECT id FROM machines WHERE name = ?1)",
            name
        )
        .execute(&self.pool)
        .await?;
        let done = sqlx::query!("DELETE FROM machines WHERE name = ?1", name)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The machines not yet offered to (or answered by) `device`, by name.
    pub async fn open_machine_offers(
        &self,
        device: ot_api::domain::DeviceId,
    ) -> Result<Vec<MachineRecord>, StoreError> {
        let key = device.to_string();
        sqlx::query_as!(
            Row,
            "SELECT id, name, fingerprint, addresses, device_id, scopes, created_at, last_seen_at
             FROM machines m
             WHERE NOT EXISTS (SELECT 1 FROM machine_offers o WHERE o.device_id = ?1 AND o.machine_id = m.id)
             ORDER BY name",
            key
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(MachineRecord::try_from)
        .collect()
    }

    /// Note what `device` answered to the offer of `machine`.
    pub async fn answer_machine_offer(
        &self,
        device: ot_api::domain::DeviceId,
        machine: &str,
        accepted: bool,
    ) -> Result<(), StoreError> {
        let key = device.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT OR REPLACE INTO machine_offers (device_id, machine_id, accepted, decided_at)
             VALUES (?1, ?2, ?3, ?4)",
            key,
            machine,
            accepted,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Record `chat` on `machine` as a child of `parent`. Recording it twice changes nothing.
    pub async fn record_remote_child(&self, child: &RemoteChild) -> Result<(), StoreError> {
        let parent = child.parent_chat_id.to_string();
        let chat = child.chat_id.to_string();
        let created = child.created_at.0;
        sqlx::query!(
            "INSERT OR IGNORE INTO remote_chat_children (parent_chat_id, machine, remote_chat_id, title, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            parent,
            child.machine,
            chat,
            child.title,
            created,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The chats `parent` delegated to linked machines, oldest first.
    pub async fn remote_children(&self, parent: ChatId) -> Result<Vec<RemoteChild>, StoreError> {
        let key = parent.to_string();
        sqlx::query!(
            "SELECT machine, remote_chat_id, title, created_at FROM remote_chat_children
             WHERE parent_chat_id = ?1 ORDER BY created_at, remote_chat_id",
            key
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(RemoteChild {
                parent_chat_id: parent,
                machine: row.machine,
                chat_id: row.remote_chat_id.parse().map_err(StoreError::corrupt)?,
                title: row.title,
                created_at: UnixMillis(row.created_at),
            })
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use ot_api::RemoteChild;
    use ot_api::domain::{ChatId, UnixMillis};

    use crate::Store;

    #[tokio::test]
    async fn a_remote_child_survives_reopening_the_database() -> anyhow::Result<()> {
        use ot_api::domain::{ChatAccess, NewChat};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("otd.db");
        let parent = {
            let store = Store::open(&path).await?;
            let parent = store
                .create_chat(NewChat {
                    id: None,
                    title: "Coordinate".to_owned(),
                    title_set_by_user: false,
                    driver: "claude".to_owned(),
                    model: None,
                    effort: None,
                    access: ChatAccess::default(),
                    targets: Vec::new(),
                })
                .await?;
            let child = RemoteChild {
                parent_chat_id: parent.id,
                machine: "studio".to_owned(),
                chat_id: ChatId::new_v7(),
                title: "Benchmarks".to_owned(),
                created_at: UnixMillis(5),
            };
            store.record_remote_child(&child).await?;
            // Twice is once.
            store.record_remote_child(&child).await?;
            parent.id
        };
        let store = Store::open(&path).await?;
        let kids = store.remote_children(parent).await?;
        assert_eq!(kids.len(), 1);
        assert_eq!(kids[0].machine, "studio");
        assert_eq!(kids[0].title, "Benchmarks");
        Ok(())
    }
}
