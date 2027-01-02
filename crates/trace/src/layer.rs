//! The `tracing_subscriber` layer that writes each finished span.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write as _;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::span::{Attributes, Id, Record};
use tracing::{Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

use crate::{ATTRIBUTES, ERROR_CODE, OUTCOME, Outcome, SpanRecord};

/// The longest attribute value written; a longer one is no id or name, and is dropped.
const LONGEST_VALUE: usize = 128;

/// A layer writing every finished apex span at info level and above to `writer`, one whole line per
/// write. It has its own filter, so `RUST_LOG` does not silence it.
pub fn layer<S, W>(writer: W) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'a> MakeWriter<'a> + 'static,
{
    TraceLayer { writer }.with_filter(filter_fn(is_traced).with_max_level_hint(LevelFilter::INFO))
}

/// Apex's own spans only: a dependency's could name anything.
fn is_traced(meta: &Metadata<'_>) -> bool {
    let target = meta.target();
    meta.is_span()
        && *meta.level() <= tracing::Level::INFO
        && (target.starts_with("ot_") || target == "otd" || target.starts_with("otd::"))
}

struct TraceLayer<W> {
    writer: W,
}

/// A span that has not finished, kept with it in the registry.
struct Open {
    trace_id: String,
    span_id: String,
    parent_id: Option<String>,
    start_ms: u64,
    started: Instant,
    fields: Fields,
}

#[derive(Default)]
struct Fields {
    outcome: Option<Outcome>,
    error_code: Option<String>,
    attributes: BTreeMap<String, String>,
}

impl Fields {
    fn take(&mut self, field: &Field, value: impl FnOnce() -> String) {
        let name = field.name();
        if name == OUTCOME {
            self.outcome = match value().as_str() {
                "ok" => Some(Outcome::Ok),
                "error" => Some(Outcome::Error),
                "cancelled" => Some(Outcome::Cancelled),
                _ => self.outcome,
            };
        } else if name == ERROR_CODE {
            let code = value();
            if is_code(&code) {
                self.error_code = Some(code);
            }
        } else if ATTRIBUTES.contains(&name) {
            let value = value();
            if value.len() <= LONGEST_VALUE {
                self.attributes.insert(name.to_owned(), value);
            }
        }
    }
}

/// A token such as `not_found` or `-32601`, which a message is not.
fn is_code(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.take(field, || value.to_owned());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.take(field, || value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.take(field, || value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.take(field, || value.to_string());
    }

    // `%value` arrives here too, formatting as its `Display`.
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.take(field, || format!("{value:?}"));
    }
}

/// `N` random bytes in hex.
fn random_id<const N: usize>() -> String {
    let mut bytes = [0u8; N];
    // Without the system's randomness an id is all zeros: the span is still worth writing.
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl<S, W> Layer<S> for TraceLayer<W>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'a> MakeWriter<'a> + 'static,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let parent = span.parent().and_then(|parent| {
            let extensions = parent.extensions();
            let open = extensions.get::<Open>()?;
            Some((open.trace_id.clone(), open.span_id.clone()))
        });
        let (trace_id, parent_id) = match parent {
            Some((trace_id, parent_id)) => (trace_id, Some(parent_id)),
            None => (random_id::<16>(), None),
        };
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        span.extensions_mut().insert(Open {
            trace_id,
            span_id: random_id::<8>(),
            parent_id,
            start_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0)),
            started: Instant::now(),
            fields,
        });
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        if let Some(open) = span.extensions_mut().get_mut::<Open>() {
            values.record(&mut open.fields);
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let Some(open) = span.extensions_mut().remove::<Open>() else {
            return;
        };
        let Fields {
            outcome,
            error_code,
            attributes,
        } = open.fields;
        let record = SpanRecord {
            trace_id: open.trace_id,
            span_id: open.span_id,
            parent_id: open.parent_id,
            name: span.name().to_owned(),
            start_ms: open.start_ms,
            duration_us: u64::try_from(open.started.elapsed().as_micros()).unwrap_or(u64::MAX),
            outcome: outcome.unwrap_or(if error_code.is_some() {
                Outcome::Error
            } else {
                Outcome::Ok
            }),
            error_code,
            attributes,
        };
        if let Ok(mut line) = serde_json::to_vec(&record) {
            line.push(b'\n');
            // A trace that cannot be written must not disturb the work it measured.
            let _ = self.writer.make_writer().write_all(&line);
        }
    }
}
