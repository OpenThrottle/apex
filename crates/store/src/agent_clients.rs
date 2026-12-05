//! The `agent_clients` table: outside agents connected to otd, each with a tier and the hash of
//! its token (OT plan 01a23a7f).
//!
//! Like `devices`, this layer never sees a token, only the hash of its secret half; deciding
//! whether a presented token matches, and whether it has lapsed, is the service's job.

use ot_api::domain::{AgentClient, AgentClientId, AgentClientKind, AgentTier, UnixMillis};

use crate::{Store, StoreError};

/// `last_used_at` is rewritten at most this often per client, so authenticating does not turn
/// every connection into a write.
const LAST_USED_GRANULARITY_MS: i64 = 60_000;

struct AgentClientRow {
    id: String,
    name: String,
    kind: String,
    tier: String,
    created_at: i64,
    issued_at: i64,
    last_used_at: Option<i64>,
}

impl TryFrom<AgentClientRow> for AgentClient {
    type Error = StoreError;

    fn try_from(row: AgentClientRow) -> Result<Self, StoreError> {
        let issued_at = UnixMillis(row.issued_at);
        let last_used_at = row.last_used_at.map(UnixMillis);
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            name: row.name,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            tier: row.tier.parse().map_err(StoreError::corrupt)?,
            created_at: UnixMillis(row.created_at),
            issued_at,
            last_used_at,
            expires_at: AgentClient::expiry(issued_at, last_used_at),
        })
    }
}

/// A new client, before it is stored.
#[derive(Clone, Debug)]
pub struct NewAgentClient<'a> {
    pub id: AgentClientId,
    pub name: &'a str,
    pub kind: AgentClientKind,
    pub tier: AgentTier,
    /// Lower-case hex SHA-256 of the token's secret half.
    pub token_hash: &'a str,
}

impl Store {
    /// Record a newly connected client.
    pub async fn create_agent_client(
        &self,
        client: NewAgentClient<'_>,
    ) -> Result<AgentClient, StoreError> {
        let id = client.id.to_string();
        let kind = client.kind.as_str();
        let tier = client.tier.as_str();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO agent_clients (id, name, kind, tier, token_hash, created_at, issued_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            id,
            client.name,
            kind,
            tier,
            client.token_hash,
            now,
        )
        .execute(&self.pool)
        .await?;
        self.get_agent_client(client.id)
            .await?
            .ok_or(StoreError::NotFound("agent client"))
    }

    /// Every connected client, oldest first.
    pub async fn list_agent_clients(&self) -> Result<Vec<AgentClient>, StoreError> {
        sqlx::query_as!(
            AgentClientRow,
            "SELECT id, name, kind, tier, created_at, issued_at, last_used_at
             FROM agent_clients ORDER BY created_at, id"
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(AgentClient::try_from)
        .collect()
    }

    /// One client, if it is still connected (not revoked).
    pub async fn get_agent_client(
        &self,
        id: AgentClientId,
    ) -> Result<Option<AgentClient>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            AgentClientRow,
            "SELECT id, name, kind, tier, created_at, issued_at, last_used_at
             FROM agent_clients WHERE id = ?1",
            id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(AgentClient::try_from)
        .transpose()
    }

    /// A client and the stored hash of its token; `None` once it is revoked.
    pub async fn agent_client_credential(
        &self,
        id: AgentClientId,
    ) -> Result<Option<(AgentClient, String)>, StoreError> {
        let id_text = id.to_string();
        let Some(hash) = sqlx::query_scalar!(
            "SELECT token_hash FROM agent_clients WHERE id = ?1",
            id_text
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        Ok(self
            .get_agent_client(id)
            .await?
            .map(|client| (client, hash)))
    }

    /// Note that the client just authenticated (at most once a minute per client).
    pub async fn touch_agent_client(&self, id: AgentClientId) -> Result<(), StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let stale_before = now - LAST_USED_GRANULARITY_MS;
        sqlx::query!(
            "UPDATE agent_clients SET last_used_at = ?2
             WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at < ?3)",
            id,
            now,
            stale_before,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Change a client's tier. `None` if it is not connected.
    pub async fn set_agent_client_tier(
        &self,
        id: AgentClientId,
        tier: AgentTier,
    ) -> Result<Option<AgentClient>, StoreError> {
        let id_text = id.to_string();
        let tier = tier.as_str();
        let done = sqlx::query!(
            "UPDATE agent_clients SET tier = ?2 WHERE id = ?1",
            id_text,
            tier
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_agent_client(id).await
    }

    /// Replace a client's token with a new one issued now: the old token stops working and the
    /// 30-day clock restarts. `None` if it is not connected.
    pub async fn renew_agent_client(
        &self,
        id: AgentClientId,
        token_hash: &str,
    ) -> Result<Option<AgentClient>, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let done = sqlx::query!(
            "UPDATE agent_clients SET token_hash = ?2, issued_at = ?3, last_used_at = NULL
             WHERE id = ?1",
            id_text,
            token_hash,
            now,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_agent_client(id).await
    }

    /// Revoke a client by deleting it. Returns whether it was connected.
    pub async fn delete_agent_client(&self, id: AgentClientId) -> Result<bool, StoreError> {
        let id = id.to_string();
        let done = sqlx::query!("DELETE FROM agent_clients WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() > 0)
    }
}
