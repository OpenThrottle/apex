//! Outside-agent clients against a real SQLite file: create, tier changes, renewal, touch and
//! revoke (OT plan 01a23a7f).

use ot_api::domain::{AGENT_CLIENT_IDLE_EXPIRY_MS, AgentClientId, AgentClientKind, AgentTier};
use ot_store::{NewAgentClient, Store};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[tokio::test]
async fn a_client_is_created_listed_and_revoked() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let id = AgentClientId::new_v7();
    let client = store
        .create_agent_client(NewAgentClient {
            id,
            name: "Claude Code",
            kind: AgentClientKind::ClaudeCode,
            tier: AgentTier::ReadOnly,
            token_hash: HASH_A,
        })
        .await?;
    assert_eq!(client.id, id);
    assert_eq!(client.tier, AgentTier::ReadOnly);
    assert_eq!(client.kind, AgentClientKind::ClaudeCode);
    assert_eq!(client.issued_at, client.created_at);
    assert_eq!(client.last_used_at, None);
    assert_eq!(
        client.expires_at,
        client.issued_at.plus_millis(AGENT_CLIENT_IDLE_EXPIRY_MS)
    );

    assert_eq!(store.list_agent_clients().await?, vec![client.clone()]);
    let (found, hash) = store
        .agent_client_credential(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no credential"))?;
    assert_eq!(found, client);
    assert_eq!(hash, HASH_A);

    assert!(store.delete_agent_client(id).await?);
    assert!(!store.delete_agent_client(id).await?);
    assert!(store.agent_client_credential(id).await?.is_none());
    assert!(store.list_agent_clients().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn tier_renewal_and_touch_update_the_row() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let id = AgentClientId::new_v7();
    store
        .create_agent_client(NewAgentClient {
            id,
            name: "Codex",
            kind: AgentClientKind::Codex,
            tier: AgentTier::Launch,
            token_hash: HASH_A,
        })
        .await?;

    let full = store
        .set_agent_client_tier(id, AgentTier::Full)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not found"))?;
    assert_eq!(full.tier, AgentTier::Full);

    store.touch_agent_client(id).await?;
    let touched = store
        .get_agent_client(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not found"))?;
    let used = touched
        .last_used_at
        .ok_or_else(|| anyhow::anyhow!("not touched"))?;
    assert_eq!(
        touched.expires_at,
        used.plus_millis(AGENT_CLIENT_IDLE_EXPIRY_MS)
    );

    let renewed = store
        .renew_agent_client(id, HASH_B)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not found"))?;
    assert_eq!(renewed.last_used_at, None);
    assert!(renewed.issued_at >= touched.issued_at);
    let (_, hash) = store
        .agent_client_credential(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no credential"))?;
    assert_eq!(hash, HASH_B);

    let gone = AgentClientId::new_v7();
    assert!(
        store
            .set_agent_client_tier(gone, AgentTier::Full)
            .await?
            .is_none()
    );
    assert!(store.renew_agent_client(gone, HASH_B).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn an_oauth_client_links_to_its_agent_client_until_that_is_revoked() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let uris = vec!["http://127.0.0.1:33418/callback".to_owned()];
    let registered = store
        .create_oauth_client("01a23a7f-0000-7000-8000-000000000001", "Cursor", &uris)
        .await?;
    assert_eq!(registered.agent_client_id, None);
    assert_eq!(
        store.get_oauth_client(&registered.client_id).await?,
        Some(registered.clone())
    );
    assert!(store.get_oauth_client("nope").await?.is_none());

    let id = AgentClientId::new_v7();
    store
        .create_agent_client(NewAgentClient {
            id,
            name: "Cursor",
            kind: AgentClientKind::Http,
            tier: AgentTier::Launch,
            token_hash: HASH_A,
        })
        .await?;
    store.link_oauth_client(&registered.client_id, id).await?;
    let linked = store
        .get_oauth_client(&registered.client_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(linked.agent_client_id, Some(id));
    assert_eq!(linked.redirect_uris, uris);

    // Revoking the agent client unlinks the registration but keeps it.
    store.delete_agent_client(id).await?;
    let unlinked = store
        .get_oauth_client(&registered.client_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(unlinked.agent_client_id, None);
    Ok(())
}
