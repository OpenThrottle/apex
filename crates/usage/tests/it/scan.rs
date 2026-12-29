//! The scanner over the sanitized fixtures in `fixtures/usage/`, copied to a temp folder so each
//! test can grow, tear and rewrite them.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_store::Store;
use ot_store::domain::{SkillEvent, UnixMillis, UsageEntry, UsageWindow};
use ot_usage::{
    ClaudeReader, CodexReader, FileContext, ScanReport, TranscriptReader, UsageScanner,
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
    /// condition) stored without a cost, checked against an older price table.
    async fn forget_prices(&self, calls: &str) -> anyhow::Result<()> {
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
    // One call keeps a cost the CLI reported, another an estimate from older prices.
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
    assert_eq!(rig.scan().await?.entries_priced, 1);
    let costs = rig.costs().await?;
    assert!(costs.contains(&(claude[0].clone(), Some(123.0), false)));
    assert!(costs.contains(&(claude[1].clone(), Some(456.0), true)));
    Ok(())
}

#[tokio::test]
async fn a_call_whose_transcript_is_gone_is_looked_for_once() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.scan().await?;
    rig.forget_prices("provider = 'claude'").await?;
    sqlx::query("UPDATE usage_entries SET message_id = 'gone' WHERE message_id LIKE 'msg_b1%'")
        .execute(rig.store.pool())
        .await?;
    let report = rig.scan().await?;
    assert_eq!((report.files_reread, report.entries_priced), (2, 2));
    assert!(
        rig.costs()
            .await?
            .contains(&("gone".to_owned(), None, false))
    );
    assert_eq!(rig.scan().await?, ScanReport::default());
    Ok(())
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
    assert_eq!(
        rig.store.usage_pricing_fingerprint().await?.as_deref(),
        Some("older")
    );
    // The next scan prices the call in the other file.
    assert_eq!(rig.scan().await?.entries_priced, 1);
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
