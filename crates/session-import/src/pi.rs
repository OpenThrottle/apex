//! The Pi reader (`~/.pi/agent/sessions/--<cwd>--/<ts>_<uuid>.jsonl`), a [`SessionSource`]. Only
//! ever reads the files.
//!
//! # Mapping
//!
//! * Line 1 is `{type:"session", version:3, id, timestamp, cwd}`; the rest is a tree of entries
//!   linked by `parentId`. Pi resumes the branch that ends at the newest leaf (the last entry
//!   written that no other entry has as its parent), so that branch is imported and abandoned
//!   branches are dropped. A file whose entries carry no ids is read in file order.
//! * `message` entries: `user` becomes a turn; `assistant` text becomes `text` events and
//!   `toolCall` blocks `toolCall` events; `toolResult` becomes a `toolResult` cut to
//!   [`crate::OUTPUT_MAX`] characters. Thinking and `system` messages are dropped.
//! * The model is the last `model_change` on the branch (else an assistant message's `model`).
//! * The title is a `session_info` entry's `name` when Pi recorded one, else the writer derives
//!   it from the first prompt.
//! * A `version` other than 3 is read best-effort and reported in [`Session::notes`].
//!
//! The root is `$PI_CODING_AGENT_SESSION_DIR` when set, else `~/.pi/agent/sessions`.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::Context;
use ot_store::domain::ChatAgentEvent;
use serde_json::Value;

use crate::claude::parse_time;
use crate::source::{
    Item, META_SCAN_LINES, Session, SessionMeta, SessionSource, Turn, cut, is_plan_run,
};

/// The source id: the driver id of Pi.
pub const SOURCE_ID: &str = "pi";

/// The environment variable that overrides the sessions root.
pub const SESSION_DIR_ENV: &str = "PI_CODING_AGENT_SESSION_DIR";

/// The session file format this reader is written against.
const SUPPORTED_VERSION: i64 = 3;

/// The sessions root: `env` (the value of [`SESSION_DIR_ENV`]) when set and not empty, else
/// `<home>/.pi/agent/sessions`.
#[must_use]
pub fn session_root(env: Option<&str>, home: &Path) -> PathBuf {
    match env.filter(|e| !e.trim().is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home.join(".pi/agent/sessions"),
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The entries of the branch ending at the newest leaf, root first.
fn active_branch(entries: Vec<Value>) -> Vec<Value> {
    let has_ids = entries.iter().any(|e| e["id"].is_string());
    if !has_ids {
        return entries;
    }
    let parents: HashSet<&str> = entries
        .iter()
        .filter_map(|e| e["parentId"].as_str())
        .collect();
    let by_id: HashMap<&str, usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| e["id"].as_str().map(|id| (id, i)))
        .collect();
    // Newest leaf: latest timestamp, the later line on a tie.
    let leaf = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e["id"].as_str().is_some_and(|id| !parents.contains(id)))
        .max_by_key(|(i, e)| {
            (
                e["timestamp"].as_str().and_then(parse_time).unwrap_or(0),
                *i,
            )
        })
        .map(|(i, _)| i);
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut at = leaf;
    while let Some(i) = at {
        if !seen.insert(i) {
            break;
        }
        chain.push(i);
        at = entries[i]["parentId"]
            .as_str()
            .and_then(|p| by_id.get(p).copied());
    }
    let keep: HashSet<usize> = chain.into_iter().collect();
    entries
        .into_iter()
        .enumerate()
        .filter(|(i, _)| keep.contains(i))
        .map(|(_, e)| e)
        .collect()
}

fn parse_session(text: &str) -> anyhow::Result<Session> {
    let mut session = Session::default();
    let mut header: Option<Value> = None;
    let mut entries = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            session.bad_lines += 1;
            continue;
        };
        if entry["type"] == "session" && header.is_none() {
            header = Some(entry);
        } else {
            entries.push(entry);
        }
    }
    let Some(header) = header else {
        anyhow::bail!("not a Pi session: no session header");
    };
    session.id = header["id"].as_str().map(str::to_owned);
    session.created_at = header["timestamp"]
        .as_str()
        .and_then(parse_time)
        .unwrap_or(0);
    session.updated_at = session.created_at;
    match header["version"].as_i64() {
        Some(SUPPORTED_VERSION) => {}
        Some(v) => session.notes.push(format!(
            "Pi session format version {v} (expected {SUPPORTED_VERSION}) read best-effort"
        )),
        None => session.notes.push(format!(
            "Pi session has no format version (expected {SUPPORTED_VERSION}) read best-effort"
        )),
    }

    let mut calls: HashMap<String, String> = HashMap::new();
    for entry in active_branch(entries) {
        let at = entry["timestamp"].as_str().and_then(parse_time);
        match entry["type"].as_str() {
            Some("model_change") => {
                if let Some(m) = entry["modelId"].as_str() {
                    session.model = Some(m.to_owned());
                }
            }
            Some("session_info") => {
                if let Some(n) = entry["name"].as_str().filter(|n| !n.trim().is_empty()) {
                    session.title = Some(n.to_owned());
                }
            }
            Some(
                "thinking_level_change"
                | "label"
                | "compaction"
                | "branch_summary"
                | "custom"
                | "custom_message",
            ) => {}
            Some("message") => {
                let m = &entry["message"];
                let at = at
                    .or_else(|| m["timestamp"].as_i64())
                    .unwrap_or(session.updated_at);
                match m["role"].as_str() {
                    Some("user") => {
                        let prompt = text_of(&m["content"]);
                        if prompt.trim().is_empty() {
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
                    }
                    Some("assistant") => {
                        if session.model.is_none() {
                            session.model = m["model"].as_str().map(str::to_owned);
                        }
                        let Some(turn) = session.turns.last_mut() else {
                            continue;
                        };
                        session.updated_at = session.updated_at.max(at);
                        let blocks = m["content"].as_array().cloned().unwrap_or_else(|| {
                            m["content"]
                                .as_str()
                                .map(|s| vec![serde_json::json!({"type":"text","text":s})])
                                .unwrap_or_default()
                        });
                        for block in blocks {
                            match block["type"].as_str() {
                                Some("text") => {
                                    let t = block["text"].as_str().unwrap_or_default();
                                    if !t.trim().is_empty() {
                                        turn.items.push(Item {
                                            at,
                                            event: ChatAgentEvent::Text { text: t.to_owned() },
                                        });
                                    }
                                }
                                Some("toolCall") => {
                                    let id = block["id"].as_str().unwrap_or_default().to_owned();
                                    let name = block["name"].as_str().unwrap_or("tool").to_owned();
                                    calls.insert(id.clone(), name.clone());
                                    turn.items.push(Item {
                                        at,
                                        event: ChatAgentEvent::ToolCall {
                                            id,
                                            name,
                                            input: block["arguments"].clone(),
                                        },
                                    });
                                }
                                // Thinking is dropped on purpose.
                                Some("thinking") => {}
                                _ => session.unknown_lines += 1,
                            }
                        }
                    }
                    Some("toolResult") => {
                        if let Some(turn) = session.turns.last_mut() {
                            session.updated_at = session.updated_at.max(at);
                            turn.items.push(Item {
                                at,
                                event: ChatAgentEvent::ToolResult {
                                    id: m["toolCallId"].as_str().unwrap_or_default().to_owned(),
                                    output: cut(&text_of(&m["content"])),
                                    is_error: m["isError"].as_bool().unwrap_or(false),
                                },
                            });
                        }
                    }
                    // System messages are Pi's own instructions.
                    Some("system") => {}
                    _ => session.unknown_lines += 1,
                }
            }
            _ => session.unknown_lines += 1,
        }
    }
    Ok(session)
}

/// What a session file's first lines say: its header's `id` and `cwd`, and whether its first
/// prompt is a plan run's.
fn first_meta(file: &Path) -> (Option<String>, Option<String>, bool) {
    let Ok(f) = std::fs::File::open(file) else {
        return (None, None, false);
    };
    let (mut header, mut plan_run) = (None, None);
    for entry in BufReader::new(f)
        .lines()
        .take(META_SCAN_LINES)
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
    {
        if header.is_none() && entry["type"] == "session" {
            header = Some((
                entry["id"].as_str().map(str::to_owned),
                entry["cwd"].as_str().map(str::to_owned),
            ));
        } else if plan_run.is_none()
            && entry["type"] == "message"
            && entry["message"]["role"] == "user"
        {
            let prompt = text_of(&entry["message"]["content"]);
            if !prompt.trim().is_empty() {
                plan_run = Some(is_plan_run(&prompt));
            }
        }
        if header.is_some() && plan_run.is_some() {
            break;
        }
    }
    let (id, cwd) = header.unwrap_or_default();
    (id, cwd, plan_run.unwrap_or(false))
}

/// Pi's sessions under its sessions root.
#[derive(Clone, Debug)]
pub struct PiSource {
    root: PathBuf,
}

impl PiSource {
    /// Sessions under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The root Pi uses: `$PI_CODING_AGENT_SESSION_DIR` when set, else `~/.pi/agent/sessions`.
    #[must_use]
    pub fn from_env(home: &Path) -> Self {
        Self::new(session_root(
            std::env::var(SESSION_DIR_ENV).ok().as_deref(),
            home,
        ))
    }
}

impl SessionSource for PiSource {
    fn id(&self) -> &'static str {
        SOURCE_ID
    }

    fn find(&self) -> anyhow::Result<Vec<SessionMeta>> {
        if !self.root.is_dir() {
            return Ok(Vec::new());
        }
        let mut files = Vec::new();
        for dir in std::fs::read_dir(&self.root)
            .with_context(|| format!("cannot read {}", self.root.display()))?
        {
            let dir = dir?.path();
            if !dir.is_dir() {
                continue;
            }
            for f in std::fs::read_dir(&dir)? {
                let f = f?.path();
                if f.extension().is_some_and(|e| e == "jsonl") {
                    files.push(f);
                }
            }
        }
        files.sort();
        let mut found = Vec::new();
        for file in files {
            let (id, folder, plan_run) = first_meta(&file);
            let stem = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            // `<ts>_<uuid>`: the id follows the first underscore.
            let from_name = stem.split_once('_').map(|(_, id)| id.to_owned());
            let Some(native_id) = id.or(from_name) else {
                continue;
            };
            let last_active = std::fs::metadata(&file)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_millis()).ok());
            found.push(SessionMeta {
                native_id,
                folder: folder.map(PathBuf::from),
                last_active,
                title: None,
                plan_run,
                path: file,
            });
        }
        Ok(found)
    }

    fn read(&self, meta: &SessionMeta) -> anyhow::Result<Session> {
        let bytes = std::fs::read(&meta.path)?;
        parse_session(&String::from_utf8_lossy(&bytes))
            .with_context(|| format!("{}", meta.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0198aaaa-1111-7222-8333-444455556666";

    fn header(version: i64) -> String {
        json!({"type":"session","version":version,"id":ID,"timestamp":"2026-12-01T10:00:00.000Z","cwd":"/work/demo"})
            .to_string()
    }

    fn msg(id: &str, parent: Option<&str>, ts: &str, message: Value) -> String {
        json!({"type":"message","id":id,"parentId":parent,"timestamp":ts,"message":message})
            .to_string()
    }

    fn fixture(version: i64, long: &str) -> String {
        [
            header(version),
            json!({"type":"model_change","id":"m1","parentId":null,"timestamp":"2026-12-01T10:00:00.100Z","provider":"anthropic","modelId":"sonnet-x"}).to_string(),
            json!({"type":"thinking_level_change","id":"t1","parentId":"m1","timestamp":"2026-12-01T10:00:00.200Z","thinkingLevel":"high"}).to_string(),
            msg("s1", Some("t1"), "2026-12-01T10:00:00.300Z", json!({"role":"system","content":"be terse"})),
            msg("u1", Some("s1"), "2026-12-01T10:00:01.000Z", json!({"role":"user","content":[{"type":"text","text":"list the files"}]})),
            msg("a1", Some("u1"), "2026-12-01T10:00:02.000Z", json!({"role":"assistant","content":[
                {"type":"thinking","thinking":"secret thoughts"},
                {"type":"toolCall","id":"c1","name":"bash","arguments":{"command":"ls"}}]})),
            msg("r1", Some("a1"), "2026-12-01T10:00:03.000Z", json!({"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[{"type":"text","text":long}],"isError":false})),
            msg("a2", Some("r1"), "2026-12-01T10:00:04.000Z", json!({"role":"assistant","content":[{"type":"text","text":"Two files."}]})),
        ]
        .join("\n")
    }

    fn kinds(s: &Session) -> Vec<&str> {
        s.turns[0].items.iter().map(|i| i.event.kind()).collect()
    }

    #[test]
    fn a_session_reads_with_id_model_prompt_text_and_tools() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("--work-demo--");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(
            folder.join(format!("2026-12-01T10-00-00-000Z_{ID}.jsonl")),
            fixture(3, "a\nb"),
        )?;
        let source = PiSource::new(dir.path());
        let found = source.find()?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].native_id, ID);
        assert_eq!(found[0].folder.as_deref(), Some(Path::new("/work/demo")));
        let s = source.read(&found[0])?;
        assert_eq!(s.id.as_deref(), Some(ID));
        assert_eq!(s.model.as_deref(), Some("sonnet-x"));
        assert!(s.notes.is_empty());
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.turns[0].prompt, "list the files");
        assert_eq!(kinds(&s), ["toolCall", "toolResult", "text"]);
        Ok(())
    }

    #[test]
    fn thinking_and_system_messages_are_dropped_and_output_is_cut() -> anyhow::Result<()> {
        let long = "x".repeat(crate::OUTPUT_MAX + 500);
        let s = parse_session(&fixture(3, &long))?;
        let dump = format!("{:?}", s.turns);
        assert!(!dump.contains("secret thoughts"));
        assert!(!dump.contains("be terse"));
        let out = s.turns[0].items.iter().find_map(|i| match &i.event {
            ChatAgentEvent::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        });
        let out = out.ok_or_else(|| anyhow::anyhow!("no tool result"))?;
        assert!(out.chars().count() < crate::OUTPUT_MAX + 50);
        Ok(())
    }

    #[test]
    fn only_the_branch_ending_at_the_newest_leaf_is_imported() -> anyhow::Result<()> {
        let mut lines = vec![fixture(3, "ok")];
        // An abandoned branch off the first assistant message, then the newest leaf on another.
        lines.push(msg(
            "u2",
            Some("a1"),
            "2026-12-01T10:00:05.000Z",
            json!({"role":"user","content":"abandoned prompt"}),
        ));
        lines.push(msg(
            "a3",
            Some("u2"),
            "2026-12-01T10:00:06.000Z",
            json!({"role":"assistant","content":[{"type":"text","text":"abandoned reply"}]}),
        ));
        lines.push(msg(
            "u3",
            Some("a2"),
            "2026-12-01T10:00:07.000Z",
            json!({"role":"user","content":"now the tests"}),
        ));
        lines.push(msg(
            "a4",
            Some("u3"),
            "2026-12-01T10:00:08.000Z",
            json!({"role":"assistant","content":[{"type":"text","text":"They pass."}]}),
        ));
        let s = parse_session(&lines.join("\n"))?;
        let prompts: Vec<&str> = s.turns.iter().map(|t| t.prompt.as_str()).collect();
        assert_eq!(prompts, ["list the files", "now the tests"]);
        let dump = format!("{:?}", s.turns);
        assert!(!dump.contains("abandoned"));
        assert!(dump.contains("They pass."));
        Ok(())
    }

    #[test]
    fn another_version_is_read_and_reported() -> anyhow::Result<()> {
        let s = parse_session(&fixture(4, "ok"))?;
        assert_eq!(s.turns.len(), 1);
        assert_eq!(s.notes.len(), 1);
        assert!(s.notes[0].contains("version 4"));
        Ok(())
    }

    #[test]
    fn the_session_dir_variable_overrides_the_root() {
        let home = Path::new("/home/me");
        assert_eq!(
            session_root(None, home),
            Path::new("/home/me/.pi/agent/sessions")
        );
        assert_eq!(
            session_root(Some("/elsewhere"), home),
            Path::new("/elsewhere")
        );
        assert_eq!(
            session_root(Some(" "), home),
            Path::new("/home/me/.pi/agent/sessions")
        );
    }

    #[test]
    fn a_recorded_name_is_the_title() -> anyhow::Result<()> {
        let text = format!(
            "{}\n{}",
            fixture(3, "ok"),
            json!({"type":"session_info","id":"i1","parentId":"a2","timestamp":"2026-12-01T10:00:05.000Z","name":"Listing"})
        );
        assert_eq!(parse_session(&text)?.title.as_deref(), Some("Listing"));
        Ok(())
    }

    #[tokio::test]
    async fn a_plan_runs_session_is_skipped() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path().join("sessions/--work-demo--");
        std::fs::create_dir_all(&project)?;
        let prompt = format!("{}\n\n# Plan\nP", ot_store::domain::LOOP_PROMPT_OPENING);
        let text = [
            header(SUPPORTED_VERSION),
            msg(
                "u1",
                None,
                "2026-12-01T10:00:01.000Z",
                json!({"role":"user","content":[{"type":"text","text":prompt}]}),
            ),
        ]
        .join("\n");
        std::fs::write(project.join(format!("2026-12-01_{ID}.jsonl")), text)?;
        let source = PiSource::new(dir.path().join("sessions"));
        assert!(source.find()?[0].plan_run);

        let store = ot_store::Store::open(&dir.path().join("otd.db")).await?;
        let placer = crate::Placer::new(ot_git::Git::new("git"));
        let report = crate::import_source(&store, &source, &placer).await?;
        assert_eq!(report.imported, 0);
        assert_eq!(report.skipped, [("a plan run's own session".to_owned(), 1)]);
        Ok(())
    }
}
