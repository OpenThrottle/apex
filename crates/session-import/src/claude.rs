//! The Claude Code reader (`~/.claude/projects/<project>/<session>.jsonl`), the first
//! [`SessionSource`]. It backs `ot import sessions`; nothing reads that folder on its own,
//! and it is only ever read.
//!
//! # Mapping
//!
//! * One session file is one chat, known by (`claude`, the session's UUID); see the crate docs.
//! * The title is the session's `custom-title` (or `ai-title`), else derived from its first
//!   prompt. The driver is `claude`; the session's id is kept as the chat's resume id when its
//!   folder allows it.
//! * A turn is a human prompt (a `user` line that is not a tool result, a sidechain or meta
//!   line) and everything the assistant did until the next prompt. Assistant `text` becomes
//!   `text` events (what the search index embeds), `tool_use` a `toolCall` and a `tool_result` a
//!   `toolResult` (output cut to [`crate::OUTPUT_MAX`] characters). Thinking is dropped.
//! * Sub-agent transcripts (`<session>/subagents/`), hooks, attachments and a session with no
//!   human prompt are not imported.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::Context;
use ot_git::Git;
use ot_store::Store;
use ot_store::domain::ChatAgentEvent;
use serde_json::Value;

use crate::source::{
    Item, META_SCAN_LINES, Session, SessionMeta, SessionSource, Turn, cut, is_plan_run,
};
use crate::{Placer, Report, import_source};

/// The source id: the driver id of Claude Code.
pub const SOURCE_ID: &str = "claude";

/// Milliseconds since the epoch of an RFC 3339 UTC time like `2026-08-24T05:53:40.096Z`.
pub(crate) fn parse_time(text: &str) -> Option<i64> {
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
                        session.turns.push(Turn {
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

/// Claude Code's session files under a projects folder (`<root>/<project>/<session>.jsonl`),
/// optionally only the projects whose folder name contains `only`.
#[derive(Clone, Debug)]
pub struct ClaudeSource {
    root: PathBuf,
    only: Option<String>,
}

impl ClaudeSource {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            only: None,
        }
    }

    /// Only the projects whose folder name contains `only`.
    #[must_use]
    pub fn only(mut self, only: Option<&str>) -> Self {
        self.only = only.map(str::to_owned);
        self
    }
}

/// The first `cwd` among a file's first lines, and whether its first prompt there is a plan
/// run's, read without loading the file.
fn first_meta(file: &Path) -> (Option<String>, bool) {
    let Ok(f) = std::fs::File::open(file) else {
        return (None, false);
    };
    let (mut cwd, mut plan_run) = (None, None);
    for entry in BufReader::new(f)
        .lines()
        .take(META_SCAN_LINES)
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
    {
        if cwd.is_none() {
            cwd = entry["cwd"].as_str().map(str::to_owned);
        }
        if plan_run.is_none()
            && entry["type"] == "user"
            && entry["isSidechain"] != true
            && entry["isMeta"] != true
        {
            plan_run = prompt_text(&entry["message"]["content"]).map(|p| is_plan_run(&p));
        }
        if cwd.is_some() && plan_run.is_some() {
            break;
        }
    }
    (cwd, plan_run.unwrap_or(false))
}

impl SessionSource for ClaudeSource {
    fn id(&self) -> &'static str {
        SOURCE_ID
    }

    fn find(&self) -> anyhow::Result<Vec<SessionMeta>> {
        let mut found = Vec::new();
        for project in std::fs::read_dir(&self.root)
            .with_context(|| format!("cannot read {}", self.root.display()))?
        {
            let project = project?.path();
            let name = project
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            if !project.is_dir()
                || self
                    .only
                    .as_deref()
                    .is_some_and(|o| !name.as_deref().unwrap_or("").contains(o))
            {
                continue;
            }
            for file in std::fs::read_dir(&project)? {
                let file = file?.path();
                if !(file.is_file() && file.extension().is_some_and(|e| e == "jsonl")) {
                    continue;
                }
                let last_active = std::fs::metadata(&file)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .and_then(|d| i64::try_from(d.as_millis()).ok());
                let (cwd, plan_run) = first_meta(&file);
                found.push(SessionMeta {
                    native_id: file
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_owned(),
                    folder: cwd.map(PathBuf::from),
                    last_active,
                    title: None,
                    plan_run,
                    path: file,
                });
            }
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(found)
    }

    fn read(&self, meta: &SessionMeta) -> anyhow::Result<Session> {
        let bytes = std::fs::read(&meta.path)?;
        Ok(parse_session(&String::from_utf8_lossy(&bytes)))
    }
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
    let placer = Placer::new(Git::new("git"));
    import_source(store, &ClaudeSource::new(root).only(only), &placer).await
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

    #[tokio::test]
    async fn a_plan_runs_session_is_skipped_and_its_neighbour_is_not() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("projects");
        let project = root.join("-Users-me-code");
        std::fs::create_dir_all(&project)?;
        let prompt = format!("{}\n\n# Plan\nP", ot_store::domain::LOOP_PROMPT_OPENING);
        let run = [
            serde_json::json!({"type":"queue-operation","operation":"enqueue"}),
            serde_json::json!({"type":"user","timestamp":"2026-08-24T05:53:40.096Z",
                "cwd":"/work/demo","message":{"role":"user","content":prompt}}),
        ];
        std::fs::write(
            project.join("run.jsonl"),
            run.map(|l| l.to_string()).join("\n"),
        )?;
        std::fs::write(project.join(format!("{ID}.jsonl")), sample())?;

        let found = ClaudeSource::new(&root).find()?;
        let flags: Vec<(&str, bool)> = found
            .iter()
            .map(|m| (m.native_id.as_str(), m.plan_run))
            .collect();
        assert_eq!(flags, [(ID, false), ("run", true)]);

        let store = Store::open(&dir.path().join("otd.db")).await?;
        let report = import(&store, &root, None).await?;
        assert_eq!((report.files, report.imported), (2, 1));
        assert_eq!(report.skipped, [("a plan run's own session".to_owned(), 1)]);
        assert!(report.to_string().contains("a plan run's own session"));
        Ok(())
    }
}
