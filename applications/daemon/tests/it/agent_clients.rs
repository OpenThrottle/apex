//! Outside-agent clients against a real `otd` (OT plan 01a23a7f): a token limits `ot-mcp`'s
//! connection to its client's tier, a wrong or revoked token is refused, and changing a client
//! closes its open connections.

use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{AgentClientKind, AgentTier, ChatId, NewNote, NewPlan};
use ot_client::{Client, NewAgentClient, OtApiClient, codes, connect_unix_as_agent};

/// JSON-RPC's "method not found": what a method outside a connection's tier answers, since it is
/// not registered for that connection at all.
const METHOD_NOT_FOUND: i32 = -32601;

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};

fn plan(title: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        ..NewPlan::default()
    }
}

/// Whether `client`'s connection is closed within a second.
async fn closes(client: &Client) -> bool {
    for _ in 0..50 {
        if client.ping().await.is_err() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn each_tier_reaches_only_its_methods() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let existing = local.plan_create(plan("existing")).await?;

    let issue = |tier| NewAgentClient {
        name: format!("agent {tier}"),
        kind: AgentClientKind::ClaudeCode,
        tier,
    };
    let read = local.agent_client_issue(issue(AgentTier::ReadOnly)).await?;
    let launch = local.agent_client_issue(issue(AgentTier::Launch)).await?;
    let full = local.agent_client_issue(issue(AgentTier::Full)).await?;

    // Read only: reads work, writes are not methods at all.
    let as_read = connect_unix_as_agent(&otd.socket, Some(&read.token)).await?;
    assert_eq!(
        as_read.plan_get(existing.id).await?.map(|p| p.id),
        Some(existing.id)
    );
    let current = as_read.agent_client_current().await?;
    assert_eq!(current.map(|c| c.tier), Some(AgentTier::ReadOnly));
    let refused = as_read.plan_create(plan("nope")).await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");

    // Launch: creates and updates, but no deletes.
    let as_launch = connect_unix_as_agent(&otd.socket, Some(&launch.token)).await?;
    let made = as_launch.plan_create(plan("launched")).await?;
    let refused = as_launch.plan_delete(made.id).await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");

    // Full: deletes too.
    let as_full = connect_unix_as_agent(&otd.socket, Some(&full.token)).await?;
    as_full.plan_delete(made.id).await?;

    // No tier reaches what only the user may do.
    assert!(as_full.pairing_begin(None).await.is_err());
    assert!(as_full.agent_client_list().await.is_err());
    // Nor when a thread leaves and comes back to the user's list.
    let thread: ChatId = "01a2344c-9c46-7d8e-8b63-3a266532109f".parse()?;
    for refused in [
        as_full.chat_snooze(thread, None, None).await,
        as_full.chat_wake(thread, None).await,
    ] {
        assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");
    }
    // Nor a user's terminal: an agent reads one, it never clears it.
    let refused = as_full
        .terminals_clear(ot_client::TerminalId("any".to_owned()))
        .await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");

    // A legacy ot-mcp with no token keeps the whole agent surface.
    let legacy = connect_unix_as_agent(&otd.socket, None).await?;
    let note = legacy
        .note_create(NewNote {
            content: "legacy".to_owned(),
            ..NewNote::default()
        })
        .await?;
    legacy.note_delete(note.id).await?;
    assert_eq!(legacy.agent_client_current().await?, None);

    // Using a token records it.
    let listed = local.agent_client_list().await?;
    assert_eq!(listed.len(), 3);
    assert!(listed.iter().all(|client| client.last_used_at.is_some()));
    Ok(())
}

#[tokio::test]
async fn a_wrong_or_revoked_token_is_refused_and_open_connections_close() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    let issued = local
        .agent_client_issue(NewAgentClient {
            name: "Codex".to_owned(),
            kind: AgentClientKind::Codex,
            tier: AgentTier::Launch,
        })
        .await?;

    // A token for another id, or a mangled secret, is refused at the upgrade.
    // The last hex digit, always changed (a fixed replacement would match it one time in 16).
    let (head, last) = issued.token.split_at(issued.token.len() - 1);
    let mangled = format!("{head}{}", if last == "0" { "1" } else { "0" });
    for bad in [mangled.as_str(), "not-a-token"] {
        let refused = connect_unix_as_agent(&otd.socket, Some(bad)).await;
        assert!(
            matches!(&refused, Err(err) if err.is_unauthorized()),
            "{bad}: {refused:?}"
        );
    }

    // Changing the tier closes the open connection; reconnecting gets the new tier.
    let open = connect_unix_as_agent(&otd.socket, Some(&issued.token)).await?;
    local
        .agent_client_set_tier(issued.client.id, AgentTier::ReadOnly)
        .await?;
    assert!(
        closes(&open).await,
        "a re-tiered client's connection stayed open"
    );
    let again = connect_unix_as_agent(&otd.socket, Some(&issued.token)).await?;
    let refused = again.plan_create(plan("now read only")).await;
    assert!(is_code(&refused, METHOD_NOT_FOUND), "{refused:?}");

    // Renewing replaces the token: the old one stops working, the new one works.
    let renewed = local.agent_client_renew(issued.client.id).await?;
    assert!(
        closes(&again).await,
        "a renewed client's old connection stayed open"
    );
    let old = connect_unix_as_agent(&otd.socket, Some(&issued.token)).await;
    assert!(matches!(&old, Err(err) if err.is_unauthorized()), "{old:?}");
    let fresh = connect_unix_as_agent(&otd.socket, Some(&renewed.token)).await?;
    assert_eq!(fresh.ping().await?, "pong");

    // Revoking refuses new connections and closes the open one.
    local.agent_client_revoke(issued.client.id).await?;
    assert!(
        closes(&fresh).await,
        "a revoked client's connection stayed open"
    );
    let gone = connect_unix_as_agent(&otd.socket, Some(&renewed.token)).await;
    assert!(
        matches!(&gone, Err(err) if err.is_unauthorized()),
        "{gone:?}"
    );
    assert!(local.agent_client_list().await?.is_empty());
    let twice = local.agent_client_revoke(issued.client.id).await;
    assert!(is_code(&twice, codes::NOT_FOUND), "{twice:?}");
    Ok(())
}

#[tokio::test]
async fn an_agent_name_must_be_sensible() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let local = otd.unix().await?;
    for name in ["", "   ", &"x".repeat(65), "bad\nname"] {
        let refused = local
            .agent_client_issue(NewAgentClient {
                name: name.to_owned(),
                kind: AgentClientKind::Other,
                tier: AgentTier::ReadOnly,
            })
            .await;
        assert!(is_code(&refused, codes::INVALID), "{name:?}: {refused:?}");
    }
    Ok(())
}
