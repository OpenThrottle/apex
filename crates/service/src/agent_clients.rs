//! Outside-agent clients (OT plan 01a23a7f): issuing, re-tiering, renewing and revoking their
//! tokens, and checking the token an `ot-mcp` presents.
//!
//! A token is `<client id>.<64 hex digits>`, made and checked exactly as a device token is
//! (ADR-10, see [`crate::pairing`]): otd keeps only the SHA-256 of the secret half. A token also
//! lapses 30 days after the later of its issue and its last use.

use jsonrpsee::core::RpcResult;
use ot_api::domain::{AGENT_CLIENT_NAME_MAX, AgentClient, AgentClientId, AgentTier};
use ot_api::{ApiError, IssuedAgentClient, NewAgentClient};
use ot_store::StoreError;
use tokio::sync::broadcast;

use crate::pairing::{hashes_equal, new_token, sha256_hex, split_token};
use crate::rpc::store_error;
use crate::{Caller, Service};

impl Service {
    /// A feed of outside-agent clients whose tokens or tiers changed (revoked, renewed or
    /// re-tiered), from now on.
    pub(crate) fn agent_client_changes(&self) -> broadcast::Receiver<AgentClientId> {
        self.agent_clients_changed.subscribe()
    }

    /// Whether `id` is still connected, with the tier it had when its connection was opened.
    pub(crate) async fn agent_client_holds(
        &self,
        id: AgentClientId,
        tier: AgentTier,
    ) -> Result<bool, StoreError> {
        Ok(self
            .store
            .get_agent_client(id)
            .await?
            .is_some_and(|client| client.tier == tier))
    }

    /// Check an outside agent's bearer token: `Ok` with the client and its tier only if it is that
    /// client's current token and has not lapsed. Every failure looks the same to the caller
    /// (`Err(())`), and the hash comparison runs in constant time even when the client is
    /// unknown.
    pub(crate) async fn authenticate_agent(
        &self,
        token: &str,
    ) -> Result<(AgentClientId, AgentTier), ()> {
        let (id, secret) = split_token::<AgentClientId>(token).ok_or(())?;
        let stored = self
            .store
            .agent_client_credential(id)
            .await
            .map_err(|err| {
                tracing::error!(%err, "could not look up an agent client's token");
            })?;
        let presented = sha256_hex(secret);
        let hash = stored
            .as_ref()
            .map_or_else(|| "0".repeat(64), |(_, hash)| hash.clone());
        let matches = hashes_equal(&hash, &presented);
        let Some((client, _)) = stored.filter(|_| matches) else {
            return Err(());
        };
        if client.is_expired(self.now()) {
            tracing::info!(client = %id, "refused a lapsed agent token");
            return Err(());
        }
        if let Err(err) = self.store.touch_agent_client(id).await {
            tracing::warn!(%err, "could not record an agent client's last use");
        }
        Ok((id, client.tier))
    }

    pub(crate) async fn list_agent_clients(&self) -> RpcResult<Vec<AgentClient>> {
        self.local_only("list connected agents")?;
        self.store.list_agent_clients().await.map_err(store_error)
    }

    pub(crate) async fn issue_agent_client(
        &self,
        new: NewAgentClient,
    ) -> RpcResult<IssuedAgentClient> {
        self.local_only("connect an agent")?;
        let name = new.name.trim();
        if name.is_empty()
            || name.chars().count() > AGENT_CLIENT_NAME_MAX
            || name.chars().any(char::is_control)
        {
            return Err(ApiError::Invalid(format!(
                "an agent's name is 1 to {AGENT_CLIENT_NAME_MAX} characters, with no control \
                 characters"
            ))
            .into());
        }
        let id = AgentClientId::new_v7();
        let (token, hash) = token_for(id)?;
        let client = self
            .store
            .create_agent_client(ot_store::NewAgentClient {
                id,
                name,
                kind: new.kind,
                tier: new.tier,
                token_hash: &hash,
            })
            .await
            .map_err(store_error)?;
        tracing::info!(client = %id, name = %client.name, tier = %client.tier, "connected an agent");
        Ok(IssuedAgentClient { client, token })
    }

    pub(crate) async fn set_agent_client_tier(
        &self,
        id: AgentClientId,
        tier: AgentTier,
    ) -> RpcResult<AgentClient> {
        self.local_only("change an agent's access")?;
        let client = self
            .store
            .set_agent_client_tier(id, tier)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("agent client".to_owned()))?;
        tracing::info!(client = %id, %tier, "changed an agent's tier");
        let _ = self.agent_clients_changed.send(id);
        Ok(client)
    }

    pub(crate) async fn renew_agent_client(
        &self,
        id: AgentClientId,
    ) -> RpcResult<IssuedAgentClient> {
        self.local_only("renew an agent's sign-in")?;
        let (token, hash) = token_for(id)?;
        let client = self
            .store
            .renew_agent_client(id, &hash)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("agent client".to_owned()))?;
        tracing::info!(client = %id, "renewed an agent's token");
        let _ = self.agent_clients_changed.send(id);
        Ok(IssuedAgentClient { client, token })
    }

    pub(crate) async fn revoke_agent_client(&self, id: AgentClientId) -> RpcResult<()> {
        self.local_only("revoke an agent")?;
        if !self
            .store
            .delete_agent_client(id)
            .await
            .map_err(store_error)?
        {
            return Err(ApiError::NotFound("agent client".to_owned()).into());
        }
        tracing::info!(client = %id, "revoked an agent");
        // The row is gone, so no new connection can authenticate; this closes the open ones.
        let _ = self.agent_clients_changed.send(id);
        Ok(())
    }

    pub(crate) async fn current_agent_client(&self) -> RpcResult<Option<AgentClient>> {
        match self.caller {
            Caller::Agent {
                client: Some(id), ..
            } => self.store.get_agent_client(id).await.map_err(store_error),
            _ => Ok(None),
        }
    }
}

fn token_for(id: AgentClientId) -> Result<(String, String), ApiError> {
    new_token(id).map_err(|err| ApiError::Internal(format!("no randomness for a token: {err}")))
}
