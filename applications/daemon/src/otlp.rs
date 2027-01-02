//! Traces sent to the user's own OpenTelemetry receiver, over OTLP/HTTP (OT plan 01a2d21b).
//!
//! What is sent is read from the lines the trace files get, so it has passed `ot-trace`'s allowed
//! attributes and the thread-secret scrubber. Nothing is connected to while no address is named.
//! One thread sends, from a bounded queue: a receiver that is down costs dropped spans, never
//! memory or time. Headers are read by `opentelemetry-otlp` from its own variables and are never
//! held, logged or returned here.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use opentelemetry::trace::{
    SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceId, TraceState,
};
use opentelemetry::{InstrumentationScope, KeyValue};
use opentelemetry_otlp::{
    Protocol, RetryPolicy, SpanExporter, WithExportConfig as _, WithHttpConfig as _,
};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::{SpanData, SpanEvents, SpanExporter as _, SpanLinks};
use ot_api::{TraceExportError, TraceExportSource, TraceExportState, TraceExportTest};
use ot_service::TraceExport;
use ot_trace::{ERROR_CODE, OUTCOME, Outcome, SpanRecord};
use url::Url;

/// The most spans waiting to be sent; a span that finds it full is dropped.
const QUEUE: usize = 2048;
/// The most spans in one request.
const BATCH: usize = 512;
/// How long a batch is gathered for.
const GATHER: Duration = Duration::from_millis(500);
/// How long one request may take.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `otd` waits at exit for the last spans to leave.
const FLUSH_WAIT: Duration = Duration::from_secs(1);

/// The `OTEL_EXPORTER_OTLP_*` variables that choose the address and the encoding.
#[derive(Debug, Default)]
pub(crate) struct Environment {
    traces_endpoint: Option<String>,
    endpoint: Option<String>,
    protocol: Option<String>,
}

impl Environment {
    pub(crate) fn read() -> Self {
        let read = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        Self {
            traces_endpoint: read("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT"),
            endpoint: read("OTEL_EXPORTER_OTLP_ENDPOINT"),
            protocol: read("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL")
                .or_else(|| read("OTEL_EXPORTER_OTLP_PROTOCOL")),
        }
    }

    /// The address in force: a variable wins over `saved`. As the OpenTelemetry specification
    /// says, the traces variable is the whole address and the general one is its base. A saved
    /// address with no path gets the traces path too.
    fn target(&self, saved: Option<&str>) -> Option<(String, TraceExportSource)> {
        if let Some(url) = &self.traces_endpoint {
            return Some((url.clone(), TraceExportSource::TracesEndpointVariable));
        }
        if let Some(base) = &self.endpoint {
            let url = format!("{}/v1/traces", base.trim_end_matches('/'));
            return Some((url, TraceExportSource::EndpointVariable));
        }
        let saved = saved?;
        let bare = Url::parse(saved).is_ok_and(|url| url.path() == "/");
        let url = if bare {
            format!("{}/v1/traces", saved.trim_end_matches('/'))
        } else {
            saved.to_owned()
        };
        Some((url, TraceExportSource::Setting))
    }

    fn protocol(&self) -> Result<Protocol, &'static str> {
        match self.protocol.as_deref().map(str::trim) {
            None | Some("http/protobuf") => Ok(Protocol::HttpBinary),
            Some("http/json") => Ok(Protocol::HttpJson),
            Some(_) => Err("only http/protobuf and http/json can be sent"),
        }
    }
}

/// `url` as it may be shown: a variable's address can hold a password or a token.
fn shown(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut url) => {
            // Neither can fail for an address with a host.
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.into()
        }
        Err(_) => "(an address that cannot be read)".to_owned(),
    }
}

#[derive(Debug, Default)]
struct Shared {
    saved: Option<String>,
    last_success_ms: Option<u64>,
    last_error: Option<TraceExportError>,
    failing: bool,
}

#[derive(Debug)]
enum Message {
    Span(Box<SpanRecord>),
    /// Send what is queued, then answer.
    Flush(SyncSender<()>),
}

#[derive(Debug)]
pub(crate) struct Exporter {
    environment: Environment,
    version: &'static str,
    /// Whether there is an address: asked for every span, so not behind the lock.
    on: AtomicBool,
    shared: Mutex<Shared>,
    queue: SyncSender<Message>,
}

impl Exporter {
    pub(crate) fn new(environment: Environment, version: &'static str) -> Arc<Self> {
        let (queue, spans) = sync_channel(QUEUE);
        let on = environment.target(None).is_some();
        let exporter = Arc::new(Self {
            environment,
            version,
            on: AtomicBool::new(on),
            shared: Mutex::default(),
            queue,
        });
        let sender = Arc::clone(&exporter);
        // Its own thread: the blocking HTTP client may not be used on the runtime's.
        let spawned = std::thread::Builder::new()
            .name("otlp-export".to_owned())
            .spawn(move || sender.run(&spans));
        if let Err(err) = spawned {
            tracing::warn!(%err, "cannot start the trace exporter");
        }
        exporter
    }

    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn target(&self) -> Option<(String, TraceExportSource)> {
        self.environment.target(self.shared().saved.as_deref())
    }

    /// Wait a moment for what is queued to be sent.
    pub(crate) fn flush(&self) {
        if !self.on.load(Ordering::Relaxed) {
            return;
        }
        let (done, waiting) = sync_channel(1);
        if self.queue.try_send(Message::Flush(done)).is_ok() {
            let _ = waiting.recv_timeout(FLUSH_WAIT);
        }
    }

    fn run(&self, queue: &Receiver<Message>) {
        // The client for the address it was built for.
        let mut built: Option<(String, SpanExporter)> = None;
        while let Ok(first) = queue.recv() {
            let mut batch = Vec::new();
            let mut flushed = None;
            let deadline = Instant::now() + GATHER;
            let mut next = Some(first);
            while let Some(message) = next.take() {
                match message {
                    Message::Span(span) => batch.push(*span),
                    Message::Flush(done) => {
                        flushed = Some(done);
                        break;
                    }
                }
                if batch.len() < BATCH {
                    let left = deadline.saturating_duration_since(Instant::now());
                    next = queue.recv_timeout(left).ok();
                }
            }
            // Asked again after gathering: a cleared address sends nothing more.
            match self.target() {
                Some((url, _)) if !batch.is_empty() => self.send_batch(&mut built, &url, &batch),
                Some(_) => {}
                None => built = None,
            }
            if let Some(done) = flushed {
                let _ = done.send(());
            }
        }
    }

    fn send_batch(
        &self,
        built: &mut Option<(String, SpanExporter)>,
        url: &str,
        batch: &[SpanRecord],
    ) {
        if built.as_ref().is_none_or(|(to, _)| to != url) {
            *built = None;
            match self.build(url) {
                Ok(exporter) => *built = Some((url.to_owned(), exporter)),
                Err(message) => return self.record(Err(message)),
            }
        }
        if let Some((_, exporter)) = built {
            self.record(send(exporter, batch));
        }
    }

    fn build(&self, url: &str) -> Result<SpanExporter, String> {
        let protocol = self.environment.protocol()?;
        let mut exporter = SpanExporter::builder()
            .with_http()
            .with_http_client(client()?)
            .with_endpoint(url)
            .with_protocol(protocol)
            .with_timeout(SEND_TIMEOUT)
            .with_retry_policy(RetryPolicy::disabled())
            .build()
            // The error can quote the address, which may hold a token.
            .map_err(|_| "the address or an OTEL_EXPORTER_OTLP_* variable is not valid")?;
        // `builder_empty`: no detector adds a host name or a user name.
        let resource = Resource::builder_empty()
            .with_attributes([
                KeyValue::new("service.name", "otd"),
                KeyValue::new("service.version", self.version),
            ])
            .build();
        exporter.set_resource(&resource);
        Ok(exporter)
    }

    /// Keep how a send went, and say so once when sends start or stop failing.
    fn record(&self, sent: Result<(), String>) {
        let mut shared = self.shared();
        let was_failing = shared.failing;
        shared.failing = sent.is_err();
        match sent {
            Ok(()) => {
                shared.last_success_ms = Some(now_ms());
                drop(shared);
                if was_failing {
                    tracing::info!("traces reach the receiver again");
                }
            }
            Err(message) => {
                shared.last_error = Some(TraceExportError {
                    message: message.clone(),
                    at_ms: now_ms(),
                });
                drop(shared);
                if !was_failing {
                    tracing::warn!(
                        error = message,
                        "cannot send traces; spans are dropped until the receiver answers"
                    );
                }
            }
        }
    }
}

impl TraceExport for Exporter {
    fn set_saved_url(&self, url: Option<String>) {
        let mut shared = self.shared();
        shared.saved = url;
        let on = self.environment.target(shared.saved.as_deref()).is_some();
        self.on.store(on, Ordering::Relaxed);
    }

    fn state(&self) -> TraceExportState {
        let target = self.target();
        let shared = self.shared();
        TraceExportState {
            url: target.as_ref().map(|(url, _)| shown(url)),
            source: target.map(|(_, source)| source),
            last_success_ms: shared.last_success_ms,
            last_error: shared.last_error.clone(),
            failing: shared.failing,
        }
    }

    fn test(&self) -> TraceExportTest {
        let Some((url, _)) = self.target() else {
            return TraceExportTest {
                ok: false,
                error: Some("no address is set".to_owned()),
            };
        };
        let span = SpanRecord {
            trace_id: test_id(32),
            span_id: test_id(16),
            parent_id: None,
            name: "export_test".to_owned(),
            start_ms: now_ms(),
            duration_us: 0,
            outcome: Outcome::Ok,
            error_code: None,
            attributes: std::collections::BTreeMap::new(),
        };
        // Its own client, on its own thread: the sender may be waiting out another request.
        let sent = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    self.build(&url)
                        .and_then(|exporter| send(&exporter, &[span]))
                })
                .join()
                .unwrap_or_else(|_| Err("the test failed unexpectedly".to_owned()))
        });
        self.record(sent.clone());
        TraceExportTest {
            ok: sent.is_ok(),
            error: sent.err(),
        }
    }
}

/// An id of `digits` hex digits for the test span, unlike the one before it.
fn test_id(digits: usize) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |since| since.as_nanos().max(1));
    let text = format!("{nanos:032x}");
    text[text.len() - digits..].to_owned()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0))
}

/// rustls over ring with the platform's verifier, as the daemon's other clients. No redirects: the
/// headers may hold a token meant for this address only.
fn client() -> Result<reqwest::blocking::Client, String> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    let failed = || "TLS cannot be set up".to_owned();
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| failed())?
    .with_platform_verifier()
    .map_err(|_| failed())?
    .with_no_client_auth();
    reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(tls)
        .timeout(SEND_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| failed())
}

/// Post `batch`. The error names no address and no header.
fn send(exporter: &SpanExporter, batch: &[SpanRecord]) -> Result<(), String> {
    let spans: Vec<SpanData> = batch.iter().filter_map(span_data).collect();
    futures_executor::block_on(exporter.export(spans)).map_err(|err| err.to_string())
}

/// A line of the trace file as the span it was, under the same ids.
fn span_data(record: &SpanRecord) -> Option<SpanData> {
    let parent = match &record.parent_id {
        Some(id) => SpanId::from_hex(id).ok()?,
        None => SpanId::INVALID,
    };
    let start = UNIX_EPOCH + Duration::from_millis(record.start_ms);
    let mut attributes: Vec<KeyValue> = record
        .attributes
        .iter()
        .map(|(key, value)| KeyValue::new(key.clone(), value.clone()))
        .collect();
    attributes.push(KeyValue::new(OUTCOME, record.outcome.as_str()));
    if let Some(code) = &record.error_code {
        attributes.push(KeyValue::new(ERROR_CODE, code.clone()));
    }
    Some(SpanData {
        span_context: SpanContext::new(
            TraceId::from_hex(&record.trace_id).ok()?,
            SpanId::from_hex(&record.span_id).ok()?,
            TraceFlags::SAMPLED,
            false,
            TraceState::default(),
        ),
        parent_span_id: parent,
        parent_span_is_remote: false,
        span_kind: SpanKind::Internal,
        name: record.name.clone().into(),
        start_time: start,
        end_time: start + Duration::from_micros(record.duration_us),
        attributes,
        dropped_attributes_count: 0,
        events: SpanEvents::default(),
        links: SpanLinks::default(),
        status: match record.outcome {
            Outcome::Error => Status::error(record.error_code.clone().unwrap_or_default()),
            Outcome::Ok | Outcome::Cancelled => Status::Unset,
        },
        instrumentation_scope: InstrumentationScope::builder("otd").build(),
    })
}

/// The trace layer's second writer: queues each span it is handed, and never blocks.
#[derive(Clone, Debug)]
pub(crate) struct Lines(pub(crate) Arc<Exporter>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Lines {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl Write for Lines {
    /// One whole line per write, as `ot_trace::layer` makes them.
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        if self.0.on.load(Ordering::Relaxed)
            && let Ok(span) = serde_json::from_slice::<SpanRecord>(line)
        {
            let _ = self.0.queue.try_send(Message::Span(Box::new(span)));
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_variable_wins_over_the_saved_address_and_nothing_secret_is_shown() {
        let none = Environment::default();
        assert_eq!(none.target(None), None);
        assert_eq!(
            none.target(Some("http://localhost:4318")),
            Some((
                "http://localhost:4318/v1/traces".to_owned(),
                TraceExportSource::Setting
            ))
        );
        assert_eq!(
            none.target(Some("http://localhost:4318/custom"))
                .map(|(url, _)| url),
            Some("http://localhost:4318/custom".to_owned())
        );
        let general = Environment {
            endpoint: Some("https://user:hunter2@example.test/otlp/".to_owned()),
            ..Environment::default()
        };
        let (url, source) = general.target(Some("http://localhost:4318")).unzip();
        assert_eq!(source, Some(TraceExportSource::EndpointVariable));
        assert_eq!(
            url.as_deref().map(shown).as_deref(),
            Some("https://example.test/otlp/v1/traces")
        );
        let traces = Environment {
            traces_endpoint: Some("http://collector.test/t?key=hunter2".to_owned()),
            ..general
        };
        let (url, source) = traces.target(None).unzip();
        assert_eq!(source, Some(TraceExportSource::TracesEndpointVariable));
        assert_eq!(
            url.as_deref().map(shown).as_deref(),
            Some("http://collector.test/t")
        );
    }
}
