//! Codex: `~/.codex/sessions/**/*.jsonl` (`rollout-<time>-<session id>.jsonl`). The model is named
//! on a `turn_context` line before the turn's usage. Newer CLIs write a `token_usage_record` per
//! response; every version writes `event_msg` / `token_count` events with the last call's usage and
//! the thread's running total. Both forms of one call get the same key, the session and the running
//! total after it, so neither a repeated event nor a file with both forms counts a call twice. Once
//! a file has records, its `token_count` events are ignored.
//!
//! Codex reports input including cached input (`cached_input_tokens` is part of `input_tokens`), so
//! uncached input is the difference.

use std::path::{Path, PathBuf};

use ot_store::domain::UsageEntry;
use serde_json::Value;

use crate::pricing::{CallTokens, Pricing};
use crate::reader::{FileContext, TranscriptReader, count, file_stem, parse_timestamp};

/// The provider id.
pub const CODEX: &str = "codex";

/// The length of a UUID, the tail of a rollout file's name.
const UUID_LEN: usize = 36;

/// Reads Codex session transcripts.
#[derive(Debug)]
pub struct CodexReader {
    roots: Vec<PathBuf>,
}

impl CodexReader {
    #[must_use]
    pub const fn new(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }

    /// `$CODEX_HOME/sessions`, else `~/.codex/sessions`.
    #[must_use]
    pub fn default_roots() -> Vec<PathBuf> {
        if let Some(dir) = std::env::var_os("CODEX_HOME") {
            return vec![PathBuf::from(dir).join("sessions")];
        }
        std::env::var_os("HOME")
            .map(|home| vec![PathBuf::from(home).join(".codex").join("sessions")])
            .unwrap_or_default()
    }
}

/// One call's usage and the running total after it.
fn entry(
    context: &FileContext,
    at: Option<&Value>,
    usage: Option<&Value>,
    running_total: u64,
) -> Option<UsageEntry> {
    let usage = usage?;
    let at = parse_timestamp(at)?;
    let cached = count(usage.get("cached_input_tokens"));
    let input = count(usage.get("input_tokens")).saturating_sub(cached);
    let output = count(usage.get("output_tokens"));
    let cache_write = count(usage.get("cache_write_input_tokens"));
    if input == 0 && output == 0 && cached == 0 && cache_write == 0 {
        return None;
    }
    let session = context.session_id.clone().unwrap_or_default();
    let model = context
        .model
        .clone()
        .unwrap_or_else(|| "unknown".to_owned());
    let tokens = CallTokens {
        input,
        output,
        cache_read: cached,
        cache_write_5m: cache_write,
        cache_write_1h: 0,
    };
    let cost_usd = Pricing::standard().estimate(CODEX, &model, &tokens);
    Some(UsageEntry {
        provider: CODEX.to_owned(),
        message_id: format!("{session}:{running_total}"),
        session_id: session,
        model,
        at,
        input,
        output,
        cache_read: cached,
        cache_write,
        reasoning: count(usage.get("reasoning_output_tokens")),
        cost_usd,
        cost_estimated: cost_usd.is_some(),
    })
}

impl TranscriptReader for CodexReader {
    fn provider(&self) -> &'static str {
        CODEX
    }

    fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    fn start(&self, path: &Path) -> FileContext {
        // `rollout-2026-12-01T03-29-45-<uuid>`: the session id is the last 36 characters.
        let session = file_stem(path).map(|stem| {
            let tail = stem.len().saturating_sub(UUID_LEN);
            stem.get(tail..).unwrap_or(&stem).to_owned()
        });
        FileContext {
            session_id: session,
            ..FileContext::default()
        }
    }

    fn read_line(&self, context: &mut FileContext, line: &Value) -> Vec<UsageEntry> {
        let payload = line.get("payload");
        let field = |name: &str| payload.and_then(|payload| payload.get(name));
        let kind = line.get("type").and_then(Value::as_str);
        match kind {
            Some("session_meta") => {
                if let Some(id) = field("id").and_then(Value::as_str) {
                    context.session_id = Some(id.to_owned());
                }
                Vec::new()
            }
            Some("turn_context") => {
                if let Some(model) = field("model").and_then(Value::as_str) {
                    context.model = Some(model.to_owned());
                }
                Vec::new()
            }
            Some("token_usage_record") => {
                context.records = true;
                let running =
                    field("thread_token_usage").map(|total| count(total.get("total_tokens")));
                running
                    .and_then(|running| {
                        entry(context, line.get("timestamp"), field("usage"), running)
                    })
                    .into_iter()
                    .collect()
            }
            Some("event_msg") if !context.records => {
                if field("type").and_then(Value::as_str) != Some("token_count") {
                    return Vec::new();
                }
                let Some(info) = field("info").filter(|info| info.is_object()) else {
                    return Vec::new();
                };
                let running = count(
                    info.get("total_token_usage")
                        .and_then(|total| total.get("total_tokens")),
                );
                entry(
                    context,
                    line.get("timestamp"),
                    info.get("last_token_usage"),
                    running,
                )
                .into_iter()
                .collect()
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SESSION: &str = "01a2315e-2ce2-7b71-87ff-6d6a5474e9a8";

    fn reader_and_context() -> (CodexReader, FileContext) {
        let reader = CodexReader::new(Vec::new());
        let path = format!("/s/2026/12/01/rollout-2026-12-01T03-29-45-{SESSION}.jsonl");
        let context = reader.start(Path::new(&path));
        (reader, context)
    }

    fn usage(input: u64, cached: u64, output: u64, total: u64) -> Value {
        json!({
            "input_tokens": input, "cached_input_tokens": cached, "cache_write_input_tokens": 0,
            "output_tokens": output, "reasoning_output_tokens": 3, "total_tokens": total,
        })
    }

    fn token_count(last: &Value, running: u64) -> Value {
        json!({
            "timestamp": "2026-12-01T11:29:50.000Z", "type": "event_msg",
            "payload": { "type": "token_count", "info": {
                "last_token_usage": last, "total_token_usage": { "total_tokens": running },
            }},
        })
    }

    #[test]
    fn the_session_comes_from_the_file_name() {
        let (_, context) = reader_and_context();
        assert_eq!(context.session_id.as_deref(), Some(SESSION));
    }

    #[test]
    fn token_counts_take_the_model_from_the_turn_context() {
        let (reader, mut context) = reader_and_context();
        let turn = json!({ "type": "turn_context", "payload": { "model": "gpt-test" } });
        assert!(reader.read_line(&mut context, &turn).is_empty());
        let entries = reader.read_line(
            &mut context,
            &token_count(&usage(1000, 600, 50, 1050), 1050),
        );
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.model, "gpt-test");
        assert_eq!(
            (entry.input, entry.cache_read, entry.output),
            (400, 600, 50)
        );
        assert_eq!(entry.reasoning, 3);
        assert_eq!(entry.message_id, format!("{SESSION}:1050"));
        assert_eq!(entry.cost_usd, None, "no Codex model is priced yet");

        // A rate-limit-only event has no info.
        let empty =
            json!({ "type": "event_msg", "payload": { "type": "token_count", "info": null } });
        assert!(reader.read_line(&mut context, &empty).is_empty());
    }

    #[test]
    fn a_record_and_its_token_count_are_one_call() {
        let (reader, mut context) = reader_and_context();
        let record = json!({
            "timestamp": "2026-12-01T11:29:49.350Z", "type": "token_usage_record",
            "payload": {
                "response_id": "resp_1", "usage": usage(100, 0, 10, 110),
                "thread_token_usage": { "total_tokens": 110 },
            },
        });
        let from_record = reader.read_line(&mut context, &record);
        assert_eq!(from_record.len(), 1);
        assert!(context.records);
        // The matching event is skipped once the file has records…
        let from_event = reader.read_line(&mut context, &token_count(&usage(100, 0, 10, 110), 110));
        assert!(from_event.is_empty());
        // …and, read alone, gets the same key, so the store dedupes it anyway.
        let (reader, mut fresh) = reader_and_context();
        let alone = reader.read_line(&mut fresh, &token_count(&usage(100, 0, 10, 110), 110));
        assert_eq!(alone[0].message_id, from_record[0].message_id);
    }
}
