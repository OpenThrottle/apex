//! Traces sent to a receiver of the user's (OT plan 01a2d21b), through a real `otd`.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use ot_api::TraceExportSource;
use ot_client::domain::{SettingKey, SettingsScope};
use ot_client::{Client, OtApiClient};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use crate::common::{Daemon, PATIENCE, Timing};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};
const KEY: SettingKey = SettingKey::DiagnosticsOtlpTracesUrl;

/// One request a receiver got: its head in lower case, and its body.
#[derive(Clone)]
struct Posted {
    head: String,
    body: Vec<u8>,
}

/// An OTLP receiver that answers 200 to everything.
struct Receiver {
    addr: SocketAddr,
    posted: Arc<Mutex<Vec<Posted>>>,
}

impl Receiver {
    async fn start() -> anyhow::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let posted = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&posted);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, Arc::clone(&into)));
            }
        });
        Ok(Self { addr, posted })
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn posted(&self) -> Vec<Posted> {
        self.posted
            .lock()
            .map(|posted| posted.clone())
            .unwrap_or_default()
    }

    async fn first(&self) -> anyhow::Result<Posted> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(posted) = self.posted().into_iter().next() {
                return Ok(posted);
            }
            anyhow::ensure!(Instant::now() < deadline, "no span arrived");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

async fn serve(mut stream: TcpStream, posted: Arc<Mutex<Vec<Posted>>>) -> anyhow::Result<()> {
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let request = data
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .and_then(|end| {
                let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|n| n.trim().parse().ok())?;
                let body = data.get(end + 4..end + 4 + length)?.to_vec();
                Some((end + 4 + length, Posted { head, body }))
            });
        if let Some((used, request)) = request {
            data.drain(..used);
            posted.lock().ok().context("a poisoned lock")?.push(request);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await?;
            continue;
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(());
        }
        data.extend_from_slice(&chunk[..read]);
    }
}

async fn set(client: &Client, url: Value) -> anyhow::Result<()> {
    client.settings_set(SettingsScope::Global, KEY, url).await?;
    Ok(())
}

#[tokio::test]
async fn a_saved_address_gets_spans_at_once_and_clearing_it_stops_them() -> anyhow::Result<()> {
    let receiver = Receiver::start().await?;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let state = client.diagnostics_export_state().await?;
    assert_eq!((state.url, state.source), (None, None));
    assert!(!client.diagnostics_export_test().await?.ok);

    set(&client, json!(receiver.url())).await?;
    client.system_info().await?;
    let posted = receiver.first().await?;
    assert!(
        posted.head.starts_with("post /v1/traces "),
        "{}",
        posted.head
    );
    assert!(posted.head.contains("application/x-protobuf"));

    let test = client.diagnostics_export_test().await?;
    assert_eq!((test.ok, test.error), (true, None));
    let state = client.diagnostics_export_state().await?;
    assert_eq!(state.source, Some(TraceExportSource::Setting));
    assert_eq!(state.url, Some(format!("{}/v1/traces", receiver.url())));
    assert!(state.last_success_ms.is_some() && !state.failing);

    set(&client, Value::Null).await?;
    assert_eq!(client.diagnostics_export_state().await?.url, None);
    // What was being sent when the address went has had time to arrive.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = receiver.posted().len();
    for _ in 0..5 {
        client.system_info().await?;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(receiver.posted().len(), before);
    Ok(())
}

#[tokio::test]
async fn the_variables_win_and_only_allowed_attributes_leave() -> anyhow::Result<()> {
    let receiver = Receiver::start().await?;
    let unused = Receiver::start().await?;
    let dir = tempfile::tempdir()?;
    let base = receiver.url();
    let env = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", Path::new(&base)),
        (
            "OTEL_EXPORTER_OTLP_HEADERS",
            Path::new("x-token=hunter2-hunter2"),
        ),
        ("OTEL_EXPORTER_OTLP_PROTOCOL", Path::new("http/json")),
    ];
    let otd = Daemon::start_with_env(dir.path(), FAST, &[], &env).await?;
    let client = otd.unix().await?;
    set(&client, json!(unused.url())).await?;

    let posted = receiver.first().await?;
    assert!(posted.head.contains("x-token: hunter2-hunter2"));
    assert!(client.diagnostics_export_test().await?.ok);
    let state = client.diagnostics_export_state().await?;
    assert_eq!(state.source, Some(TraceExportSource::EndpointVariable));
    assert!(!serde_json::to_string(&state)?.contains("hunter2"));
    assert!(unused.posted().is_empty());

    let keys = |attributes: &Value| -> Vec<String> {
        attributes
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["key"].as_str().map(str::to_owned))
            .collect()
    };
    let mut resource = BTreeSet::new();
    let mut spans = 0;
    for posted in receiver.posted() {
        let body: Value = serde_json::from_slice(&posted.body)?;
        for group in body["resourceSpans"].as_array().into_iter().flatten() {
            resource.extend(keys(&group["resource"]["attributes"]));
            for scope in group["scopeSpans"].as_array().into_iter().flatten() {
                for span in scope["spans"].as_array().into_iter().flatten() {
                    spans += 1;
                    assert!(span["events"].as_array().is_none_or(Vec::is_empty));
                    for key in keys(&span["attributes"]) {
                        assert!(
                            ot_trace::ATTRIBUTES.contains(&key.as_str())
                                || key == ot_trace::OUTCOME
                                || key == ot_trace::ERROR_CODE,
                            "{key} was sent"
                        );
                    }
                }
            }
        }
    }
    assert!(spans > 0);
    assert_eq!(
        resource,
        BTreeSet::from(["service.name".to_owned(), "service.version".to_owned()])
    );
    Ok(())
}

#[tokio::test]
async fn a_receiver_that_is_down_delays_nothing_and_is_logged_once() -> anyhow::Result<()> {
    // Nothing listens on the first; the second accepts and never answers.
    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let silent = TcpListener::bind("127.0.0.1:0").await?;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    set(&client, json!(format!("http://{closed}"))).await?;
    // Apart, so that they leave in several requests.
    for _ in 0..4 {
        client.system_info().await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    let state = client.diagnostics_export_state().await?;
    assert!(state.failing);
    let error = state.last_error.context("no error")?;
    assert!(
        !error.message.contains(&closed.to_string()),
        "{}",
        error.message
    );

    set(&client, json!(format!("http://{}", silent.local_addr()?))).await?;
    let started = Instant::now();
    for _ in 0..200 {
        client.system_info().await?;
    }
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );

    let mut log = String::new();
    for file in std::fs::read_dir(dir.path().join("logs"))? {
        let path = file?.path();
        if path.extension().is_some_and(|e| e == "log") {
            log.push_str(&std::fs::read_to_string(path)?);
        }
    }
    assert_eq!(log.matches("cannot send traces").count(), 1, "{log}");
    Ok(())
}
