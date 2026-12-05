//! The `oauth_clients` table: MCP clients registered with otd's loopback OAuth server (OT plan
//! 01a23a7f), and the outside-agent client each one's sign-in issued.

use ot_api::domain::{AgentClientId, UnixMillis};

use crate::{Store, StoreError};

/// A registered OAuth client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OauthClient {
    /// The `client_id` it was given: a UUID.
    pub client_id: String,
    /// The `client_name` it registered (or a placeholder when it sent none).
    pub name: String,
    /// The exact redirect URIs it registered.
    pub redirect_uris: Vec<String>,
    /// The outside-agent client its last sign-in issued, while that one is not revoked.
    pub agent_client_id: Option<AgentClientId>,
    pub created_at: UnixMillis,
}

struct OauthClientRow {
    client_id: String,
    name: String,
    redirect_uris: String,
    agent_client_id: Option<String>,
    created_at: i64,
}

impl TryFrom<OauthClientRow> for OauthClient {
    type Error = StoreError;

    fn try_from(row: OauthClientRow) -> Result<Self, StoreError> {
        Ok(Self {
            client_id: row.client_id,
            name: row.name,
            redirect_uris: serde_json::from_str(&row.redirect_uris).map_err(StoreError::corrupt)?,
            agent_client_id: row
                .agent_client_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            created_at: UnixMillis(row.created_at),
        })
    }
}

impl Store {
    /// Register a client.
    pub async fn create_oauth_client(
        &self,
        client_id: &str,
        name: &str,
        redirect_uris: &[String],
    ) -> Result<OauthClient, StoreError> {
        let uris = serde_json::to_string(redirect_uris).map_err(StoreError::corrupt)?;
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO oauth_clients (client_id, name, redirect_uris, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            client_id,
            name,
            uris,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(OauthClient {
            client_id: client_id.to_owned(),
            name: name.to_owned(),
            redirect_uris: redirect_uris.to_vec(),
            agent_client_id: None,
            created_at: UnixMillis(now),
        })
    }

    /// A registered client, if there is one by that id.
    pub async fn get_oauth_client(
        &self,
        client_id: &str,
    ) -> Result<Option<OauthClient>, StoreError> {
        sqlx::query_as!(
            OauthClientRow,
            "SELECT client_id, name, redirect_uris, agent_client_id, created_at
             FROM oauth_clients WHERE client_id = ?1",
            client_id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(OauthClient::try_from)
        .transpose()
    }

    /// Link a registered client to the outside-agent client its sign-in issued.
    pub async fn link_oauth_client(
        &self,
        client_id: &str,
        agent_client_id: AgentClientId,
    ) -> Result<(), StoreError> {
        let agent = agent_client_id.to_string();
        let done = sqlx::query!(
            "UPDATE oauth_clients SET agent_client_id = ?2 WHERE client_id = ?1",
            client_id,
            agent,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("oauth client"));
        }
        Ok(())
    }
}
