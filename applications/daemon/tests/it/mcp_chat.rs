//! A chat turn's MCP servers (OT plan c95247a4) through a real `otd` and a fake `claude` that
//! records its argv and env: the turn's repository set, strict, with secrets only in the env, and a
//! warning in the chat for a server that could not be set up.

use crate::common;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

use crate::common::{Daemon, Timing};
use anyhow::Context as _;
use ot_agents::replay::Recording;
use ot_client::domain::{
    CheckoutKind, McpField, McpScope, McpTransport, NewCheckout, NewRepository, TurnStatus,
};
use ot_client::{Client, McpInstanceRef, NewMcpInstance, OtApiClient, TurnSettings};
use serde_json::Value;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn named(name: &str) -> anyhow::Result<McpInstanceRef> {
    Ok(McpInstanceRef::Name(name.parse()?))
}

/// A fake `claude` that writes its argv (a line each) and env into `dir`, then prints a recorded
/// simple turn.
fn fake_claude(dir: &Path) -> anyhow::Result<std::path::PathBuf> {
    let replay = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays/claude/simple-turn.ndjson");
    let out = dir.join("simple.out");
    std::fs::write(&out, Recording::load(&replay)?.stdout.join("\n") + "\n")?;
    let script = dir.join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n{probe}for a; do printf '%s\\n' \"$a\"; done > '{dir}/argv'\n\
             env > '{dir}/env'\ncat '{out}'\n",
            probe = common::FAKE_CLI_PROBE,
            dir = dir.display(),
            out = out.display(),
        ),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(script)
}

async fn wait_settled(client: &Client, chat: ot_client::domain::ChatId) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let turns = client.chat_turns(chat, None, None).await?.turns;
        if turns.iter().all(|t| t.turn.status.is_settled()) && !turns.is_empty() {
            anyhow::ensure!(
                turns[0].turn.status == TurnStatus::Completed,
                "{:?}",
                turns[0].turn
            );
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the turn never settled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_chat_turn_gets_its_repositorys_mcp_servers_and_warns_about_skipped_ones()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let fake = root.join("fake");
    let work = root.join("work");
    std::fs::create_dir_all(&fake)?;
    std::fs::create_dir_all(&work)?;
    let claude = fake_claude(&fake)?;
    let otd =
        Daemon::start_with_env(&root, FAST, &[], &[("OT_CLAUDE_BIN", claude.as_path())]).await?;
    let client = otd.unix().await?;

    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let target = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: work.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id;

    // Sentry on globally with a token, Notion on globally without one, a custom server turned on
    // for this repository only; the built-in one off so the set does not depend on PATH.
    for preset in ["sentry", "notion"] {
        client
            .mcp_add(NewMcpInstance {
                preset_key: Some(preset.to_owned()),
                enable_globally: true,
                ..NewMcpInstance::default()
            })
            .await?;
    }
    client
        .mcp_add(NewMcpInstance {
            name: Some("internal".parse()?),
            transport: Some(McpTransport::Http {
                url: "https://mcp.internal.example/mcp".to_owned(),
                headers: Default::default(),
            }),
            ..NewMcpInstance::default()
        })
        .await?;
    client
        .mcp_set_secret(
            named("sentry")?,
            McpField::Header("Authorization".to_owned()),
            "sntryu_0123456789abcdefSECRET".to_owned(),
        )
        .await?;
    client
        .mcp_set_enabled(
            named("internal")?,
            McpScope::Repository(repository.id),
            Some(true),
        )
        .await?;
    client
        .mcp_set_enabled(named("openthrottle")?, McpScope::Global, Some(false))
        .await?;

    let sent = client
        .chat_send(
            None,
            "hello".to_owned(),
            None,
            Some(TurnSettings {
                targets: Some(vec![target]),
                ..TurnSettings::default()
            }),
            None,
        )
        .await?;
    wait_settled(&client, sent.chat.id).await?;

    let argv = std::fs::read_to_string(fake.join("argv"))?;
    let args: Vec<&str> = argv.lines().collect();
    assert!(args.contains(&"--strict-mcp-config"), "{argv}");
    let at = args
        .iter()
        .position(|a| *a == "--mcp-config")
        .context("no --mcp-config")?;
    let config: Value = serde_json::from_str(args[at + 1])?;
    let mut names: Vec<&String> = config["mcpServers"]
        .as_object()
        .context("servers")?
        .keys()
        .collect();
    names.sort();
    assert_eq!(names, ["internal", "sentry"]);
    assert_eq!(
        config["mcpServers"]["sentry"]["headers"]["Authorization"],
        "Sentry-Bearer ${OT_MCP_SENTRY_AUTHORIZATION}"
    );
    assert!(!argv.contains("SECRET"));
    let env = std::fs::read_to_string(fake.join("env"))?;
    assert!(
        env.lines()
            .any(|l| l == "OT_MCP_SENTRY_AUTHORIZATION=sntryu_0123456789abcdefSECRET")
    );

    let turns = client.chat_turns(sent.chat.id, None, None).await?.turns;
    let warnings = skipped_lines(&turns[0].events)?;
    assert_eq!(
        warnings,
        [
            "MCP server `notion` was left out of this run: no value is saved for header:Authorization."
        ]
    );
    Ok(())
}

/// The lines a client groups a turn's `mcpSkipped` events into.
fn skipped_lines(events: &[ot_client::domain::ChatEvent]) -> anyhow::Result<Vec<String>> {
    let mut lines = Vec::new();
    for event in events.iter().filter(|e| e.kind == "mcpSkipped") {
        let servers: Vec<ot_client::domain::McpSkipped> =
            serde_json::from_value(event.payload["servers"].clone())?;
        lines.extend(ot_client::domain::McpSkipped::grouped_warnings(&servers));
    }
    Ok(lines)
}
