//! The scanner over the sanitized fixtures in `fixtures/usage/`, copied to a temp folder so each
//! test can grow, tear and rewrite them.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_store::Store;
use ot_store::domain::{SkillEvent, UnixMillis, UsageConsentKind, UsageEntry, UsageWindow};
use ot_usage::{
    ClaudeReader, CodexReader, FileContext, Pricing, ScanReport, TranscriptReader, UsageScanner,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

struct Rig {
    dir: tempfile::TempDir,
    store: Store,
    scanner: UsageScanner,
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

impl Rig {
    async fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/usage");
        copy_tree(&fixtures, &dir.path().join("t"))?;
        let store = Store::open(&dir.path().join("otd.db")).await?;
        for agent in ["claude", "codex"] {
            allow_history(&store, agent, true).await?;
        }
        let scanner = UsageScanner::new(
            store.clone(),
            vec![
                Arc::new(ClaudeReader::new(vec![dir.path().join("t/claude")])),
                Arc::new(CodexReader::new(vec![dir.path().join("t/codex")])),
            ],
        );
        Ok(Self {
            dir,
            store,
            scanner,
        })
    }

    async fn scan(&self) -> anyhow::Result<ScanReport> {
        Ok(self.scanner.scan(&CancellationToken::new()).await?)
    }

    /// Make the store look as it does after a release that prices a new model: `calls` (a SQL
    /// condition) stored without a cost or billing details, as before those were kept, and checked
    /// against an older price table.
    async fn forget_prices(&self, calls: &str) -> anyhow::Result<()> {
        let sql = format!(
            "UPDATE usage_entries SET billing_recorded = 0, cache_write_5m = NULL,
                 cache_write_1h = NULL, speed = NULL, service_tier = NULL, inference_geo = NULL
             WHERE {calls}"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(self.store.pool())
            .await?;
        self.forget_costs(calls).await
    }

    /// [`Self::forget_prices`] for calls stored with their billing details, which they keep.
    async fn forget_costs(&self, calls: &str) -> anyhow::Result<()> {
        let sql =
            format!("UPDATE usage_entries SET cost_usd = NULL, cost_estimated = 0 WHERE {calls}");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(self.store.pool())
            .await?;
        self.store
            .set_usage_pricing_fingerprint("older", UnixMillis(0))
            .await?;
        Ok(())
    }

    /// Every stored call as (message id, cost, estimated), in the order stored.
    async fn costs(&self) -> anyhow::Result<Vec<(String, Option<f64>, bool)>> {
        Ok(sqlx::query_as(
            "SELECT message_id, cost_usd, cost_estimated FROM usage_entries ORDER BY id",
        )
        .fetch_all(self.store.pool())
        .await?)
    }

    /// The calls whose cost is marked approximate, in the order stored.
    async fn approximate(&self) -> anyhow::Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT message_id FROM usage_entries WHERE cost_approximate = 1 ORDER BY id",
        )
        .fetch_all(self.store.pool())
        .await?)
    }

    /// Scan the Claude transcripts, `meets` happening to the one called `name` between the walk
    /// and its reading.
    async fn scan_meeting(&self, name: &'static str, meets: Meets) -> anyhow::Result<ScanReport> {
        let reader = Interferes {
            inner: ClaudeReader::new(vec![self.dir.path().join("t/claude")]),
            name,
            meets,
        };
        let scanner = UsageScanner::new(self.store.clone(), vec![Arc::new(reader)]);
        Ok(scanner.scan(&CancellationToken::new()).await?)
    }

    /// The billing details recorded for a call.
    async fn details(&self, message_id: &str) -> anyhow::Result<Details> {
        Ok(sqlx::query_as(
            "SELECT billing_recorded, cache_write_5m, cache_write_1h, speed, service_tier,
                 inference_geo
             FROM usage_entries WHERE message_id = ?1",
        )
        .bind(message_id)
        .fetch_one(self.store.pool())
        .await?)
    }

    /// The cost of one call.
    async fn cost(&self, message_id: &str) -> anyhow::Result<Option<f64>> {
        Ok(
            sqlx::query_scalar("SELECT cost_usd FROM usage_entries WHERE message_id = ?1")
                .bind(message_id)
                .fetch_one(self.store.pool())
                .await?,
        )
    }

    /// Write a Claude transcript of `lines` beside the fixtures.
    fn write_claude(&self, name: &str, lines: &[String]) -> anyhow::Result<PathBuf> {
        let path = self.dir.path().join("t/claude/project-a").join(name);
        std::fs::write(&path, lines.join("\n") + "\n")?;
        Ok(path)
    }

    fn delete_transcripts(&self) -> anyhow::Result<()> {
        Ok(std::fs::remove_dir_all(self.dir.path().join("t"))?)
    }

    fn codex_file(&self) -> PathBuf {
        self.dir.path().join(
            "t/codex/2026/11/30/rollout-2026-11-30T12-00-00-33333333-3333-4333-8333-333333333333.jsonl",
        )
    }

    async fn calls(&self) -> anyhow::Result<u64> {
        let window = UsageWindow {
            start: UnixMillis(0),
            end: UnixMillis(i64::MAX),
            provider: None,
            bucket_edges: Vec::new(),
        };
        Ok(self.store.usage_aggregate(&window).await?.totals.calls)
    }
}

/// Answer whether `agent`'s history may be read.
async fn allow_history(store: &Store, agent: &str, allowed: bool) -> anyhow::Result<()> {
    let kind = UsageConsentKind::History;
    store
        .set_usage_consent(agent, kind, allowed, UnixMillis(1))
        .await?;
    Ok(())
}

/// The marker, the 5m and 1h cache writes, the speed, the service tier and the geography.
type Details = (
    bool,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// A Claude line for a call of session `s`: 1M input tokens and 3,000 cache writes, 1,000 of them
/// for 5 minutes, with `extra` usage fields.
fn claude_line(id: &str, extra: &str) -> String {
    format!(
        r#"{{"type":"assistant","sessionId":"s","requestId":"r","timestamp":"2026-11-30T12:00:00.000Z","message":{{"id":"{id}","model":"claude-opus-5-6","usage":{{"input_tokens":1000000,"output_tokens":0,"cache_creation_input_tokens":3000,"cache_creation":{{"ephemeral_5m_input_tokens":1000,"ephemeral_1h_input_tokens":2000}},{extra}}}}}}}"#
    )
}

/// What [`claude_line`] costs: $4/M in, $5/M and $8/M cache writes.
const CLAUDE_LINE_USD: f64 = 4.0 + 0.005 + 0.016;

fn close(cost: Option<f64>, usd: f64) -> bool {
    cost.is_some_and(|cost| (cost - usd).abs() < 1e-9)
}

fn append(path: &Path, text: &str) -> anyhow::Result<()> {
    let mut file = OpenOptions::new().append(true).open(path)?;
    file.write_all(text.as_bytes())?;
    Ok(())
}

const CODEX_RECORD: &str = r#"{"timestamp":"2026-11-30T12:02:00.000Z","type":"token_usage_record","payload":{"usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":5,"total_tokens":105},"thread_token_usage":{"total_tokens":29205}}}"#;

#[tokio::test]
async fn a_second_scan_of_unchanged_files_inserts_nothing() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let first = rig.scan().await?;
    assert_eq!(first.files_read, 3);
    // Claude: msg_a1 once (streamed twice, then repeated by the resumed session), msg_a2, msg_b1.
    // Codex: two calls, the first also seen as a token_count event.
    assert_eq!(first.entries_added, 5);
    assert_eq!(rig.calls().await?, 5);

    let second = rig.scan().await?;
    assert_eq!(second, ScanReport::default());
    assert_eq!(rig.calls().await?, 5);
    Ok(())
}

#[tokio::test]
async fn a_stopped_scanner_reads_nothing_and_the_next_scan_catches_up() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let stop = CancellationToken::new();
    stop.cancel();
    let stopped = rig.scanner.clone().stop_on(stop);
    let report = stopped.scan(&CancellationToken::new()).await?;
    assert_eq!(report, ScanReport::default());
    assert_eq!(rig.calls().await?, 0);
    assert_eq!(rig.scan().await?.entries_added, 5);
    Ok(())
}

#[tokio::test]
async fn a_grown_file_is_read_from_its_cursor_and_a_torn_line_waits() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;

    // A complete line and the first half of another.
    append(&rig.codex_file(), &format!("{CODEX_RECORD}\n"))?;
    let other = CODEX_RECORD.replace("29205", "29310");
    let (other_head, other_tail) = other.split_at(40);
    append(&rig.codex_file(), other_head)?;
    let report = rig.scan().await?;
    assert_eq!((report.files_read, report.entries_added), (1, 1));

    // The rest of the torn line arrives; the model named before the cursor is still known.
    append(&rig.codex_file(), &format!("{other_tail}\n"))?;
    let report = rig.scan().await?;
    assert_eq!(report.entries_added, 1);
    let codex = rig
        .store
        .usage_aggregate(&UsageWindow {
            start: UnixMillis(0),
            end: UnixMillis(i64::MAX),
            provider: Some("codex".to_owned()),
            bucket_edges: Vec::new(),
        })
        .await?;
    assert_eq!(codex.totals.calls, 4);
    assert_eq!(
        codex
            .models
            .iter()
            .map(|m| m.key.as_str())
            .collect::<Vec<_>>(),
        ["gpt-fixture"]
    );
    Ok(())
}

#[tokio::test]
async fn a_long_catch_up_stores_every_chunk_and_moves_the_cursor() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    let before = rig.calls().await?;

    // More calls than one insert chunk holds, so they land over several transactions.
    let lines: String = (40_000..41_234)
        .map(|n| format!("{}\n", CODEX_RECORD.replace("29205", &n.to_string())))
        .collect();
    append(&rig.codex_file(), &lines)?;
    let report = rig.scan().await?;
    assert_eq!((report.files_read, report.entries_added), (1, 1_234));
    assert_eq!(rig.calls().await?, before + 1_234);

    // The cursor moved with the last chunk: nothing is read again.
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn a_rewritten_file_is_read_again_without_double_counting() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    let resumed = rig
        .dir
        .path()
        .join("t/claude/project-a/22222222-2222-4222-8222-222222222222.jsonl");
    let text = std::fs::read_to_string(&resumed)?;
    let first_line = text.lines().next().unwrap_or_default();
    std::fs::write(&resumed, format!("{first_line}\n"))?;
    let report = rig.scan().await?;
    assert_eq!(report.files_read, 1);
    assert_eq!(report.entries_added, 0);
    assert_eq!(rig.calls().await?, 5);
    Ok(())
}

#[tokio::test]
async fn only_usage_fields_are_stored() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    let stored: Vec<String> = sqlx::query_scalar(
        "SELECT provider || ' ' || session_id || ' ' || message_id || ' ' || model
         FROM usage_entries ORDER BY id",
    )
    .fetch_all(rig.store.pool())
    .await?;
    assert_eq!(stored.len(), 5);
    for row in &stored {
        assert!(!row.contains("redacted"), "{row}");
    }
    let contexts: Vec<String> = sqlx::query_scalar("SELECT context FROM usage_scan_cursors")
        .fetch_all(rig.store.pool())
        .await?;
    for context in &contexts {
        assert!(!context.contains("redacted"), "{context}");
    }

    let summary = rig
        .store
        .usage_aggregate(&UsageWindow {
            start: UnixMillis(0),
            end: UnixMillis(i64::MAX),
            provider: Some("claude".to_owned()),
            bucket_edges: Vec::new(),
        })
        .await?;
    assert_eq!(summary.totals.calls, 3);
    assert_eq!(summary.totals.sessions, 2);
    // Every Claude call here is on a priced model; msg_b1 has no cache writes to split.
    assert_eq!(summary.totals.unpriced_calls, 0);
    assert!(summary.totals.has_estimated_cost);
    Ok(())
}

#[tokio::test]
async fn a_changed_price_table_prices_stored_calls_from_unchanged_files() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    let before = rig.costs().await?;
    rig.forget_prices("provider = 'claude'").await?;
    assert_ne!(rig.costs().await?, before);

    let report = rig.scan().await?;
    assert_eq!((report.files_read, report.entries_added), (0, 0));
    assert_eq!(report.entries_priced, 3);
    assert_eq!(rig.costs().await?, before);

    // Checked against this table now: nothing is read again.
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn repricing_never_changes_a_cost_already_stored() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    rig.forget_prices("provider = 'claude'").await?;
    // One call keeps a cost the CLI reported, another an estimate from older prices. No transcript
    // is left, so the third is estimated.
    let ids: Vec<String> = rig.costs().await?.into_iter().map(|row| row.0).collect();
    let claude: Vec<&String> = ids.iter().filter(|id| id.starts_with("msg_")).collect();
    for (id, cost, estimated) in [(claude[0], 123.0, false), (claude[1], 456.0, true)] {
        sqlx::query(
            "UPDATE usage_entries SET cost_usd = ?1, cost_estimated = ?2 WHERE message_id = ?3",
        )
        .bind(cost)
        .bind(estimated)
        .bind(id)
        .execute(rig.store.pool())
        .await?;
    }
    rig.delete_transcripts()?;
    assert_eq!(rig.scan().await?.entries_priced, 1);
    assert_eq!(rig.approximate().await?, [claude[2].clone()]);
    let costs = rig.costs().await?;
    assert!(costs.contains(&(claude[0].clone(), Some(123.0), false)));
    assert!(costs.contains(&(claude[1].clone(), Some(456.0), true)));
    Ok(())
}

#[tokio::test]
async fn a_call_whose_transcript_is_gone_is_estimated_once() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    rig.forget_prices("provider = 'claude'").await?;
    sqlx::query("UPDATE usage_entries SET message_id = 'gone' WHERE message_id LIKE 'msg_b1%'")
        .execute(rig.store.pool())
        .await?;
    let report = rig.scan().await?;
    assert_eq!((report.files_reread, report.entries_priced), (2, 3));
    assert_eq!(report.entries_approximated, 1);
    // Only the call that is gone is approximate; the two read from transcripts are not.
    assert_eq!(rig.approximate().await?, ["gone"]);
    assert!(
        rig.costs()
            .await?
            .iter()
            .all(
                |(id, cost, estimated)| !(id == "gone" || id.starts_with("msg_"))
                    || (cost.is_some() && *estimated)
            )
    );
    assert_eq!(
        rig.store.usage_pricing_fingerprint().await?,
        Some(Pricing::standard_fingerprint())
    );
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn a_claude_call_without_details_or_transcripts_pays_the_1h_cache_write_rate()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.write_claude("old.jsonl", &[claude_line("old", r#""speed":"standard""#)])?;
    rig.scan().await?;
    rig.forget_prices("message_id = 'old:r'").await?;
    rig.delete_transcripts()?;

    let report = rig.scan().await?;
    assert_eq!((report.files_reread, report.entries_priced), (0, 1));
    assert_eq!(report.entries_approximated, 1);
    // All 3,000 cache writes at $8/M.
    assert!(close(rig.cost("old:r").await?, 4.0 + 0.024));
    assert!(
        rig.costs()
            .await?
            .iter()
            .any(|(id, _, estimated)| id == "old:r" && *estimated)
    );
    assert_eq!(rig.approximate().await?, ["old:r"]);
    // The details were assumed, so none are recorded.
    assert_eq!(
        rig.details("old:r").await?,
        (false, None, None, None, None, None)
    );
    Ok(())
}

#[tokio::test]
async fn a_codex_call_without_details_or_transcripts_pays_the_short_cache_write_rate()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    // The first call becomes one of a priced model; the other keeps a model with no price.
    sqlx::query(
        "UPDATE usage_entries SET model = 'gpt-5.6-luna', input = 0, output = 0, cache_read = 0,
             cache_write = 200000 WHERE message_id LIKE '%:14060'",
    )
    .execute(rig.store.pool())
    .await?;
    rig.forget_prices("provider = 'codex'").await?;
    rig.delete_transcripts()?;

    let report = rig.scan().await?;
    assert_eq!((report.entries_priced, report.entries_approximated), (1, 1));
    // $0.25/M for the short write; the long one is $0.50/M.
    let luna = "33333333-3333-4333-8333-333333333333:14060";
    assert!(close(rig.cost(luna).await?, 0.05));
    assert_eq!(rig.approximate().await?, [luna]);
    let unpriced = "33333333-3333-4333-8333-333333333333:29100";
    assert_eq!(rig.cost(unpriced).await?, None);
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn an_unreadable_transcript_is_not_a_missing_one() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let path = rig.write_claude("zz.jsonl", &[claude_line("held", r#""speed":"fast""#)])?;
    let text = std::fs::read(&path)?;
    rig.scan().await?;
    rig.forget_prices("provider = 'claude'").await?;
    sqlx::query("UPDATE usage_entries SET message_id = 'gone' WHERE message_id LIKE 'msg_b1%'")
        .execute(rig.store.pool())
        .await?;

    // The file opens and then fails to read. The calls in the others are still priced.
    let report = rig.scan_meeting("zz.jsonl", Meets::ReadError).await?;
    assert_eq!((report.files_reread, report.entries_priced), (2, 2));
    assert_eq!(report.entries_approximated, 0);
    for id in ["held:r", "gone"] {
        assert_eq!(rig.cost(id).await?, None, "{id}");
    }
    assert_eq!(
        rig.store.usage_pricing_fingerprint().await?.as_deref(),
        Some("older")
    );

    // Readable again: the next scan finds the fast call in it, and only the other is estimated.
    std::fs::remove_dir(&path)?;
    std::fs::write(&path, text)?;
    assert_eq!(rig.scan().await?.entries_approximated, 1);
    assert_eq!(rig.cost("held:r").await?, None);
    assert_eq!(rig.approximate().await?, ["gone"]);
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn an_unreadable_folder_estimates_nothing() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    rig.forget_prices("provider = 'claude'").await?;
    // Listing a file fails, and not because it is missing.
    let root = rig.dir.path().join("t/claude");
    std::fs::remove_dir_all(&root)?;
    std::fs::write(&root, "")?;
    assert_eq!(rig.scan().await?, ScanReport::default());
    assert_eq!(
        rig.store.usage_pricing_fingerprint().await?.as_deref(),
        Some("older")
    );

    std::fs::remove_file(&root)?;
    assert_eq!(rig.scan().await?.entries_approximated, 3);
    Ok(())
}

#[tokio::test]
async fn a_transcript_deleted_during_the_pass_counts_as_missing() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.write_claude("zz.jsonl", &[claude_line("held", r#""speed":"standard""#)])?;
    rig.scan().await?;
    rig.forget_prices("provider = 'claude'").await?;
    let report = rig.scan_meeting("zz.jsonl", Meets::Deletion).await?;
    assert_eq!((report.files_reread, report.entries_priced), (2, 4));
    assert_eq!(rig.approximate().await?, ["held:r"]);
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn a_scan_stores_each_calls_billing_details() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let extra = r#""speed":"standard","service_tier":"standard","inference_geo":"us""#;
    rig.write_claude("new.jsonl", &[claude_line("new", extra)])?;
    let record = CODEX_RECORD.replace(
        r#""output_tokens":5"#,
        r#""cache_write_input_tokens":40,"output_tokens":5"#,
    );
    append(&rig.codex_file(), &format!("{record}\n"))?;
    rig.scan().await?;

    let text = |value: &str| Some(value.to_owned());
    assert_eq!(
        rig.details("new:r").await?,
        (
            true,
            Some(1000),
            Some(2000),
            text("standard"),
            text("standard"),
            text("us")
        )
    );
    let codex: String =
        sqlx::query_scalar("SELECT message_id FROM usage_entries WHERE message_id LIKE '%:29205'")
            .fetch_one(rig.store.pool())
            .await?;
    assert_eq!(
        rig.details(&codex).await?,
        (true, Some(40), Some(0), None, None, None)
    );
    Ok(())
}

#[tokio::test]
async fn stored_details_price_a_call_without_its_transcript() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let us = r#""inference_geo":"us""#;
    rig.write_claude(
        "geo.jsonl",
        &[claude_line("us", us), claude_line("all", r#""speed":null"#)],
    )?;
    rig.scan().await?;
    let before = rig.costs().await?;
    rig.forget_costs("provider = 'claude'").await?;
    rig.delete_transcripts()?;

    let report = rig.scan().await?;
    assert_eq!((report.files_reread, report.entries_priced), (0, 5));
    // Exactly the costs the transcripts gave.
    assert_eq!(rig.costs().await?, before);
    assert!(rig.approximate().await?.is_empty());
    assert!(close(rig.cost("all:r").await?, CLAUDE_LINE_USD));
    assert!(close(rig.cost("us:r").await?, CLAUDE_LINE_USD * 1.1));
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn repricing_from_a_transcript_saves_the_details() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.write_claude("old.jsonl", &[claude_line("old", r#""speed":"standard""#)])?;
    rig.scan().await?;
    let (cost, details) = (rig.cost("old:r").await?, rig.details("old:r").await?);
    rig.forget_prices("session_id = 's'").await?;
    assert!(!rig.details("old:r").await?.0);

    let report = rig.scan().await?;
    assert_eq!(report.entries_priced, 1);
    assert!(report.files_reread > 0);
    assert_eq!(rig.cost("old:r").await?, cost);
    assert_eq!(rig.details("old:r").await?, details);
    Ok(())
}

#[tokio::test]
async fn a_fast_call_stays_unpriced_once_its_transcript_is_gone() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.write_claude("fast.jsonl", &[claude_line("fast", r#""speed":"fast""#)])?;
    rig.scan().await?;
    rig.forget_prices("session_id = 's'").await?;

    // From the transcript, which says why; that is kept.
    assert_eq!(rig.scan().await?.entries_priced, 0);
    assert_eq!(rig.cost("fast:r").await?, None);
    let details = rig.details("fast:r").await?;
    assert_eq!((details.0, details.3.as_deref()), (true, Some("fast")));

    // From what was kept, after the next price change.
    rig.forget_costs("session_id = 's'").await?;
    rig.delete_transcripts()?;
    assert_eq!(rig.scan().await?, ScanReport::default());
    assert_eq!(rig.cost("fast:r").await?, None);
    Ok(())
}

#[tokio::test]
async fn the_best_reading_of_a_call_wins_across_lines_and_files() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let fast = r#""speed":"fast""#;
    let standard = r#""speed":"standard""#;
    let grown = |id: &str| {
        claude_line(id, standard).replace(r#""output_tokens":0"#, r#""output_tokens":9"#)
    };
    // Files are read in name order.
    rig.write_claude(
        "x1.jsonl",
        &[
            claude_line("files", fast),
            claude_line("lines", fast),
            claude_line("lines", standard),
            claude_line("tokens", standard),
        ],
    )?;
    rig.scan().await?;
    rig.write_claude(
        "x1.jsonl",
        &[
            claude_line("files", fast),
            claude_line("lines", fast),
            claude_line("lines", standard),
            grown("tokens"),
        ],
    )?;
    rig.write_claude("x2.jsonl", &[claude_line("files", standard)])?;
    rig.forget_prices("session_id = 's'").await?;

    assert_eq!(rig.scan().await?.entries_priced, 2);
    for id in ["files:r", "lines:r"] {
        assert!(rig.cost(id).await?.is_some(), "{id}");
        assert_eq!(rig.details(id).await?.3.as_deref(), Some("standard"));
    }
    // Only found with other tokens: no cost, not even an approximate one, and nothing saved.
    assert_eq!(rig.cost("tokens:r").await?, None);
    assert_eq!(
        rig.details("tokens:r").await?,
        (false, None, None, None, None, None)
    );
    Ok(())
}

/// What happens to a transcript in [`Rig::scan_meeting`].
#[derive(Clone, Copy, Debug)]
enum Meets {
    /// A folder takes its place: it is there, and reading it fails.
    ReadError,
    Deletion,
}

/// Claude's reader, changing the transcript called `name` just before it is opened.
#[derive(Debug)]
struct Interferes {
    inner: ClaudeReader,
    name: &'static str,
    meets: Meets,
}

impl TranscriptReader for Interferes {
    fn provider(&self) -> &'static str {
        self.inner.provider()
    }
    fn roots(&self) -> &[PathBuf] {
        self.inner.roots()
    }
    fn start(&self, path: &Path) -> FileContext {
        if path.ends_with(self.name) {
            assert!(std::fs::remove_file(path).is_ok());
            if matches!(self.meets, Meets::ReadError) {
                assert!(std::fs::create_dir(path).is_ok());
            }
        }
        self.inner.start(path)
    }
    fn read_line(&self, context: &mut FileContext, line: &Value) -> Vec<UsageEntry> {
        self.inner.read_line(context, line)
    }
    fn read_skills(&self, context: &mut FileContext, line: &Value) -> Vec<SkillEvent> {
        self.inner.read_skills(context, line)
    }
}

/// Claude's reader, stopping the scan as soon as it has read a line.
#[derive(Debug)]
struct StopsScan {
    inner: ClaudeReader,
    stop: CancellationToken,
}

impl TranscriptReader for StopsScan {
    fn provider(&self) -> &'static str {
        self.inner.provider()
    }
    fn roots(&self) -> &[PathBuf] {
        self.inner.roots()
    }
    fn start(&self, path: &Path) -> FileContext {
        self.inner.start(path)
    }
    fn read_line(&self, context: &mut FileContext, line: &Value) -> Vec<UsageEntry> {
        self.stop.cancel();
        self.inner.read_line(context, line)
    }
    fn read_skills(&self, context: &mut FileContext, line: &Value) -> Vec<SkillEvent> {
        self.inner.read_skills(context, line)
    }
}

#[tokio::test]
async fn a_stopped_repricing_keeps_its_work_and_runs_again() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    rig.forget_prices("provider = 'claude'").await?;
    let stop = CancellationToken::new();
    let reader = StopsScan {
        inner: ClaudeReader::new(vec![rig.dir.path().join("t/claude")]),
        stop: stop.clone(),
    };
    // No transcript changed, so the first line read is the repricing's: it stops after one file.
    let stopping = UsageScanner::new(rig.store.clone(), vec![Arc::new(reader)]);
    let report = stopping.scan(&stop).await?;
    assert_eq!((report.files_reread, report.entries_priced), (1, 2));
    // The call not found yet may be in the file not read.
    assert_eq!(report.entries_approximated, 0);
    assert_eq!(
        rig.store.usage_pricing_fingerprint().await?.as_deref(),
        Some("older")
    );
    // The next scan prices the call in the other file, from it.
    assert_eq!(rig.scan().await?.entries_priced, 1);
    assert!(rig.approximate().await?.is_empty());
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn a_call_at_another_speed_or_with_other_tokens_stays_unpriced() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let line = |id: &str, speed: &str, output: u32| {
        format!(
            r#"{{"type":"assistant","sessionId":"s","requestId":"r","timestamp":"2026-11-30T12:00:00.000Z","message":{{"id":"{id}","model":"claude-opus-5-6","usage":{{"input_tokens":1000000,"output_tokens":{output},"speed":"{speed}"}}}}}}"#
        ) + "\n"
    };
    let file = rig.dir.path().join("t/claude/project-a/speeds.jsonl");
    std::fs::write(
        &file,
        line("fast", "fast", 0) + &line("grew", "standard", 0) + &line("plain", "standard", 0),
    )?;
    rig.scan().await?;
    rig.forget_prices("session_id = 's'").await?;
    sqlx::query("UPDATE usage_entries SET output = 7 WHERE message_id = 'grew:r'")
        .execute(rig.store.pool())
        .await?;
    assert_eq!(rig.scan().await?.entries_priced, 1);
    let costs = rig.costs().await?;
    assert!(costs.contains(&("fast:r".to_owned(), None, false)));
    assert!(costs.contains(&("grew:r".to_owned(), None, false)));
    assert!(costs.contains(&("plain:r".to_owned(), Some(4.0), true)));
    Ok(())
}

/// Claude's provider, failing the test if its transcripts are so much as looked for.
#[derive(Debug)]
struct MustNotRead;

impl TranscriptReader for MustNotRead {
    fn provider(&self) -> &'static str {
        "claude"
    }
    fn roots(&self) -> &[PathBuf] {
        unreachable!("looked for the transcripts of an agent nobody allowed")
    }
    fn start(&self, path: &Path) -> FileContext {
        unreachable!("opened {}", path.display())
    }
    fn read_line(&self, _: &mut FileContext, _: &Value) -> Vec<UsageEntry> {
        unreachable!("read a line")
    }
    fn read_skills(&self, _: &mut FileContext, _: &Value) -> Vec<SkillEvent> {
        unreachable!("read a line")
    }
}

#[tokio::test]
async fn nothing_is_opened_before_history_is_allowed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let scanner = UsageScanner::new(store.clone(), vec![Arc::new(MustNotRead)]);
    let scan = async || scanner.scan(&CancellationToken::new()).await;
    assert_eq!(scan().await?, ScanReport::default());

    // Limits are another question, and a refusal is no answer to build on either.
    store
        .set_usage_consent("claude", UsageConsentKind::Limits, true, UnixMillis(1))
        .await?;
    assert_eq!(scan().await?, ScanReport::default());
    allow_history(&store, "claude", false).await?;
    assert_eq!(scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn refused_history_is_kept_and_allowing_it_again_catches_up() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    let before = rig.costs().await?;

    allow_history(&rig.store, "codex", false).await?;
    append(&rig.codex_file(), &format!("{CODEX_RECORD}\n"))?;
    rig.write_claude(
        "more.jsonl",
        &[claude_line("more", r#""speed":"standard""#)],
    )?;
    let report = rig.scan().await?;
    assert_eq!((report.files_read, report.entries_added), (1, 1));
    assert!(rig.costs().await?.starts_with(&before));

    allow_history(&rig.store, "codex", true).await?;
    let report = rig.scan().await?;
    assert_eq!((report.files_read, report.entries_added), (1, 1));
    assert_eq!(rig.calls().await?, 7);
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
}

#[tokio::test]
async fn a_refused_agents_calls_are_priced_from_transcripts_once_allowed_again()
-> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.write_claude(
        "more.jsonl",
        &[claude_line("more", r#""speed":"standard""#)],
    )?;
    rig.scan().await?;
    rig.forget_prices("message_id = 'more:r'").await?;
    allow_history(&rig.store, "claude", false).await?;

    // Neither read again nor taken for a call whose transcript is gone.
    assert_eq!(rig.scan().await?, ScanReport::default());
    assert_eq!(rig.cost("more:r").await?, None);

    allow_history(&rig.store, "claude", true).await?;
    assert_eq!(rig.scan().await?.entries_priced, 1);
    assert!(close(rig.cost("more:r").await?, CLAUDE_LINE_USD));
    assert!(rig.approximate().await?.is_empty());
    Ok(())
}
