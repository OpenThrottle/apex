//! The Codex reader against small hand-written rollouts.

use ot_session_import::codex::CodexSource;
use ot_session_import::{OUTPUT_MAX, SessionSource};
use serde_json::{Value, json};
use sqlx::Connection;

const ID: &str = "019b0000-aaaa-7bbb-8ccc-0123456789ab";

fn line(ts: &str, kind: &str, payload: Value) -> String {
    json!({"timestamp": ts, "ordinal": 0, "type": kind, "payload": payload}).to_string()
}

fn msg(ts: &str, role: &str, kind: &str, text: &str) -> String {
    line(
        ts,
        "response_item",
        json!({"type":"message","role":role,"content":[{"type":kind,"text":text}]}),
    )
}

fn rollout(long: &str) -> String {
    rollout_of(ID, long)
}

fn rollout_of(id: &str, long: &str) -> String {
    [
        line(
            "2026-12-01T10:00:00.000Z",
            "session_meta",
            json!({"id": id, "cwd": "/work/demo"}),
        ),
        line(
            "2026-12-01T10:00:00.500Z",
            "turn_context",
            json!({"cwd":"/work/demo","model":"gpt-x","effort":"high"}),
        ),
        msg(
            "2026-12-01T10:00:01.000Z",
            "user",
            "input_text",
            "<environment_context>cwd</environment_context>",
        ),
        msg(
            "2026-12-01T10:00:02.000Z",
            "user",
            "input_text",
            "list the files",
        ),
        line(
            "2026-12-01T10:00:03.000Z",
            "response_item",
            json!({"type":"reasoning","summary":[{"text":"secret thoughts"}]}),
        ),
        line(
            "2026-12-01T10:00:04.000Z",
            "response_item",
            json!({"type":"custom_tool_call","name":"shell","input":"ls","call_id":"c1"}),
        ),
        line(
            "2026-12-01T10:00:05.000Z",
            "response_item",
            json!({"type":"custom_tool_call_output","call_id":"c1","output":long}),
        ),
        msg(
            "2026-12-01T10:00:06.000Z",
            "assistant",
            "output_text",
            "Two files.",
        ),
        line(
            "2026-12-01T10:00:07.000Z",
            "event_msg",
            json!({"type":"task_complete"}),
        ),
        line("2026-12-01T10:00:08.000Z", "future_thing", json!({})),
        "not json".to_owned(),
    ]
    .join("\n")
}

fn home(files: &[(&str, String)]) -> anyhow::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let day = dir.path().join("sessions/2026/12/01");
    std::fs::create_dir_all(&day)?;
    for (name, text) in files {
        std::fs::write(day.join(name), text)?;
    }
    Ok(dir)
}

#[test]
fn a_rollout_reads_with_id_folder_model_title_and_events() -> anyhow::Result<()> {
    let dir = home(&[(
        &format!("rollout-2026-12-01T10-00-00-{ID}.jsonl"),
        rollout("a\nb"),
    )])?;
    std::fs::write(
        dir.path().join("session_index.jsonl"),
        format!(
            "{}\n",
            json!({"id": ID, "thread_name": "Listing files", "updated_at": "x"})
        ),
    )?;
    let source = CodexSource::new(dir.path());
    let found = source.find()?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].native_id, ID);
    assert_eq!(
        found[0].folder.as_deref(),
        Some(std::path::Path::new("/work/demo"))
    );
    let session = source.read(&found[0])?;
    assert_eq!(session.id.as_deref(), Some(ID));
    assert_eq!(session.model.as_deref(), Some("gpt-x"));
    assert_eq!(session.title.as_deref(), Some("Listing files"));
    assert_eq!(session.turns.len(), 1);
    let turn = &session.turns[0];
    assert_eq!(turn.prompt, "list the files");
    let kinds: Vec<&str> = turn.items.iter().map(|i| i.event.kind()).collect();
    assert_eq!(kinds, ["toolCall", "toolResult", "text"]);
    Ok(())
}

#[test]
fn reasoning_is_dropped_and_output_is_cut() -> anyhow::Result<()> {
    let long = "x".repeat(OUTPUT_MAX + 500);
    let dir = home(&[(&format!("rollout-t-{ID}.jsonl"), rollout(&long))])?;
    let source = CodexSource::new(dir.path());
    let meta = source.find()?.remove(0);
    let session = source.read(&meta)?;
    let dump = format!("{:?}", session.turns);
    assert!(!dump.contains("secret thoughts"));
    let output = session.turns[0]
        .items
        .iter()
        .find_map(|i| match &i.event {
            ot_store::domain::ChatAgentEvent::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .expect("a tool result");
    assert!(output.chars().count() < OUTPUT_MAX + 20);
    assert!(output.starts_with(&"x".repeat(OUTPUT_MAX)));
    Ok(())
}

#[test]
fn unknown_and_malformed_lines_are_counted_not_fatal() -> anyhow::Result<()> {
    let dir = home(&[(&format!("rollout-t-{ID}.jsonl"), rollout("ok"))])?;
    let source = CodexSource::new(dir.path());
    let session = source.read(&source.find()?[0])?;
    assert_eq!(session.unknown_lines, 1);
    assert_eq!(session.bad_lines, 1);
    assert_eq!(session.turns.len(), 1);
    Ok(())
}

#[test]
fn a_malformed_file_is_an_error_for_the_caller_to_report() -> anyhow::Result<()> {
    let other = "019b0000-aaaa-7bbb-8ccc-0123456789ac";
    let dir = home(&[
        (&format!("rollout-t-{ID}.jsonl"), rollout("ok")),
        (
            &format!("rollout-t-{other}.jsonl"),
            "garbage\nmore garbage\n".to_owned(),
        ),
    ])?;
    let source = CodexSource::new(dir.path());
    let found = source.find()?;
    assert_eq!(found.len(), 2);
    let results: Vec<bool> = found.iter().map(|m| source.read(m).is_ok()).collect();
    assert_eq!(results.iter().filter(|ok| **ok).count(), 1);
    assert_eq!(results.iter().filter(|ok| !**ok).count(), 1);
    Ok(())
}

#[tokio::test]
async fn titles_and_archived_come_from_the_state_database_read_only() -> anyhow::Result<()> {
    let archived_id = "019b0000-aaaa-7bbb-8ccc-0123456789ad";
    let dir = home(&[
        (&format!("rollout-t-{ID}.jsonl"), rollout("ok")),
        (
            &format!("rollout-t-{archived_id}.jsonl"),
            rollout_of(archived_id, "ok"),
        ),
    ])?;
    let db = dir.path().join("state_5.sqlite");
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db)
        .create_if_missing(true);
    let mut conn = sqlx::sqlite::SqliteConnection::connect_with(&options).await?;
    sqlx::query("CREATE TABLE threads (id TEXT PRIMARY KEY, title TEXT, archived INTEGER NOT NULL DEFAULT 0)")
        .execute(&mut conn)
        .await?;
    sqlx::query(
        "INSERT INTO threads (id, title, archived) VALUES (?, 'From the db', 0), (?, 'Old', 1)",
    )
    .bind(ID)
    .bind(archived_id)
    .execute(&mut conn)
    .await?;
    conn.close().await?;
    let before = std::fs::metadata(&db)?.modified()?;

    let source = CodexSource::new(dir.path());
    let found = tokio::task::spawn_blocking({
        let source = source.clone();
        move || source.find()
    })
    .await??;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title.as_deref(), Some("From the db"));
    let all = CodexSource::new(dir.path()).include_archived(true).find()?;
    assert_eq!(all.len(), 2);
    assert_eq!(std::fs::metadata(&db)?.modified()?, before);
    Ok(())
}

#[tokio::test]
async fn a_plan_runs_rollout_is_skipped() -> anyhow::Result<()> {
    let prompt = format!("{}\n\n# Plan\nP", ot_store::domain::LOOP_PROMPT_OPENING);
    let text = rollout("a").replace("list the files", &prompt.replace('\n', "\\n"));
    let dir = home(&[(&format!("rollout-2026-12-01T10-00-00-{ID}.jsonl"), text)])?;
    let source = CodexSource::new(dir.path());
    assert!(source.find()?[0].plan_run);

    let store = ot_store::Store::open(&dir.path().join("otd.db")).await?;
    let placer = ot_session_import::Placer::new(ot_git::Git::new("git"));
    let report = ot_session_import::import_source(&store, &source, &placer).await?;
    assert_eq!(report.imported, 0);
    assert_eq!(report.skipped, [("a plan run's own session".to_owned(), 1)]);
    Ok(())
}
