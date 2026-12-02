//! MCP Apps against a real stdio server (plan 01a2344c): the `mcp_app_server` example.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_chat::apps::{AppError, McpApps, ServerSpec};
use serde_json::{Map, Value, json};

/// The example server: built here (a no-op when it is current), since a test does not build its
/// package's examples on its own. Cargo reports where it put the executable.
fn server_bin() -> anyhow::Result<PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = std::process::Command::new(cargo)
        .args([
            "build",
            "-q",
            "-p",
            "ot-chat",
            "--example",
            "mcp_app_server",
        ])
        .args(["--message-format", "json"])
        .current_dir(&root)
        .output()?;
    ensure!(
        output.status.success(),
        "building the example server failed"
    );
    String::from_utf8(output.stdout)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|message| {
            let executable = message.get("executable")?.as_str()?;
            executable
                .ends_with("mcp_app_server")
                .then(|| PathBuf::from(executable))
        })
        .context("cargo did not report the example's executable")
}

fn demo() -> anyhow::Result<ServerSpec> {
    Ok(ServerSpec::Stdio {
        command: server_bin()?.display().to_string(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
    })
}

fn apps() -> McpApps {
    McpApps::new(Duration::from_secs(20))
}

#[tokio::test]
async fn a_declared_app_is_read_from_its_server() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let demo = demo()?;
    let app = apps()
        .resolve(&demo, cwd.path(), "demo", "show_forecast", None)
        .await?
        .context("show_forecast declares an app")?;
    assert_eq!(app.uri, "ui://demo/forecast");
    assert_eq!(
        (app.server.as_str(), app.tool.as_str()),
        ("demo", "show_forecast")
    );
    assert!(app.html.contains("Forecast app"));
    assert_eq!(app.meta, json!({"prefersBorder": true}));
    assert_eq!(app.read_only_tools, ["get_forecast"]);
    Ok(())
}

#[tokio::test]
async fn a_tool_without_an_app_has_none_unless_its_result_names_one() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let demo = demo()?;
    assert_eq!(
        apps()
            .resolve(&demo, cwd.path(), "demo", "plain_tool", None)
            .await?,
        None
    );
    let hinted = apps()
        .resolve(
            &demo,
            cwd.path(),
            "demo",
            "plain_tool",
            Some("ui://demo/hinted"),
        )
        .await?
        .context("the hint names an app")?;
    assert_eq!(hinted.html, "<p>hinted app</p>");
    let refused = apps()
        .resolve(
            &demo,
            cwd.path(),
            "demo",
            "plain_tool",
            Some("https://example.com/app"),
        )
        .await;
    assert!(matches!(refused, Err(AppError::NotUi(_))), "{refused:?}");
    Ok(())
}

#[tokio::test]
async fn an_app_calls_its_servers_tools() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let demo = demo()?;
    let mut arguments = Map::new();
    arguments.insert("city".to_owned(), Value::from("Bergen"));
    let result = apps()
        .call_tool(&demo, cwd.path(), "get_forecast", arguments)
        .await?;
    assert_eq!(
        result.pointer("/content/0/text"),
        Some(&json!("Sunny in Bergen"))
    );
    let missing = apps()
        .call_tool(&demo, cwd.path(), "nope", Map::new())
        .await;
    assert!(
        matches!(&missing, Err(AppError::Server(message)) if message.contains("no tool")),
        "{missing:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_unstartable_or_remote_server_is_refused() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let gone = ServerSpec::Stdio {
        command: "/nonexistent/server".to_owned(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
    };
    let refused = apps().resolve(&gone, cwd.path(), "gone", "t", None).await;
    assert!(matches!(refused, Err(AppError::Start(_))), "{refused:?}");
    let remote = ServerSpec::Http {
        url: "https://example.com/mcp".to_owned(),
    };
    let refused = apps()
        .resolve(&remote, cwd.path(), "remote", "t", None)
        .await;
    assert!(matches!(refused, Err(AppError::Remote)), "{refused:?}");
    Ok(())
}

#[tokio::test]
async fn a_tool_known_to_have_no_app_needs_no_server_again() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let apps = apps();
    assert_eq!(
        apps.resolve(&demo()?, cwd.path(), "demo", "set_alarm", None)
            .await?,
        None
    );
    // With the server unstartable, the remembered tool list still answers for a tool without an
    // app...
    let gone = ServerSpec::Stdio {
        command: "/nonexistent/server".to_owned(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        apps.resolve(&gone, cwd.path(), "demo", "set_alarm", None)
            .await?,
        None
    );
    // ...but a tool with one needs the server.
    let declared = apps
        .resolve(&gone, cwd.path(), "demo", "show_forecast", None)
        .await;
    assert!(matches!(declared, Err(AppError::Start(_))), "{declared:?}");
    Ok(())
}
