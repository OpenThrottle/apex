//! The `themes` toolset against a real `otd` (plan 01a2c5ba): an agent with full access publishes a
//! theme and sets it, and one with less is told why it may not.

use std::collections::BTreeSet;
use std::path::Path;

use ot_client::domain::{
    AgentClientKind, AgentTier, ChatAccess, CheckoutKind, NewCheckout, NewRepository,
};
use ot_client::{Client, NewAgentClient, OtApiClient, PublishedThemes, connect_unix};
use rmcp::ServiceExt;
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};

use crate::session::{Daemon, Session, command};

/// `ot-mcp` holding a token of `tier`, as `ot mcp install` registers it.
async fn agent(
    local: &Client,
    socket: &Path,
    cwd: &Path,
    tier: AgentTier,
) -> anyhow::Result<(RunningService<RoleClient, ()>, Session)> {
    let issued = local
        .agent_client_issue(NewAgentClient {
            name: format!("agent {tier}"),
            kind: AgentClientKind::Codex,
            tier,
        })
        .await?;
    let mut command = command(socket, cwd);
    command.env("OT_MCP_TOKEN", issued.token);
    let running = ().serve(TokioChildProcess::new(command)?).await?;
    let session = Session {
        peer: running.peer().clone(),
        called: BTreeSet::new(),
    };
    Ok((running, session))
}

fn dusk() -> Value {
    json!({"name": "Dusk", "appearance": "dark", "canvas": "#101820", "accent": "#FFAA00"})
}

#[tokio::test]
async fn an_agent_with_full_access_publishes_and_sets_a_theme() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path()).await?;
    let local = connect_unix(&daemon.socket).await?;
    let (running, mut s) = agent(&local, &daemon.socket, dir.path(), AgentTier::Full).await?;
    // The apps follow this stream.
    let mut apps = local.themes_subscribe().await?;

    let made = s.ok("publish_theme", json!({"theme": dusk()})).await?;
    assert_eq!(made["theme"]["id"], "dusk");
    assert!(made.get("ignored").is_none(), "{made}");
    let set = s.ok("set_theme", json!({"id": "dusk"})).await?;
    assert_eq!(set["default"]["id"], "dusk");
    let told: PublishedThemes = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let list = apps
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("the stream ended"))??;
            if list.default.is_some() {
                return anyhow::Ok(list);
            }
        }
    })
    .await??;
    assert_eq!(told.default.map(|d| d.id).as_deref(), Some("dusk"));

    // A variant: what get_theme gives goes back in, here as text, with CSS, an image beside the
    // agent and a colour there is none of.
    let read = s.ok("get_theme", json!({"id": "dusk"})).await?;
    let mut theme = read["theme"].clone();
    theme["css"] = json!("[data-slot=\"button\"] { border-radius: 0 }");
    theme["dark"]["colors"]["link"] = json!("#FFFFFF");
    std::fs::write(dir.path().join("sky.png"), b"\x89PNG\r\n\x1a\nrest")?;
    let made = s
        .ok(
            "publish_theme",
            json!({"theme": theme.to_string(), "imagePath": "sky.png"}),
        )
        .await?;
    assert_eq!(made["theme"]["hasCss"], true);
    assert_eq!(made["theme"]["image"]["mime"], "image/png");
    assert_eq!(made["ignored"], json!(["dark.colors.link"]));

    let list = s.ok("list_themes", json!({})).await?;
    assert_eq!(list["themes"].as_array().map(Vec::len), Some(1));
    assert_eq!(list["default"]["id"], "dusk");
    assert_eq!(list["builtIn"][0]["id"], "openthrottle");
    let nord = s.ok("get_theme", json!({"id": "nord"})).await?;
    assert!(nord["theme"]["light"]["colors"]["surface"].is_string());
    s.ok("set_theme", json!({"id": "openthrottle"})).await?;

    let mut wrong = dusk();
    wrong["accent"] = json!("orange");
    for (tool, args, says) in [
        ("publish_theme", json!({"theme": wrong}), "`accent`"),
        ("publish_theme", json!({"theme": 3}), "JSON object"),
        (
            "publish_theme",
            json!({"theme": dusk(), "imagePath": "gone.png"}),
            "gone.png",
        ),
        ("set_theme", json!({"id": "gone"}), "list_themes"),
        ("get_theme", json!({"id": "gone"}), "list_themes"),
    ] {
        let said = s.err(tool, args).await?;
        assert!(said.contains(says), "{tool}: {said}");
    }
    running.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn an_agent_with_less_is_told_why_it_may_not() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path()).await?;
    let local = connect_unix(&daemon.socket).await?;
    for tier in [AgentTier::ReadOnly, AgentTier::Launch] {
        let (running, mut s) = agent(&local, &daemon.socket, dir.path(), tier).await?;
        for (tool, args) in [
            ("publish_theme", json!({"theme": dusk()})),
            ("set_theme", json!({"id": "nord"})),
        ] {
            let said = s.err(tool, args).await?;
            for part in ["Only an agent with full access", tier.display_name()] {
                assert!(said.contains(part), "{tool} as {tier}: {said}");
            }
        }
        // Reading is every agent's.
        s.ok("list_themes", json!({})).await?;
        s.ok("get_theme", json!({"id": "nord"})).await?;
        running.cancel().await?;
    }
    let now = local.themes_list().await?;
    assert!(now.themes.is_empty() && now.default.is_none(), "{now:?}");
    Ok(())
}

/// A thread's agent has no token, and the built-in server's tools run without asking, so the thread's
/// access is what counts.
#[tokio::test]
async fn a_thread_needs_full_access() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path()).await?;
    let local = connect_unix(&daemon.socket).await?;
    let repository = local
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = local
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    for access in [
        ChatAccess::Supervised,
        ChatAccess::AutoAcceptEdits,
        ChatAccess::FullAccess,
    ] {
        let chat = local
            .chat_create(
                None,
                None,
                None,
                None,
                Some(access),
                Some(vec![checkout.id]),
                None,
            )
            .await?;
        let mut command = command(&daemon.socket, dir.path());
        command.env("OT_CHAT_ID", chat.id.to_string());
        let running = ().serve(TokioChildProcess::new(command)?).await?;
        let mut s = Session {
            peer: running.peer().clone(),
            called: BTreeSet::new(),
        };
        for (tool, args) in [
            ("publish_theme", json!({"theme": dusk()})),
            ("set_theme", json!({"id": "nord"})),
        ] {
            if access == ChatAccess::FullAccess {
                s.ok(tool, args).await?;
            } else {
                let said = s.err(tool, args).await?;
                assert!(said.contains("Only a thread with Full access"), "{said}");
            }
        }
        let now = local.themes_list().await?;
        assert_eq!(now.default.is_some(), access == ChatAccess::FullAccess);
        running.cancel().await?;
    }
    Ok(())
}
