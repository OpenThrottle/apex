//! MCP Apps against a real server (plans 01a2344c and d8f58049): the `mcp_app_server` example,
//! over stdio and over streamable HTTP.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_agents::SecretValue;
use ot_chat::apps::{AppError, McpApps, ServerSpec};
use serde_json::{Map, Value, json};

/// How long the apps client waits on a server. It only guards against a hang: a loaded machine
/// has taken over 30 s to start the example and answer.
const PATIENCE: Duration = Duration::from_secs(120);

/// The example server: built here (a no-op when it is current), since a test does not build its
/// package's examples on its own. Cargo reports where it put the executable.
fn server_bin() -> anyhow::Result<PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut build = std::process::Command::new(cargo);
    build
        .args([
            "build",
            "-q",
            "-p",
            "ot-chat",
            "--example",
            "mcp_app_server",
        ])
        .args(["--message-format", "json"])
        .current_dir(&root);
    // Cargo gives a test its package's variables. Passed on, they tell build scripts that watch
    // them (ring's) to run again, and every test would rebuild the example.
    for (key, _) in std::env::vars() {
        let package = [
            "CARGO_PKG_",
            "CARGO_MANIFEST_",
            "CARGO_CRATE_",
            "CARGO_CFG_",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix));
        if package || key == "OUT_DIR" {
            build.env_remove(key);
        }
    }
    let output = build.output()?;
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

/// The apps client, over a plain-HTTP client: the workspace's reqwest has TLS but no default
/// crypto provider, so even plain HTTP needs one configured.
fn apps() -> McpApps {
    let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("ring supports the default versions")
    .with_root_certificates(rustls::RootCertStore::empty())
    .with_no_client_auth();
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .build()
        .expect("a plain client builds");
    McpApps::new(http, PATIENCE)
}

/// The bearer token the HTTP demo requires.
const TOKEN: &str = "Bearer demo-token";

/// The example served over HTTP on a free port, stopped when dropped.
struct HttpDemo {
    _child: tokio::process::Child,
    url: String,
}

impl HttpDemo {
    async fn start() -> anyhow::Result<Self> {
        use tokio::io::AsyncBufReadExt as _;
        let mut child = tokio::process::Command::new(server_bin()?)
            .args(["--http", "127.0.0.1:0", "--require-header"])
            .arg(format!("Authorization: {TOKEN}"))
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdout = child.stdout.take().context("no stdout")?;
        let url = tokio::io::BufReader::new(stdout)
            .lines()
            .next_line()
            .await?
            .context("the server printed no URL")?;
        Ok(Self { _child: child, url })
    }

    /// The server as an HTTP instance whose `Authorization` header is `token`.
    fn spec(&self, token: &str) -> ServerSpec {
        ServerSpec::Http {
            url: self.url.clone(),
            headers: std::collections::BTreeMap::from([(
                "Authorization".to_owned(),
                SecretValue::new(token),
            )]),
        }
    }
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
    // Port 1 on loopback: nothing listens there.
    let unreachable = ServerSpec::Http {
        url: "http://127.0.0.1:1/mcp?token=secret".to_owned(),
        headers: std::collections::BTreeMap::new(),
    };
    let refused = apps()
        .resolve(&unreachable, cwd.path(), "remote", "t", None)
        .await;
    assert!(
        matches!(&refused, Err(AppError::Unreachable(text)) if !text.contains("secret")),
        "{refused:?}"
    );
    let no_client = McpApps::without_http(PATIENCE)
        .resolve(&unreachable, cwd.path(), "remote", "t", None)
        .await;
    assert!(
        matches!(no_client, Err(AppError::Start(_))),
        "{no_client:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_http_server_shows_its_app_and_takes_its_calls() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let demo = HttpDemo::start().await?;
    let spec = demo.spec(TOKEN);
    let app = apps()
        .resolve(&spec, cwd.path(), "demo", "show_forecast", None)
        .await?
        .context("show_forecast declares an app")?;
    assert_eq!(app.uri, "ui://demo/forecast");
    assert!(app.html.contains("Forecast app"));
    assert_eq!(app.read_only_tools, ["get_forecast"]);
    let hinted = apps()
        .resolve(
            &spec,
            cwd.path(),
            "demo",
            "plain_tool",
            Some("ui://demo/hinted"),
        )
        .await?
        .context("the hint names an app")?;
    assert_eq!(hinted.html, "<p>hinted app</p>");
    // tools/call answers as an event stream that pings first: the result needs the ping answered.
    let mut arguments = Map::new();
    arguments.insert("at".to_owned(), Value::from("07:00"));
    let result = apps()
        .call_tool(&spec, cwd.path(), "set_alarm", arguments)
        .await?;
    assert_eq!(
        result.pointer("/content/0/text"),
        Some(&json!("Alarm set for 07:00"))
    );
    Ok(())
}

#[tokio::test]
async fn an_http_tool_list_read_once_needs_no_server_again() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let apps = apps();
    let demo = HttpDemo::start().await?;
    let spec = demo.spec(TOKEN);
    assert_eq!(
        apps.resolve(&spec, cwd.path(), "demo", "set_alarm", None)
            .await?,
        None
    );
    drop(demo);
    assert_eq!(
        apps.resolve(&spec, cwd.path(), "demo", "set_alarm", None)
            .await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_wrong_bearer_asks_to_sign_in_again() -> anyhow::Result<()> {
    let cwd = tempfile::tempdir()?;
    let demo = HttpDemo::start().await?;
    let refused = apps()
        .resolve(
            &demo.spec("Bearer stale"),
            cwd.path(),
            "demo",
            "show_forecast",
            None,
        )
        .await;
    assert!(
        matches!(refused, Err(AppError::Unauthorized)),
        "{refused:?}"
    );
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
