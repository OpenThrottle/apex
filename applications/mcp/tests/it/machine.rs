//! delegate_chat to a linked machine (plan 01a2344c): two real `otd`s, one paired to the other the
//! way a phone is, and the real `ot-mcp` reaching the second with the saved credentials.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use ot_client::Client;
use ot_client::OtApiClient;
use ot_client::domain::{
    ChatAccess, CheckoutId, CheckoutKind, NewCheckout, NewRepository, TurnStatus,
};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::bins;

/// A running `otd` with phone access on an ephemeral port, killed when dropped.
struct Daemon {
    _child: Child,
    socket: PathBuf,
    tcp: String,
    fingerprint: String,
}

impl Daemon {
    async fn start(dir: &Path) -> anyhow::Result<Self> {
        let socket = dir.join("otd.sock");
        let mut child = Command::new(bins::otd()?)
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
            .arg("--db")
            .arg(dir.join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            .args(["--tcp", "127.0.0.1:0"])
            .arg("--model-dir")
            .arg(dir.join("no-model"))
            .args(["--secrets", "memory"])
            // A delegated turn must never reach a real agent CLI: this one fails at once.
            .env("OT_CLAUDE_BIN", "/usr/bin/false")
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let ready = tokio::time::timeout(
            Duration::from_secs(30),
            BufReader::new(stdout).lines().next_line(),
        )
        .await
        .context("otd did not get ready in time")??
        .context("otd exited before it was ready")?;
        let field = |name: &str| {
            ready
                .split_whitespace()
                .find_map(|kv| kv.strip_prefix(name))
                .map(str::to_owned)
        };
        let (Some(tcp), Some(fingerprint)) = (field("tcp="), field("fp=")) else {
            bail!("unexpected ready line: {ready}");
        };
        Ok(Self {
            _child: child,
            socket,
            tcp,
            fingerprint,
        })
    }

    async fn unix(&self) -> anyhow::Result<Client> {
        Ok(ot_client::connect_unix(&self.socket).await?)
    }

    /// Pair a device the way a phone does, and save its credentials as `dir/<name>.json`.
    async fn link_as(&self, dir: &Path, name: &str) -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        let invite = self.unix().await?.pairing_begin().await?;
        let payload = ot_client::PairingPayload::parse(&invite.payload)?;
        let pairing = ot_client::connect_pairing(&self.tcp, &payload.fingerprint).await?;
        let paired = pairing
            .pairing_complete(payload.secret, "laptop".to_owned())
            .await?;
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{name}.json"));
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "token": paired.token,
                "deviceId": paired.device.id.to_string(),
                "deviceName": "laptop",
                "fingerprint": self.fingerprint,
                "addresses": [self.tcp],
            }))?,
        )?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
}

async fn checkout(client: &Client, path: &Path, remote: &str) -> anyhow::Result<CheckoutId> {
    let repository = client
        .repository_register(NewRepository {
            name: "apex".to_owned(),
            remote_url: Some(remote.to_owned()),
            ..NewRepository::default()
        })
        .await?;
    Ok(client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id)
}

fn text_of(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn delegate_chat_starts_a_child_on_a_linked_machine() -> anyhow::Result<()> {
    let here_dir = tempfile::tempdir()?;
    let there_dir = tempfile::tempdir()?;
    let here = Daemon::start(here_dir.path()).await?;
    let there = Daemon::start(there_dir.path()).await?;
    let machines = here_dir.path().join("machines");
    there.link_as(&machines, "studio").await?;

    // The same repository on both machines, by its remote.
    let local = here.unix().await?;
    let remote_url = "https://github.com/openthrottle/apex.git";
    let local_checkout = checkout(&local, here_dir.path(), remote_url).await?;
    let remote_checkout = checkout(&there.unix().await?, there_dir.path(), remote_url).await?;
    let parent = local
        .chat_create(
            Some("Coordinate".to_owned()),
            None,
            None,
            None,
            Some(ChatAccess::AutoAcceptEdits),
            Some(vec![local_checkout]),
        )
        .await?;

    let mut command = Command::new(env!("CARGO_BIN_EXE_ot-mcp"));
    command
        .env("OTD_SOCKET", &here.socket)
        .env("OT_MACHINES_DIR", &machines)
        .env_remove("OT_CHAT_ID")
        .env("RUST_LOG", "warn")
        .current_dir(here_dir.path());
    let mcp = ().serve(rmcp::transport::TokioChildProcess::new(command)?).await?;
    let call = |args: Value| {
        let peer = mcp.peer().clone();
        async move {
            let Value::Object(arguments) = args else {
                bail!("arguments are an object");
            };
            Ok(peer
                .call_tool(CallToolRequestParams::new("delegate_chat").with_arguments(arguments))
                .await?)
        }
    };

    let result = call(json!({
        "prompt": "Run the benchmarks",
        "parentChatId": parent.id.to_string(),
        "target": "machine",
        "machine": "studio",
        "wait": true,
        "timeoutMinutes": 1,
    }))
    .await?;
    ensure!(
        result.is_error != Some(true),
        "{}",
        text_of(&result.content)
    );
    let data = result.structured_content.context("no structured content")?;
    assert_eq!(data["machine"], json!("studio"));
    // The child's CLI is /usr/bin/false on the remote machine, so its turn fails there.
    assert_eq!(data["status"], json!("FAILED"));
    let child_id = data["chat"]["id"].as_str().context("child id")?.to_owned();

    // The child is a chat on the other machine, in its checkout, under the parent's access.
    let there_client = there.unix().await?;
    let child = there_client
        .chat_get(child_id.parse()?)
        .await?
        .context("the child is on the linked machine")?;
    assert_eq!(child.chat.targets, vec![remote_checkout]);
    assert_eq!(child.chat.access, ChatAccess::AutoAcceptEdits);
    let turns = there_client.chat_turns(child.chat.id, None, None).await?;
    assert_eq!(turns.turns[0].turn.status, TurnStatus::Failed);
    assert!(
        local.chat_get(child.chat.id).await?.is_none(),
        "not on this machine"
    );

    // More access than the parent, an unknown machine and a bad name are refused.
    for args in [
        json!({ "prompt": "x", "parentChatId": parent.id.to_string(), "target": "machine",
                "machine": "studio", "access": "fullAccess" }),
        json!({ "prompt": "x", "parentChatId": parent.id.to_string(), "target": "machine",
                "machine": "nowhere" }),
        json!({ "prompt": "x", "parentChatId": parent.id.to_string(), "target": "machine",
                "machine": "../studio" }),
    ] {
        let refused = call(args).await?;
        ensure!(
            refused.is_error == Some(true),
            "should fail: {}",
            text_of(&refused.content)
        );
    }
    // get_chat reads the thread there through its link, and names a machine it cannot reach.
    let read = |link: String| {
        let peer = mcp.peer().clone();
        async move {
            let Value::Object(arguments) = json!({ "id": link }) else {
                bail!("arguments are an object");
            };
            Ok(peer
                .call_tool(CallToolRequestParams::new("get_chat").with_arguments(arguments))
                .await?)
        }
    };
    let linked = read(format!("openthrottle://chat/{child_id}?machine=studio")).await?;
    let text = text_of(&linked.content);
    ensure!(linked.is_error != Some(true), "{text}");
    ensure!(
        text.contains("on studio") && text.contains("Run the benchmarks"),
        "{text}"
    );

    use std::os::unix::fs::PermissionsExt as _;
    let gone = machines.join("gone.json");
    std::fs::write(
        &gone,
        r#"{"token":"t","fingerprint":"ab","addresses":["127.0.0.1:1"]}"#,
    )?;
    std::fs::set_permissions(&gone, std::fs::Permissions::from_mode(0o600))?;
    let unreachable = read(format!("openthrottle://chat/{child_id}?machine=gone")).await?;
    let text = text_of(&unreachable.content);
    ensure!(
        unreachable.is_error == Some(true) && text.contains("could not reach gone"),
        "{text}"
    );
    mcp.cancel().await?;
    Ok(())
}
