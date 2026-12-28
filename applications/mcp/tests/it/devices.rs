//! `ot-mcp --devices` as an agent runs it: over stdio, only the device tools, each through `otd`
//! (plan 01a2a1bd). The daemon has made-up devices. A live grant is only ever a running turn's, so what
//! a tool does with one is covered in `ot-service`; here `otd` refuses the call, which shows that it is
//! `otd` that was asked.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, ensure};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::transport::TokioChildProcess;
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::Command;

use crate::bins;

const PATIENCE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn the_devices_mode_serves_only_the_device_tools_and_asks_otd() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    let mut otd = Command::new(bins::otd()?)
        // Never the real 7421: a test daemon serves no OAuth sign-in.
        .env("OTD_SIGN_IN", "off")
        .arg("--db")
        .arg(dir.path().join("otd.db"))
        .arg("--socket")
        .arg(&socket)
        .arg("--model-dir")
        .arg(dir.path().join("no-model"))
        .args(["--secrets", "memory", "--textgen", "off", "--devices", "fake"])
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("spawning otd")?;
    let stdout = otd.stdout.take().context("no stdout")?;
    let ready = tokio::time::timeout(PATIENCE, BufReader::new(stdout).lines().next_line())
        .await??
        .context("otd exited before it was ready")?;
    ensure!(ready.starts_with("otd ready"), "unexpected: {ready}");

    let mut command = Command::new(env!("CARGO_BIN_EXE_ot-mcp"));
    command
        .arg("--devices")
        .env("OTD_SOCKET", &socket)
        .env("OT_DEVICES_GRANT", "a turn that is over")
        .env("RUST_LOG", "warn");
    let running = ().serve(TokioChildProcess::new(command)?).await?;
    let tools = running.peer().list_all_tools().await?;
    let mut names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "device_close",
            "device_inspect",
            "device_install",
            "device_launch",
            "device_list",
            "device_open",
            "device_press",
            "device_rotate",
            "device_screenshot",
            "device_swipe",
            "device_tap",
            "device_type",
        ]
    );

    let device = "ios:FAKE-IPHONE-17";
    for (name, mut args) in [
        ("device_list", serde_json::json!({})),
        ("device_open", serde_json::json!({})),
        ("device_screenshot", serde_json::json!({})),
        ("device_inspect", serde_json::json!({})),
        ("device_tap", serde_json::json!({ "x": 0.5, "y": 0.5 })),
        (
            "device_swipe",
            serde_json::json!({ "from_x": 0.5, "from_y": 0.8, "to_x": 0.5, "to_y": 0.2 }),
        ),
        ("device_type", serde_json::json!({ "text": "hi" })),
        ("device_press", serde_json::json!({ "button": "volume_up" })),
        ("device_press", serde_json::json!({ "key": "Enter" })),
        ("device_rotate", serde_json::json!({ "direction": "left" })),
        ("device_install", serde_json::json!({ "path": "My.app" })),
        (
            "device_launch",
            serde_json::json!({ "app": "com.example.app" }),
        ),
        ("device_close", serde_json::json!({ "shut_down": true })),
    ] {
        if name != "device_list" {
            args["device"] = device.into();
        }
        let mut call = CallToolRequestParams::new(name);
        call.arguments = args.as_object().cloned();
        let result = running.peer().call_tool(call).await?;
        assert_eq!(result.is_error, Some(true), "{name}");
        let text = result.content.iter().find_map(ContentBlock::as_text);
        let text = text.map(|text| text.text.clone()).unwrap_or_default();
        assert!(text.contains("is over"), "{name}: {text}");
    }
    running.cancel().await?;
    Ok(())
}
