//! The scanner over the sanitized fixtures in `fixtures/usage/`, copied to a temp folder so each
//! test can grow, tear and rewrite them.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_store::Store;
use ot_store::domain::{UnixMillis, UsageWindow};
use ot_usage::{ClaudeReader, CodexReader, ScanReport, UsageScanner};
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
