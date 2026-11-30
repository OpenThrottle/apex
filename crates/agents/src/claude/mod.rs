//! The Claude Code driver.

pub mod events;

use std::ffi::OsString;

use serde_json::Value;

use self::events::{
    ApiStreamEvent, Content, ContentBlock, Delta, LimitStatus, Line, StreamJson, System, Tagged,
    parse_line, shape_error,
};
use crate::{
    AgentDriver, AgentEvent, CommandSpec, Decoder, HostEnv, Open, Outcome, PermissionMode,
    RunRequest, Session, UsageLimit,
};

/// Claude Code, run non-interactively with `--print --output-format stream-json`.
#[derive(Clone, Debug)]
pub struct ClaudeDriver {
    /// The executable: `claude` off PATH unless overridden.
    pub program: OsString,
}

impl Default for ClaudeDriver {
    fn default() -> Self {
        Self {
            program: std::env::var_os("OT_CLAUDE_BIN").unwrap_or_else(|| "claude".into()),
        }
    }
}

impl ClaudeDriver {
    /// The argument vector for `request`, in the order v1 recorded it.
    #[must_use]
    pub fn args(request: &RunRequest) -> Vec<String> {
        let mut args: Vec<String> = ["--print", "--output-format", "stream-json"]
            .map(str::to_owned)
            .to_vec();
        if request.partial {
            args.push("--include-partial-messages".to_owned());
        }
        args.push("--verbose".to_owned());
        match &request.session {
            Session::New(id) => args.extend(["--session-id".to_owned(), id.to_string()]),
            Session::Resume(id) => args.extend(["--resume".to_owned(), id.clone()]),
        }
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        match request.permission {
            PermissionMode::Default => {}
            PermissionMode::AcceptEdits => {
                args.extend(["--permission-mode".to_owned(), "acceptEdits".to_owned()])
            }
            PermissionMode::Bypass => {
                args.extend([
                    "--permission-mode".to_owned(),
                    "bypassPermissions".to_owned(),
                ]);
            }
        }
        if let Some(effort) = &request.effort {
            args.extend(["--effort".to_owned(), effort.clone()]);
        }
        if let Some(prompt) = &request.append_system_prompt {
            args.extend(["--append-system-prompt".to_owned(), prompt.clone()]);
        }
        // `--` ends the options: a prompt starting with `-` is still a prompt.
        args.extend(["--".to_owned(), request.prompt.clone()]);
        args
    }
}

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

impl AgentDriver for ClaudeDriver {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if let Some(effort) = &request.effort
            && !EFFORTS.contains(&effort.as_str())
        {
            return Err(format!(
                "claude has no effort {effort:?}; use one of {EFFORTS:?}"
            ));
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

    /// An API-key login and an operator-isolated config dir; a subscription login is found
    /// through `HOME` + `USER` (the Keychain). Never `CLAUDE_CODE_*` from a parent session.
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR"],
            prefixes: &[],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

/// Decodes one Claude run.
#[derive(Debug, Default)]
pub struct ClaudeDecoder {
    /// The last `rejected` rate-limit event: the reset time a 429 result does not carry.
    rejected: Option<UsageLimit>,
}

fn other(kind: &str, raw: impl serde::Serialize) -> AgentEvent {
    AgentEvent::Other {
        kind: kind.to_owned(),
        raw: serde_json::to_value(raw).unwrap_or(Value::Null),
    }
}

/// What a value the model kept as raw JSON is: `malformed/<tag>` when the model knows its tag but
/// the strict parse failed (the serde error is logged, so a CLI change that breaks a typed shape
/// is noticed), otherwise `unknown_kind` for a tag the model has never seen.
fn unknown_or_malformed<T: Tagged>(unknown_kind: &str, raw: &Value) -> AgentEvent {
    match shape_error::<T>(raw) {
        Some((tag, error)) => {
            tracing::warn!(%tag, %error, "claude stream-json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

impl ClaudeDecoder {
    fn blocks(content: &Content) -> Vec<AgentEvent> {
        let Content::Blocks(blocks) = content else {
            return Vec::new();
        };
        blocks
            .iter()
            // Claude Code 2.1.x sends thinking blocks with empty text (only token estimates):
            // nothing to show, so no event.
            .filter(|block| !matches!(block, Open::Known(ContentBlock::Thinking { thinking, .. }) if thinking.is_empty()))
            .map(|block| match block {
                Open::Known(ContentBlock::Text { text }) => AgentEvent::Text(text.clone()),
                Open::Known(ContentBlock::Thinking { thinking, .. }) => AgentEvent::Thinking(thinking.clone()),
                Open::Known(ContentBlock::ToolUse { id, name, input }) => AgentEvent::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                },
                Open::Known(ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                }) => AgentEvent::ToolResult {
                    id: tool_use_id.clone(),
                    output: text_of(content),
                    is_error: is_error.unwrap_or(false),
                },
                Open::Unknown(raw) => unknown_or_malformed::<ContentBlock>("unknown/content_block", raw),
            })
            .collect()
    }

    fn event(&mut self, event: StreamJson) -> Vec<AgentEvent> {
        match event {
            StreamJson::System(Open::Known(System::Init(init))) => {
                vec![AgentEvent::SessionStarted {
                    session_id: init.session_id,
                    model: Some(init.model),
                }]
            }
            StreamJson::System(Open::Known(System::PermissionDenied(denied))) => {
                vec![AgentEvent::PermissionDenied {
                    tool: denied.tool_name,
                    message: denied.message,
                }]
            }
            StreamJson::System(Open::Known(
                system @ (System::Status(_)
                | System::ThinkingTokens(_)
                | System::TaskSummary(_)
                | System::PostTurnSummary(_)),
            )) => {
                vec![other("system", system)]
            }
            StreamJson::System(Open::Unknown(raw)) => {
                vec![unknown_or_malformed::<System>("unknown/system", &raw)]
            }
            StreamJson::Assistant(event) | StreamJson::User(event) => {
                Self::blocks(&event.message.content)
            }
            StreamJson::StreamEvent(envelope) => match envelope.event {
                // Only text streams to the UI live; whole blocks arrive in the assistant event.
                Open::Known(ApiStreamEvent::ContentBlockDelta {
                    delta: Open::Known(Delta::TextDelta { text }),
                    ..
                }) => vec![AgentEvent::TextDelta(text)],
                Open::Known(ApiStreamEvent::ContentBlockDelta {
                    delta: Open::Unknown(raw),
                    ..
                }) => vec![unknown_or_malformed::<Delta>("unknown/delta", &raw)],
                Open::Known(ApiStreamEvent::ContentBlockStart {
                    content_block: Open::Unknown(raw),
                    ..
                }) => vec![unknown_or_malformed::<ContentBlock>(
                    "unknown/content_block",
                    &raw,
                )],
                Open::Known(_) => Vec::new(),
                Open::Unknown(raw) => {
                    vec![unknown_or_malformed::<ApiStreamEvent>(
                        "unknown/stream_event",
                        &raw,
                    )]
                }
            },
            StreamJson::RateLimitEvent(event) => {
                let info = event.rate_limit_info;
                match info.status {
                    Open::Known(LimitStatus::Rejected) => {
                        self.rejected = Some(UsageLimit {
                            window: info.rate_limit_type,
                            resets_at: info.resets_at,
                        });
                        Vec::new()
                    }
                    Open::Known(_) => Vec::new(),
                    Open::Unknown(raw) => vec![other("unknown/rate_limit_status", raw)],
                }
            }
            StreamJson::Result(result) => {
                let outcome = if result.api_error_status == Some(429) {
                    Outcome::UsageLimited(self.rejected.take().unwrap_or(UsageLimit {
                        window: None,
                        resets_at: None,
                    }))
                } else if result.is_error {
                    Outcome::Error {
                        message: result
                            .result
                            .clone()
                            .unwrap_or_else(|| "unknown error".to_owned()),
                    }
                } else {
                    Outcome::Success
                };
                vec![AgentEvent::Finished {
                    outcome,
                    result: result.result.map(|r| r.trim().to_owned()),
                    cost_usd: result.total_cost_usd,
                    turns: result.num_turns,
                }]
            }
        }
    }
}

impl Decoder for ClaudeDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => {
                    vec![unknown_or_malformed::<StreamJson>("unknown/event", &raw)]
                }
                Open::Known(event) => self.event(event),
            },
        }
    }
}
