//! Spans through the layer into a file and back.

use std::time::Duration;

use ot_trace::{ERROR_CODE, OUTCOME, Outcome, SpanRecord, TraceFile, layer, read_spans};
use tracing::field::Empty;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt as _;

/// The layer takes apex's own spans only, and this test crate is not named like one.
const TARGET: &str = "ot_trace_test";

/// What `work` leaves in the trace files of a new folder, newest first, with everything else that
/// logs turned off as `RUST_LOG=off` would.
fn traced(work: impl FnOnce()) -> std::io::Result<(tempfile::TempDir, Vec<SpanRecord>)> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().to_owned();
    let subscriber = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::sink)
                .with_filter(LevelFilter::OFF),
        )
        .with(layer(move || TraceFile::new(&path)));
    tracing::subscriber::with_default(subscriber, work);
    let spans = read_spans(dir.path()).collect();
    Ok((dir, spans))
}

#[test]
fn a_finished_span_is_written_with_its_parent_duration_and_outcome() -> std::io::Result<()> {
    let (_dir, spans) = traced(|| {
        let parent = tracing::info_span!(target: TARGET, "rpc", rpc.method = "plan.list");
        let _in_parent = parent.enter();
        let child = tracing::info_span!(target: TARGET, "git", outcome = Empty, error_code = Empty);
        std::thread::sleep(Duration::from_millis(2));
        child.record(OUTCOME, Outcome::Error.as_str());
        child.record(ERROR_CODE, "not_found");
        drop(child);
        let dropped = tracing::info_span!(target: TARGET, "job", outcome = Empty);
        dropped.record(OUTCOME, Outcome::Cancelled.as_str());
    })?;
    let [parent, cancelled, child] = spans.as_slice() else {
        panic!("three spans, not {spans:?}");
    };
    assert_eq!((child.name.as_str(), parent.name.as_str()), ("git", "rpc"));
    assert_eq!(child.parent_id.as_deref(), Some(parent.span_id.as_str()));
    assert_eq!(child.trace_id, parent.trace_id);
    assert_eq!((parent.trace_id.len(), parent.span_id.len()), (32, 16));
    assert_eq!(parent.parent_id, None);
    assert!(child.duration_us >= 2_000 && parent.duration_us >= child.duration_us);
    assert!(parent.start_ms > 0 && parent.start_ms <= child.start_ms);
    assert_eq!(parent.outcome, Outcome::Ok);
    assert_eq!(cancelled.outcome, Outcome::Cancelled);
    assert_eq!(child.outcome, Outcome::Error);
    assert_eq!(child.error_code.as_deref(), Some("not_found"));
    assert_eq!(parent.attributes["rpc.method"], "plan.list");
    Ok(())
}

#[test]
fn only_allowed_attributes_are_written() -> std::io::Result<()> {
    let (dir, spans) = traced(|| {
        let span = tracing::info_span!(
            target: TARGET,
            "turn",
            driver = %"codex",
            thread_id = 7,
            prompt = "a secret question",
            path = "/Users/someone/repo",
            model = "m".repeat(200),
            error_code = "no such file: /Users/someone",
            later = Empty,
        );
        span.record("later", "also dropped");
        tracing::info!("an event inside it");
        // Neither a dependency's span nor a debug one is ours to write.
        drop(tracing::info_span!("a_dependency"));
        drop(tracing::debug_span!(target: TARGET, "debugging"));
    })?;
    let [span] = spans.as_slice() else {
        panic!("one span, not {spans:?}");
    };
    let keys: Vec<&str> = span.attributes.keys().map(String::as_str).collect();
    assert_eq!(keys, ["driver", "thread_id"]);
    assert_eq!(span.attributes["driver"], "codex");
    assert_eq!(span.error_code, None);
    let text: String = std::fs::read_dir(dir.path())?
        .flatten()
        .map(|entry| std::fs::read_to_string(entry.path()))
        .collect::<std::io::Result<_>>()?;
    for content in ["secret", "someone", "dropped", "an event"] {
        assert!(!text.contains(content), "{content:?} is in {text:?}");
    }
    Ok(())
}

#[test]
fn the_reader_goes_newest_first_and_skips_broken_lines() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let line = |name: &str| {
        format!(
            "{{\"trace_id\":\"t\",\"span_id\":\"s\",\"name\":\"{name}\",\"start_ms\":1,\"duration_us\":1,\"outcome\":\"ok\"}}\n"
        )
    };
    std::fs::write(dir.path().join("trace.2026-12-30.jsonl"), line("old"))?;
    let newer = format!(
        "{}not json\n{}{}",
        line("first"),
        line("second"),
        &line("cut")[..30]
    );
    std::fs::write(dir.path().join("trace.2026-12-31.jsonl"), newer)?;
    std::fs::write(dir.path().join("otd.2026-12-31.log"), line("a log"))?;
    let names: Vec<String> = read_spans(dir.path()).map(|span| span.name).collect();
    assert_eq!(names, ["second", "first", "old"]);
    Ok(())
}
