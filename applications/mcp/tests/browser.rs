//! `ot-mcp --browser` as an agent runs it: over stdio, only the browser tools, and a clear error
//! when the daemon is not there. No daemon and no browser are started.

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::transport::TokioChildProcess;
use tokio::process::Command;

#[tokio::test]
async fn the_browser_mode_serves_only_the_browser_tools() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_ot-mcp"));
    command
        .arg("--browser")
        .env("OTD_SOCKET", dir.path().join("none.sock"))
        .env("RUST_LOG", "warn");
    let running = ().serve(TokioChildProcess::new(command)?).await?;

    let mut names: Vec<String> = running
        .peer()
        .list_all_tools()
        .await?
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "click",
            "close_tab",
            "list_tabs",
            "open",
            "read_text",
            "screenshot",
            "switch_tab",
            "type"
        ]
    );

    // With no daemon to ask for the browser, a tool call fails as a tool error, not a crash.
    let mut call = CallToolRequestParams::new("open");
    call.arguments = serde_json::json!({ "url": "https://example.test/" })
        .as_object()
        .cloned();
    let result = running.peer().call_tool(call).await?;
    assert_eq!(result.is_error, Some(true));
    let text = result
        .content
        .iter()
        .find_map(ContentBlock::as_text)
        .map(|text| text.text.clone())
        .unwrap_or_default();
    assert!(text.contains("could not reach otd"), "{text}");
    running.cancel().await?;
    Ok(())
}
