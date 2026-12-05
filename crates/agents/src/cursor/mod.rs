//! The Cursor driver (`cursor-agent --print --output-format stream-json`).
//!
//! cursor-agent assigns its own chat id (`system.init.session_id`), which a later turn resumes
//! with `--resume <id>`. v1 minted the id first with `cursor-agent create-chat`, a second process
//! before every new chat; apex takes the id the first turn reports instead ([`SessionIds::Assigned`],
//! as for Codex and agy), so no turn needs a mint. `--resume` with an id the CLI does not know
//! silently starts a fresh chat, which is why only an id the CLI reported is ever resumed.
//!
//! It has no system-prompt flag (the prompt gets a prefix) and no effort flag: a model id carries
//! its effort (`claude-opus-5-5-high`), so the model picker is the effort picker and the driver
//! lists no efforts. The working directory is `--workspace`, and `--trust` skips the
//! workspace-trust prompt a headless run cannot answer (it is not a permission boundary).
//!
//! | Access | argv | Measured on 2026.11.22 |
//! | --- | --- | --- |
//! | supervised | `--mode ask` | read-only: the model declines a write, no shell |
//! | auto-accept edits | (agent mode, no flag) | an edit is applied; a shell command is `rejected` unless the host's `~/.cursor/cli-config.json` allows it |
//! | full access | `--force` | every tool call runs unless the host denies it |
//!
//! `--` ends the options before the prompt, which may start with `---` (a skill's frontmatter).
//! See [`events`] for the stream model.

pub mod events;

use std::collections::HashSet;
use std::ffi::OsString;

use ot_api::domain::{ChatAccess, DriverCapabilities, ModelOption, TokenUsage};
use serde_json::Value;

use self::events::{Assistant, Event, Line, ResultEvent, ToolCall, ToolOutcome, parse_line};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AgentDriver, AgentEvent, Binary, CommandSpec, Decoder, DriverTraits, HostEnv, Install, Open,
    Outcome, PermissionMode, RunRequest, Session, SessionIds, SystemPrompt, UsageLimit,
};

/// The `cursor-agent` on PATH, or `$OT_CURSOR_BIN`.
pub const BINARY: Binary = Binary {
    name: "cursor-agent",
    aliases: &["agent"],
    override_env: "OT_CURSOR_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://cursor.com/cli",
        commands: &["curl https://cursor.com/install -fsS | bash"],
    },
};

/// The working directory plus three `--add-dir`s, as for Claude.
const MAX_TARGETS: u32 = 4;

/// A snapshot of `cursor-agent models` (2026.11.22): `auto` (its default) and one id per family at
/// its usual effort. The list is per account and long (an id per model × effort × speed); any id
/// it prints is accepted by `--model`, these are what the composer offers.
const MODELS: &[(&str, &str)] = &[
    ("auto", "Auto"),
    ("composer-2.5", "Composer 2.5"),
    ("claude-opus-5-5-high", "Claude Opus 5.5 High"),
    ("claude-sonnet-5-5-high", "Claude Sonnet 5.5 High"),
    ("claude-fable-5-2-high", "Claude Fable 5.2 High"),
    ("gpt-5.6-sol-high", "GPT-5.6 Sol High"),
    ("gpt-5.3-codex", "Codex 5.3"),
    ("gemini-4-hydrogen-high", "Gemini 4 Hydrogen High"),
    ("grok-4.7-high", "Grok 4.7 High"),
];

/// Cursor's CLI, run non-interactively with `cursor-agent --print --output-format stream-json`.
#[derive(Clone, Debug)]
pub struct CursorDriver {
    /// The executable: `cursor-agent`, else its alias `agent`, off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for CursorDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
        }
    }
}

impl CursorDriver {
    /// The argument vector for `request` (already [`RunRequest::adapted`]: the system prompt is in
    /// the prompt), in the order the recordings carry it. The prompt is always last, after `--`.
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        let mut args: Vec<String> = ["--print", "--output-format", "stream-json"]
            .map(str::to_owned)
            .to_vec();
        if request.partial {
            args.push("--stream-partial-output".to_owned());
        }
        if let Some(cwd) = &request.cwd {
            args.extend(["--workspace".to_owned(), cwd.to_string_lossy().into_owned()]);
        }
        args.push("--trust".to_owned());
        for dir in &request.add_dirs {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        match request.permission {
            PermissionMode::Default => args.extend(["--mode".to_owned(), "ask".to_owned()]),
            PermissionMode::AcceptEdits => {}
            PermissionMode::Bypass => args.push("--force".to_owned()),
        }
        if let Session::Resume(id) = &request.session {
            args.extend(["--resume".to_owned(), id.clone()]);
        }
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        args.extend(["--".to_owned(), request.prompt.clone()]);
        args
    }
}

impl AgentDriver for CursorDriver {
    fn id(&self) -> &'static str {
        "cursor"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Cursor".to_owned(),
            models: MODELS
                .iter()
                .map(|(id, name)| ModelOption {
                    id: (*id).to_owned(),
                    name: (*name).to_owned(),
                    is_default: *id == "auto",
                    context_window: None,
                })
                .collect(),
            // The model id carries the effort.
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: false,
            permission_prompts: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    /// cursor-agent assigns its own chat id and has no system-prompt flag.
    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            system_prompt: SystemPrompt::PromptPrefix,
            cwd_as_add_dir: false,
            close_stdin: true,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request.adapted(&self.traits());
        if let Some(effort) = request.effort.as_deref().filter(|e| !e.is_empty()) {
            return Err(format!(
                "cursor-agent has no effort setting ({effort:?}): pick a model id that names one, such as claude-opus-5-5-high"
            ));
        }
        if matches!(request.session, Session::Fork { .. }) {
            return Err("cursor-agent cannot fork a chat".to_owned());
        }
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request)
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn account_source(&self) -> crate::AccountSource {
        crate::AccountSource::CursorStatus
    }

    /// An API key, or another endpoint; a login is found through `HOME` (the macOS Keychain and
    /// `~/.cursor`).
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["CURSOR_API_KEY", "CURSOR_API_ENDPOINT"],
            prefixes: &[],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(CursorDecoder::default())
    }
}

/// Decodes one cursor-agent run.
#[derive(Debug, Default)]
pub struct CursorDecoder {
    /// The `result` was already turned into a `Finished`.
    finished: bool,
    /// The thinking deltas so far, until `thinking.completed`.
    thinking: String,
    /// Tool calls whose `ToolCall` was sent, so a completion without a start still gets one.
    opened: HashSet<String>,
    /// The run called a tool, so it made more than one model call.
    used_tools: bool,
    /// The latest consolidated text segment: the answer. `result.result` glues every segment of the
    /// run together with no separator ("I'll read notes.md.# Notes"), narration included.
    answer: Option<String>,
}

fn other(kind: &str, raw: impl serde::Serialize) -> AgentEvent {
    AgentEvent::Other {
        kind: kind.to_owned(),
        raw: serde_json::to_value(raw).unwrap_or(Value::Null),
    }
}

/// What a value the model kept as raw JSON is: `malformed/<tag>` when the model knows its tag but
/// the strict parse failed (logged, so a CLI change that breaks a typed shape is noticed),
/// otherwise `unknown_kind` for a tag the model has never seen.
fn unknown_or_malformed<T: Tagged>(unknown_kind: &str, raw: &Value) -> AgentEvent {
    match shape_error::<T>(raw) {
        Some((tag, error)) => {
            tracing::warn!(%tag, %error, "cursor-agent stream-json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether `text` says the account's included usage is spent. Cursor's server writes these
/// (nothing in the CLI's bundle holds them), so this is the wording of Cursor's plans as they
/// describe them, not a recording: "You've hit your usage limit", a spend limit, running out of
/// fast or included requests. A plain rate limit is retried by the CLI and is not one.
fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "hit your usage limit",
        "reached your usage limit",
        "usage limit reached",
        "hit your limit",
        "spend limit",
        "spending limit",
        "out of fast requests",
        "included usage",
        "included requests",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

/// A tool result's text: what the tool produced, for people.
fn output_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Object(map) => ["content", "output", "stdout", "message", "error", "reason"]
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_str))
            .filter(|text| !text.is_empty())
            .map_or_else(|| value.to_string(), str::to_owned),
        other => other.to_string(),
    }
}

impl CursorDecoder {
    fn assistant(&mut self, assistant: &Assistant) -> Vec<AgentEvent> {
        let text = assistant.text();
        if text.is_empty() {
            return Vec::new();
        }
        if assistant.is_delta() {
            vec![AgentEvent::TextDelta(text)]
        } else {
            self.answer = Some(text.clone());
            vec![AgentEvent::Text(text)]
        }
    }

    fn tool_call(&mut self, call: &ToolCall, raw: &Value) -> Vec<AgentEvent> {
        let id = call.call_id.clone();
        let name = call.name();
        let mut events = Vec::new();
        if self.opened.insert(id.clone()) {
            self.used_tools = true;
            events.push(AgentEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: call.args(),
            });
        }
        match call.subtype.as_str() {
            "started" => {}
            "completed" => match call.outcome() {
                Some(ToolOutcome::Success(value)) => events.push(AgentEvent::ToolResult {
                    id,
                    output: output_of(&value),
                    is_error: false,
                }),
                Some(ToolOutcome::Error(value)) => events.push(AgentEvent::ToolResult {
                    id,
                    output: output_of(&value),
                    is_error: true,
                }),
                Some(ToolOutcome::Rejected(value)) => {
                    let reason = value
                        .get("reason")
                        .and_then(Value::as_str)
                        .filter(|r| !r.is_empty())
                        .unwrap_or("not allowed in this access mode");
                    events.push(AgentEvent::ToolResult {
                        id,
                        output: format!("rejected: {reason}"),
                        is_error: true,
                    });
                    events.push(AgentEvent::PermissionDenied {
                        tool: name,
                        message: reason.to_owned(),
                    });
                }
                None => events.push(AgentEvent::ToolResult {
                    id,
                    output: String::new(),
                    is_error: true,
                }),
            },
            _ => events.push(other("tool_call/unknown_subtype", raw)),
        }
        events
    }

    fn result(&mut self, result: ResultEvent, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("result/after_finished", raw)];
        }
        self.finished = true;
        let text = result.result.unwrap_or_default();
        let outcome = if !result.is_error {
            Outcome::Success
        } else if is_usage_limit(&text) {
            Outcome::UsageLimited(UsageLimit {
                window: None,
                resets_at: None,
            })
        } else {
            Outcome::Error {
                message: if text.trim().is_empty() {
                    "cursor-agent reported an error".to_owned()
                } else {
                    text.clone()
                },
            }
        };
        let usage = result.usage.as_ref().map(TokenUsage::from);
        vec![AgentEvent::Finished {
            result: matches!(outcome, Outcome::Success)
                .then(|| self.answer.take().unwrap_or(text).trim().to_owned()),
            outcome,
            cost_usd: None,
            turns: None,
            usage,
            // The run's usage sums its model calls; it is the last call's only when there was one.
            last_call_usage: usage.filter(|_| !self.used_tools),
            context_window: None,
        }]
    }

    fn event(&mut self, event: Event, raw: &Value) -> Vec<AgentEvent> {
        match event {
            Event::System(system) if system.subtype == "init" => match system.session_id {
                Some(session_id) => vec![AgentEvent::SessionStarted {
                    session_id,
                    model: system.model,
                }],
                None => vec![other("system/init_without_session", raw)],
            },
            Event::System(system) => vec![other(&format!("system/{}", system.subtype), raw)],
            Event::User(raw) => vec![other("user", raw)],
            Event::Thinking(thinking) => match thinking.subtype.as_str() {
                "delta" => {
                    self.thinking
                        .push_str(thinking.text.as_deref().unwrap_or_default());
                    Vec::new()
                }
                "completed" => {
                    let text = std::mem::take(&mut self.thinking);
                    if text.trim().is_empty() {
                        Vec::new()
                    } else {
                        vec![AgentEvent::Thinking(text)]
                    }
                }
                _ => vec![other("thinking/unknown_subtype", raw)],
            },
            Event::Assistant(assistant) => self.assistant(&assistant),
            Event::ToolCall(call) => self.tool_call(&call, raw),
            Event::Result(result) => self.result(result, raw),
        }
    }
}

impl Decoder for CursorDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => {
                    vec![unknown_or_malformed::<Event>("unknown/event", &raw)]
                }
                Open::Known(event) => {
                    let raw = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                    self.event(event, &raw)
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::*;
    use crate::testing::assert_usage_limited;

    fn request(permission: PermissionMode) -> RunRequest {
        RunRequest {
            permission,
            cwd: Some(PathBuf::from("/work")),
            ..RunRequest::new("hi", Uuid::nil())
        }
    }

    fn args(request: &RunRequest) -> anyhow::Result<Vec<String>> {
        let spec = CursorDriver::default()
            .command(request)
            .map_err(anyhow::Error::msg)?;
        Ok(spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect())
    }

    #[test]
    fn each_access_mode_has_its_own_flags() -> anyhow::Result<()> {
        let base = [
            "--print",
            "--output-format",
            "stream-json",
            "--stream-partial-output",
            "--workspace",
            "/work",
            "--trust",
        ];
        let with = |extra: &[&str]| -> Vec<String> {
            base.iter()
                .chain(extra)
                .chain(&["--", "hi"])
                .map(|s| (*s).to_owned())
                .collect()
        };
        assert_eq!(
            args(&request(PermissionMode::Default))?,
            with(&["--mode", "ask"])
        );
        assert_eq!(args(&request(PermissionMode::AcceptEdits))?, with(&[]));
        assert_eq!(args(&request(PermissionMode::Bypass))?, with(&["--force"]));
        Ok(())
    }

    #[test]
    fn a_resume_names_the_chat_and_the_system_prompt_is_a_prefix() -> anyhow::Result<()> {
        let request = RunRequest {
            session: Session::Resume("chat-1".to_owned()),
            model: Some("auto".to_owned()),
            append_system_prompt: Some("Be terse.".to_owned()),
            add_dirs: vec![PathBuf::from("/extra")],
            partial: false,
            ..request(PermissionMode::Default)
        };
        let args = args(&request)?;
        let at = |flag: &str| args.iter().position(|a| a == flag);
        assert_eq!(args[at("--resume").unwrap_or(0) + 1], "chat-1");
        assert_eq!(args[at("--model").unwrap_or(0) + 1], "auto");
        assert_eq!(args[at("--add-dir").unwrap_or(0) + 1], "/extra");
        assert!(at("--stream-partial-output").is_none());
        assert_eq!(&args[args.len() - 2..], ["--", "Be terse.\n\nhi"]);
        Ok(())
    }

    #[test]
    fn an_effort_or_a_fork_is_refused_and_an_empty_effort_is_none() {
        let driver = CursorDriver::default();
        let effort = RunRequest {
            effort: Some("high".to_owned()),
            ..request(PermissionMode::Default)
        };
        assert!(driver.command(&effort).is_err());
        let empty = RunRequest {
            effort: Some(String::new()),
            ..request(PermissionMode::Default)
        };
        assert!(driver.command(&empty).is_ok());
        let fork = RunRequest {
            session: Session::Fork {
                from: "chat-1".to_owned(),
                new: Uuid::nil(),
            },
            ..request(PermissionMode::Default)
        };
        assert!(driver.command(&fork).is_err());
    }

    #[test]
    fn the_capabilities_offer_every_access_mode_and_no_effort() {
        let caps = CursorDriver::default().capabilities();
        assert_eq!(caps.access_modes, ChatAccess::ALL.to_vec());
        assert!(caps.efforts.is_empty());
        assert_eq!(caps.models.iter().filter(|m| m.is_default).count(), 1);
        assert!(!caps.fork);
    }

    #[test]
    fn a_spent_plan_is_a_usage_limit() {
        let line = r#"{"type":"result","subtype":"error","is_error":true,"result":"You've hit your usage limit. Upgrade to Pro+ or wait for your included usage to reset.","session_id":"s-1"}"#;
        let limit = assert_usage_limited(&mut CursorDecoder::default(), &[line]);
        assert_eq!(limit.resets_at, None);
    }
}
