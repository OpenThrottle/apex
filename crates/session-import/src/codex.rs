//! The Codex reader (`~/.codex/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`), a
//! [`SessionSource`]. Only ever reads: the rollouts are read as files, `session_index.jsonl` as
//! text and `state_5.sqlite` through a read-only connection (`mode=ro`), so no write lock is taken.
//!
//! # Mapping
//!
//! * A line is `{timestamp, ordinal, type, payload}`. `session_meta` gives the session `id` and
//!   `cwd`; `turn_context` the `model` (and a later `cwd`).
//! * A turn is a human prompt (a `user` `message`, not Codex's injected environment or
//!   instruction blocks) and what the agent did until the next one. Assistant `message` text
//!   becomes `text` events; `function_call` / `custom_tool_call` a `toolCall` and its
//!   `*_output` (paired by `call_id`) a `toolResult`, cut to [`crate::OUTPUT_MAX`] characters.
//!   Reasoning is dropped; `event_msg` repeats what `response_item` says and is not read.
//! * The title is `session_index.jsonl`'s `thread_name`, else `threads.title` in the state
//!   database, else the writer derives one from the first prompt. Archived threads are skipped
//!   unless [`CodexSource::include_archived`] is set.
//! * A line of a type not known is skipped and counted; a file with no JSON line is an error for
//!   the caller to report.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::Context;
use ot_store::domain::ChatAgentEvent;
use serde_json::Value;
use sqlx::Connection;
use sqlx::sqlite::SqliteConnectOptions;

use crate::claude::parse_time;
use crate::source::{
    Item, META_SCAN_LINES, Session, SessionMeta, SessionSource, Turn, cut, is_plan_run,
};

/// The source id: the driver id of Codex.
pub const SOURCE_ID: &str = "codex";

/// Top-level line types that are known (and read or deliberately ignored).
const KNOWN_LINES: [&str; 4] = ["session_meta", "turn_context", "response_item", "event_msg"];

/// Message texts Codex injects as a user turn that no human wrote.
fn is_injected(text: &str) -> bool {
    let t = text.trim_start();
    t.is_empty()
        || t.starts_with("<environment_context")
        || t.starts_with("<user_instructions")
        || t.starts_with("<turn_aborted")
        || t.starts_with("# AGENTS.md instructions")
}

fn message_text(content: &Value, kind: &str) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == kind)
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A tool's output: a string, or an object with an `output` string (`function_call_output`).
fn output_text(output: &Value) -> String {
    match output {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(o)) if o.get("output").is_some_and(Value::is_string) => {
                o["output"].as_str().unwrap_or_default().to_owned()
            }
            _ => s.clone(),
        },
        Value::Object(o) if o.get("output").is_some_and(Value::is_string) => {
            o["output"].as_str().unwrap_or_default().to_owned()
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A rollout read into a session. Fails when no line is JSON.
fn parse_rollout(text: &str) -> anyhow::Result<Session> {
    let mut session = Session::default();
    let mut parsed = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            session.bad_lines += 1;
            continue;
        };
        parsed += 1;
        let at = entry["timestamp"].as_str().and_then(parse_time);
        let payload = &entry["payload"];
        match entry["type"].as_str() {
            Some("session_meta") => {
                if session.id.is_none() {
                    session.id = payload["id"].as_str().map(str::to_owned);
                }
            }
            Some("turn_context") => {
                if session.model.is_none() {
                    session.model = payload["model"].as_str().map(str::to_owned);
                }
            }
            Some("response_item") => {
                let Some(at) = at else { continue };
                match payload["type"].as_str() {
                    Some("message") => {
                        let role = payload["role"].as_str();
                        if role == Some("user") {
                            let prompt = message_text(&payload["content"], "input_text");
                            if is_injected(&prompt) {
                                continue;
                            }
                            if session.created_at == 0 {
                                session.created_at = at;
                            }
                            session.updated_at = session.updated_at.max(at);
                            session.turns.push(Turn {
                                prompt: prompt.trim().to_owned(),
                                at,
                                items: Vec::new(),
                            });
                        } else if role == Some("assistant") {
                            let reply = message_text(&payload["content"], "output_text");
                            if let Some(turn) = session.turns.last_mut()
                                && !reply.trim().is_empty()
                            {
                                session.updated_at = session.updated_at.max(at);
                                turn.items.push(Item {
                                    at,
                                    event: ChatAgentEvent::Text { text: reply },
                                });
                            }
                        }
                        // developer / system messages are Codex's own instructions.
                    }
                    Some(kind @ ("function_call" | "custom_tool_call")) => {
                        if let Some(turn) = session.turns.last_mut() {
                            session.updated_at = session.updated_at.max(at);
                            let raw = if kind == "function_call" {
                                &payload["arguments"]
                            } else {
                                &payload["input"]
                            };
                            let input = raw
                                .as_str()
                                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                                .unwrap_or_else(|| raw.clone());
                            turn.items.push(Item {
                                at,
                                event: ChatAgentEvent::ToolCall {
                                    id: payload["call_id"].as_str().unwrap_or_default().to_owned(),
                                    name: payload["name"].as_str().unwrap_or("tool").to_owned(),
                                    input,
                                },
                            });
                        }
                    }
                    Some("function_call_output" | "custom_tool_call_output") => {
                        if let Some(turn) = session.turns.last_mut() {
                            session.updated_at = session.updated_at.max(at);
                            let output = output_text(&payload["output"]);
                            turn.items.push(Item {
                                at,
                                event: ChatAgentEvent::ToolResult {
                                    id: payload["call_id"].as_str().unwrap_or_default().to_owned(),
                                    output: cut(&output),
                                    is_error: false,
                                },
                            });
                        }
                    }
                    // Reasoning is dropped on purpose; it is not an unknown line.
                    Some("reasoning") => {}
                    _ => session.unknown_lines += 1,
                }
            }
            Some(kind) if KNOWN_LINES.contains(&kind) => {}
            _ => session.unknown_lines += 1,
        }
    }
    if parsed == 0 {
        anyhow::bail!(
            "not a Codex rollout: no line is JSON ({} lines)",
            session.bad_lines
        );
    }
    Ok(session)
}

/// What the first lines of a rollout say: its `session_meta` `id` and `cwd`, and whether its
/// first prompt is a plan run's.
fn first_meta(file: &Path) -> (Option<String>, Option<String>, bool) {
    let Ok(f) = std::fs::File::open(file) else {
        return (None, None, false);
    };
    let (mut meta, mut plan_run) = (None, None);
    for entry in BufReader::new(f)
        .lines()
        .take(META_SCAN_LINES)
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
    {
        let payload = &entry["payload"];
        if meta.is_none() && entry["type"] == "session_meta" {
            meta = Some((
                payload["id"].as_str().map(str::to_owned),
                payload["cwd"].as_str().map(str::to_owned),
            ));
        } else if plan_run.is_none()
            && entry["type"] == "response_item"
            && payload["type"] == "message"
            && payload["role"] == "user"
        {
            let prompt = message_text(&payload["content"], "input_text");
            if !is_injected(&prompt) {
                plan_run = Some(is_plan_run(&prompt));
            }
        }
        if meta.is_some() && plan_run.is_some() {
            break;
        }
    }
    let (id, cwd) = meta.unwrap_or_default();
    (id, cwd, plan_run.unwrap_or(false))
}

fn rollouts(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            rollouts(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "jsonl")
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// `(titles by id, archived ids)` from the state database, opened read-only. Empty when it is
/// missing or unreadable: titles are a nicety.
fn state_threads(db: &Path) -> (HashMap<String, String>, HashSet<String>) {
    if !db.is_file() {
        return Default::default();
    }
    let db = db.to_owned();
    // `find` is synchronous and may be called inside a runtime, so the read gets its own thread.
    let run = move || -> anyhow::Result<(HashMap<String, String>, HashSet<String>)> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let options = SqliteConnectOptions::new().filename(&db).read_only(true);
            let mut conn = sqlx::sqlite::SqliteConnection::connect_with(&options).await?;
            let rows: Vec<(String, Option<String>, Option<i64>)> =
                sqlx::query_as("SELECT id, title, archived FROM threads")
                    .fetch_all(&mut conn)
                    .await?;
            let mut titles = HashMap::new();
            let mut archived = HashSet::new();
            for (id, title, arch) in rows {
                if let Some(t) = title.filter(|t| !t.trim().is_empty()) {
                    titles.insert(id.clone(), t);
                }
                if arch.unwrap_or(0) != 0 {
                    archived.insert(id);
                }
            }
            Ok((titles, archived))
        })
    };
    std::thread::spawn(run)
        .join()
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
}

/// `thread_name` by id from `session_index.jsonl`; the newest line of an id wins.
fn index_titles(file: &Path) -> HashMap<String, String> {
    let Ok(f) = std::fs::File::open(file) else {
        return HashMap::new();
    };
    let mut titles = HashMap::new();
    for entry in BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
    {
        if let (Some(id), Some(name)) = (entry["id"].as_str(), entry["thread_name"].as_str())
            && !name.trim().is_empty()
        {
            titles.insert(id.to_owned(), name.to_owned());
        }
    }
    titles
}

/// Codex's sessions under its home folder (`~/.codex`).
#[derive(Clone, Debug)]
pub struct CodexSource {
    home: PathBuf,
    include_archived: bool,
}

impl CodexSource {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self {
            home: home.into(),
            include_archived: false,
        }
    }

    /// Also find threads Codex marked archived.
    #[must_use]
    pub fn include_archived(mut self, yes: bool) -> Self {
        self.include_archived = yes;
        self
    }
}

impl SessionSource for CodexSource {
    fn id(&self) -> &'static str {
        SOURCE_ID
    }

    fn find(&self) -> anyhow::Result<Vec<SessionMeta>> {
        let root = self.home.join("sessions");
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let mut files = Vec::new();
        rollouts(&root, &mut files).with_context(|| format!("cannot read {}", root.display()))?;
        files.sort();
        let (db_titles, archived) = state_threads(&self.home.join("state_5.sqlite"));
        let index = index_titles(&self.home.join("session_index.jsonl"));
        let mut found = Vec::new();
        for file in files {
            let (id, folder, plan_run) = first_meta(&file);
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            // `rollout-<ts>-<uuid>`: the id is the last 36 characters.
            let from_name = stem.len().checked_sub(36).map(|i| stem[i..].to_owned());
            let Some(native_id) = id.or(from_name) else {
                continue;
            };
            if !self.include_archived && archived.contains(&native_id) {
                continue;
            }
            let last_active = std::fs::metadata(&file)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_millis()).ok());
            found.push(SessionMeta {
                title: index
                    .get(&native_id)
                    .or_else(|| db_titles.get(&native_id))
                    .cloned(),
                native_id,
                folder: folder.map(PathBuf::from),
                last_active,
                plan_run,
                path: file,
            });
        }
        Ok(found)
    }

    fn read(&self, meta: &SessionMeta) -> anyhow::Result<Session> {
        let bytes = std::fs::read(&meta.path)?;
        let mut session = parse_rollout(&String::from_utf8_lossy(&bytes))
            .with_context(|| format!("{}", meta.path.display()))?;
        session.title.clone_from(&meta.title);
        Ok(session)
    }
}
