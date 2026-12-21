//! Import Claude Code's session history (`~/.claude/projects/<project>/<session>.jsonl`) into apex
//! chats, so past sessions turn up in semantic search. A user runs it on purpose (`ot import
//! claude-history`); nothing reads that folder on its own, and it is only ever read.
//!
//! # Mapping
//!
//! * One session file is one chat. Its id is the session's UUID, so a re-run finds the chat
//!   again and skips it: an imported chat is never overwritten or duplicated.
//! * The title is the session's `custom-title` (or `ai-title`), else derived from its first
//!   prompt. The driver is `claude`; no resume id is kept, so the chat is history, not a session
//!   apex can continue inside Claude Code.
//! * A turn is a human prompt (a `user` line that is not a tool result, a sidechain or meta
//!   line) and everything the assistant did until the next prompt. Assistant `text` becomes
//!   `text` events (what the search index embeds), `tool_use` a `toolCall` and a `tool_result` a
//!   `toolResult` (output cut to [`OUTPUT_MAX`] characters). Thinking is dropped.
//! * Sub-agent transcripts (`<session>/subagents/`), hooks, attachments and a session with no
//!   human prompt are not imported.
//! * Writing the chat marks it for the search index (a trigger), so the daemon embeds it.

use std::path::{Path, PathBuf};

use anyhow::Context;
use ot_store::Store;
use ot_store::domain::{
    ChatAccess, ChatAgentEvent, ChatId, ChatTurn, ChatTurnId, TurnStatus, UnixMillis, derive_title,
};
use serde_json::Value;
use sqlx::SqliteConnection;

/// A tool result is kept up to this many characters.
pub const OUTPUT_MAX: usize = 8_000;

/// What an import did, for the report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub files: usize,
    pub imported: usize,
    pub turns: usize,
    pub events: usize,
    /// Sessions left out, by reason.
    pub skipped: Vec<(String, usize)>,
    pub warnings: Vec<String>,
}

impl Report {
    fn skip(&mut self, reason: &str) {
        match self.skipped.iter_mut().find(|(r, _)| r == reason) {
            Some((_, n)) => *n += 1,
            None => self.skipped.push((reason.to_owned(), 1)),
        }
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "session files: {}", self.files)?;
        writeln!(
            f,
            "chats imported: {} ({} turns, {} events)",
            self.imported, self.turns, self.events
        )?;
        for (reason, n) in &self.skipped {
            writeln!(f, "    skipped {n:>5}  {reason}")?;
        }
        for warning in &self.warnings {
            writeln!(f, "warning: {warning}")?;
        }
        Ok(())
    }
}

/// One tool call or reply inside a turn.
#[derive(Debug, PartialEq)]
struct Item {
    at: i64,
    event: ChatAgentEvent,
}

#[derive(Debug, PartialEq)]
struct ParsedTurn {
    prompt: String,
    at: i64,
    items: Vec<Item>,
}

#[derive(Debug, Default, PartialEq)]
struct Session {
    id: Option<String>,
    title: Option<String>,
    model: Option<String>,
    turns: Vec<ParsedTurn>,
    created_at: i64,
    updated_at: i64,
    /// Lines that were not JSON.
    bad_lines: usize,
}

/// Milliseconds since the epoch of an RFC 3339 UTC time like `2026-08-24T05:53:40.096Z`.
fn parse_time(text: &str) -> Option<i64> {
    let (date, time) = text.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let time = time.trim_end_matches('Z');
    let time = time.split(['+', '-']).next()?;
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':');
    let (h, mi, s): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    let millis: i64 = format!("{frac:0<3}")[..3].parse().ok()?;
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + s * 1000 + millis)
}

/// The human text of a `user` line's content, None when it is only tool results (or noise).
fn prompt_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let trimmed = text.trim();
    let noise = trimmed.is_empty()
        || trimmed.starts_with("<local-command")
        || trimmed.starts_with("Caveat: The messages below")
        || trimmed.starts_with("[Request interrupted");
    (!noise).then(|| trimmed.to_owned())
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(OUTPUT_MAX) {
        Some((end, _)) => format!("{}\n… (cut)", &text[..end]),
        None => text.to_owned(),
    }
}

fn parse_session(text: &str) -> Session {
    let mut session = Session::default();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            session.bad_lines += 1;
            continue;
        };
        if session.id.is_none()
            && let Some(id) = entry["sessionId"].as_str()
        {
            session.id = Some(id.to_owned());
        }
        match entry["type"].as_str() {
            Some("custom-title") => {
                session.title = entry["customTitle"]
                    .as_str()
                    .map(str::to_owned)
                    .or(session.title.take());
            }
            Some("ai-title") if session.title.is_none() => {
                session.title = entry["aiTitle"].as_str().map(str::to_owned);
            }
            Some(kind @ ("user" | "assistant")) => {
                if entry["isSidechain"] == true || entry["isMeta"] == true {
                    continue;
                }
                let Some(at) = entry["timestamp"].as_str().and_then(parse_time) else {
                    continue;
                };
                if session.created_at == 0 {
                    session.created_at = at;
                }
                session.updated_at = session.updated_at.max(at);
                let content = &entry["message"]["content"];
                if kind == "user" {
                    if let Some(prompt) = prompt_text(content) {
                        session.turns.push(ParsedTurn {
                            prompt,
                            at,
                            items: Vec::new(),
                        });
                    } else if let (Some(turn), Value::Array(blocks)) =
                        (session.turns.last_mut(), content)
                    {
                        for block in blocks.iter().filter(|b| b["type"] == "tool_result") {
                            let output = match &block["content"] {
                                Value::String(s) => s.clone(),
                                Value::Array(parts) => parts
                                    .iter()
                                    .filter_map(|p| p["text"].as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                _ => String::new(),
                            };
                            turn.items.push(Item {
                                at,
                                event: ChatAgentEvent::ToolResult {
                                    id: block["tool_use_id"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned(),
                                    output: cut(&output),
                                    is_error: block["is_error"] == true,
                                },
                            });
                        }
                    }
                } else if let Some(turn) = session.turns.last_mut() {
                    if session.model.is_none() {
                        session.model = entry["message"]["model"]
                            .as_str()
                            .filter(|m| !m.starts_with('<'))
                            .map(str::to_owned);
                    }
                    let blocks: &[Value] = content.as_array().map_or(&[], Vec::as_slice);
                    for block in blocks {
                        let event = match block["type"].as_str() {
                            Some("text") => block["text"]
                                .as_str()
                                .filter(|t| !t.trim().is_empty())
                                .map(|t| ChatAgentEvent::Text { text: t.to_owned() }),
                            Some("tool_use") => Some(ChatAgentEvent::ToolCall {
                                id: block["id"].as_str().unwrap_or_default().to_owned(),
                                name: block["name"].as_str().unwrap_or("tool").to_owned(),
                                input: block["input"].clone(),
                            }),
                            _ => None,
                        };
                        if let Some(event) = event {
                            turn.items.push(Item { at, event });
                        }
                    }
                }
            }
            _ => {}
        }
    }
    session
}

/// The session files under `root` (`<root>/<project>/<session>.jsonl`), optionally only the
/// projects whose folder name contains `only`.
fn session_files(root: &Path, only: Option<&str>) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for project in
        std::fs::read_dir(root).with_context(|| format!("cannot read {}", root.display()))?
    {
        let project = project?.path();
        let name = project
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        if !project.is_dir() || only.is_some_and(|o| !name.as_deref().unwrap_or("").contains(o)) {
            continue;
        }
        for file in std::fs::read_dir(&project)? {
            let file = file?.path();
            if file.is_file() && file.extension().is_some_and(|e| e == "jsonl") {
                files.push(file);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Open the SQLite file at `db` and import (see [`import`]).
pub async fn import_into(db: &Path, root: &Path, only: Option<&str>) -> anyhow::Result<Report> {
    let store = Store::open(db)
        .await
        .with_context(|| format!("cannot open {}", db.display()))?;
    import(&store, root, only).await
}

/// Import the sessions under `root` (`~/.claude/projects`) into `store`, one transaction each.
pub async fn import(store: &Store, root: &Path, only: Option<&str>) -> anyhow::Result<Report> {
    let mut report = Report::default();
    for file in session_files(root, only)? {
        report.files += 1;
        let text = match std::fs::read(&file) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(err) => {
                report.warnings.push(format!("{}: {err}", file.display()));
                report.skip("unreadable");
                continue;
            }
        };
        let session = parse_session(&text);
        if session.bad_lines > 0 {
            report.warnings.push(format!(
                "{}: {} lines were not JSON and were left out",
                file.display(),
                session.bad_lines
            ));
        }
        let id = session
            .id
            .as_deref()
            .or(file.file_stem().and_then(|s| s.to_str()))
            .and_then(|id| id.parse::<ChatId>().ok());
        let Some(chat_id) = id else {
            report.skip("session id is not a UUID");
            continue;
        };
        if session.turns.is_empty() {
            report.skip("no prompt in it");
            continue;
        }
        let mut tx = store.pool().begin_with("BEGIN IMMEDIATE").await?;
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM chats WHERE id = ?1")
            .bind(chat_id.to_string())
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_some() {
            report.skip("already imported");
            continue;
        }
        let (turns, events) = write(&mut tx, chat_id, &session)
            .await
            .with_context(|| format!("{}", file.display()))?;
        tx.commit().await?;
        report.imported += 1;
        report.turns += turns;
        report.events += events;
    }
    Ok(report)
}

async fn write(
    conn: &mut SqliteConnection,
    chat_id: ChatId,
    session: &Session,
) -> anyhow::Result<(usize, usize)> {
    let id = chat_id.to_string();
    let title = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| derive_title(&session.turns[0].prompt));
    let title = if title.is_empty() {
        "Untitled session".to_owned()
    } else {
        title
    };
    sqlx::query(
        "INSERT INTO chats (id, title, title_set_by_user, pinned, driver, model, effort,
             access, targets, created_at, updated_at)
         VALUES (?1, ?2, 1, 0, 'claude', ?3, NULL, 'supervised', '[]', ?4, ?5)",
    )
    .bind(&id)
    .bind(&title)
    .bind(&session.model)
    .bind(session.created_at)
    .bind(session.updated_at)
    .execute(&mut *conn)
    .await
    .context("chat")?;
    let mut events = 0;
    for (index, parsed) in session.turns.iter().enumerate() {
        let turn_id = ChatTurnId::new_v7();
        let finished = parsed.items.last().map(|i| i.at);
        let outcome = finished
            .is_none()
            .then(|| "no reply was recorded in the session".to_owned());
        let status = if finished.is_some() {
            TurnStatus::Completed
        } else {
            TurnStatus::Interrupted
        };
        let turn = ChatTurn {
            subject: None,
            id: turn_id,
            chat_id,
            seq: i64::try_from(index)? + 1,
            prompt: parsed.prompt.clone(),
            model: session.model.clone(),
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            status,
            job_id: None,
            outcome,
            cost_usd: None,
            created_at: UnixMillis(parsed.at),
            started_at: Some(UnixMillis(parsed.at)),
            finished_at: finished.map(UnixMillis),
            cancel_requested_at: None,
            agent_account: None,
            kind: Default::default(),
            attachments: Vec::new(),
            app_sent: false,
            goal_step: None,
            steering: false,
        };
        sqlx::query(
            "INSERT INTO chat_turns (id, chat_id, seq, prompt, model, effort, access, targets,
                 status, job_id, outcome, cost_usd, created_at, started_at, finished_at,
                 agent_account_id)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, 'supervised', '[]', ?6, NULL, ?7, NULL, ?8, ?8, ?9,
                 NULL)",
        )
        .bind(turn.id.to_string())
        .bind(&id)
        .bind(turn.seq)
        .bind(&turn.prompt)
        .bind(&turn.model)
        .bind(turn.status.as_str())
        .bind(&turn.outcome)
        .bind(parsed.at)
        .bind(finished)
        .execute(&mut *conn)
        .await
        .context("chat turn")?;
        let added = ChatTurn {
            status: TurnStatus::Queued,
            outcome: None,
            started_at: None,
            finished_at: None,
            ..turn.clone()
        };
        let key = turn.id.to_string();
        insert_event(
            conn,
            &id,
            &key,
            "turnAdded",
            &serde_json::json!({ "turn": added }),
            parsed.at,
        )
        .await?;
        events += 1;
        for item in &parsed.items {
            insert_event(
                conn,
                &id,
                &key,
                item.event.kind(),
                &serde_json::to_value(&item.event)?,
                item.at,
            )
            .await?;
            events += 1;
        }
        insert_event(
            conn,
            &id,
            &key,
            "turnUpdated",
            &serde_json::json!({ "turn": turn }),
            finished.unwrap_or(parsed.at),
        )
        .await?;
        events += 1;
    }
    Ok((session.turns.len(), events))
}

async fn insert_event(
    conn: &mut SqliteConnection,
    chat_id: &str,
    turn_id: &str,
    kind: &str,
    payload: &Value,
    at: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO chat_events (chat_id, turn_id, kind, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(chat_id)
    .bind(turn_id)
    .bind(kind)
    .bind(payload.to_string())
    .bind(at)
    .execute(conn)
    .await
    .context("chat event")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "2d93ecdd-4de0-4c0e-89ce-d110be2758c1";

    fn sample() -> String {
        let lines = [
            serde_json::json!({"type":"bridge-session","sessionId":ID}),
            serde_json::json!({"type":"user","sessionId":ID,"timestamp":"2026-08-24T05:53:40.096Z",
                "message":{"role":"user","content":"What would I upload?"}}),
            serde_json::json!({"type":"assistant","sessionId":ID,"timestamp":"2026-08-24T05:53:41.000Z",
                "message":{"model":"claude-opus-5","content":[
                    {"type":"thinking","thinking":""},
                    {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}),
            serde_json::json!({"type":"user","sessionId":ID,"timestamp":"2026-08-24T05:53:42.000Z",
                "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"a\nb"}]}}),
            serde_json::json!({"type":"assistant","sessionId":ID,"timestamp":"2026-08-24T05:53:43.000Z",
                "message":{"model":"claude-opus-5","content":[{"type":"text","text":"The srt file."}]}}),
            serde_json::json!({"type":"user","isSidechain":true,"timestamp":"2026-08-24T05:53:44.000Z",
                "message":{"role":"user","content":"sub agent prompt"}}),
            serde_json::json!({"type":"custom-title","customTitle":"YouTube subtitle uploads","sessionId":ID}),
        ];
        let mut text = lines.map(|l| l.to_string()).join("\n");
        text.push_str("\nnot json\n");
        text
    }

    #[test]
    fn time_parses_to_epoch_millis() {
        assert_eq!(parse_time("1970-01-01T00:00:01.500Z"), Some(1500));
        assert_eq!(
            parse_time("2026-08-24T05:53:40.096Z"),
            Some(1_787_550_820_096)
        );
        assert_eq!(parse_time("nope"), None);
    }

    #[test]
    fn a_session_becomes_turns_of_text_and_tool_events() {
        let session = parse_session(&sample());
        assert_eq!(session.id.as_deref(), Some(ID));
        assert_eq!(session.title.as_deref(), Some("YouTube subtitle uploads"));
        assert_eq!(session.bad_lines, 1);
        assert_eq!(session.turns.len(), 1);
        let turn = &session.turns[0];
        assert_eq!(turn.prompt, "What would I upload?");
        let kinds: Vec<&str> = turn.items.iter().map(|i| i.event.kind()).collect();
        assert_eq!(kinds, ["toolCall", "toolResult", "text"]);
    }

    #[tokio::test]
    async fn imports_once_and_a_rerun_adds_nothing() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("projects");
        std::fs::create_dir_all(root.join("-Users-me-code"))?;
        std::fs::write(
            root.join("-Users-me-code").join(format!("{ID}.jsonl")),
            sample(),
        )?;
        std::fs::write(root.join("-Users-me-code").join("empty.jsonl"), "{}\n")?;
        let store = Store::open(&dir.path().join("otd.db")).await?;

        let first = import(&store, &root, None).await?;
        assert_eq!((first.files, first.imported, first.turns), (2, 1, 1));
        assert_eq!(first.events, 5);
        let (title, texts): (String, i64) = (
            sqlx::query_scalar("SELECT title FROM chats")
                .fetch_one(store.pool())
                .await?,
            sqlx::query_scalar("SELECT count(*) FROM chat_events WHERE kind = 'text'")
                .fetch_one(store.pool())
                .await?,
        );
        assert_eq!((title.as_str(), texts), ("YouTube subtitle uploads", 1));
        let dirty: i64 =
            sqlx::query_scalar("SELECT count(*) FROM search_dirty WHERE kind = 'chat'")
                .fetch_one(store.pool())
                .await?;
        assert!(dirty >= 1);

        let again = import(&store, &root, None).await?;
        assert_eq!(again.imported, 0);
        assert!(
            again
                .skipped
                .iter()
                .any(|(r, n)| r == "already imported" && *n == 1)
        );
        let filtered = import(&store, &root, Some("nothing-matches")).await?;
        assert_eq!(filtered.files, 0);
        Ok(())
    }
}
