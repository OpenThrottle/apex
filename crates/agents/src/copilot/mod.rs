//! The GitHub Copilot CLI driver (`copilot -p --output-format json`).
//!
//! Copilot enforces the access modes itself: a `-p` run denies every tool request that no rule
//! approves (`tool.execution_complete` with `error.code: "denied"`), apart from shell commands it
//! classes as read-only. Allow-all does not carry into a resumed `-p` turn, so a mode never widens
//! across turns (measured on 1.0.118).
//!
//! | Access | Flags |
//! | --- | --- |
//! | supervised | no allow rule, `--disallow-temp-dir` |
//! | auto-accept edits | `--allow-tool=write`, `--disallow-temp-dir` |
//! | full access | `--allow-all` (tools, paths and URLs) |
//!
//! OT names the session (`--session-id=<uuid>`) and resumes it with `--resume=<id>`; there is no
//! headless fork. Every run also passes `--no-ask-user` (nobody can answer), `--disable-builtin-mcps`
//! (the built-in GitHub MCP server acts with the user's GitHub credential) and `--sync-session=off`
//! (history otherwise syncs to the GitHub account). No system-prompt flag: the prompt gets a prefix.
//!
//! Login: `copilot login` keeps the token in the Keychain. `COPILOT_GITHUB_TOKEN`, `GH_TOKEN` and
//! `GITHUB_TOKEN` all beat it; the last two are ambient `gh` and CI tokens, so they are not in
//! [`AgentDriver::host_env`] and the subscription login is what a run bills. The Copilot-specific
//! one passes.
//!
//! Tokens are not in the stream: the decoder reads the run's `session.usage_record` lines from
//! `$COPILOT_HOME/session-state/<id>/events.jsonl` when the run ends. Copilot bills AI credits (or
//! premium requests on legacy plans), not dollars, so no cost is reported. See [`events`].

pub mod events;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_api::domain::{ChatAccess, DriverCapabilities, ModelOption, TokenUsage};
use serde_json::Value;

use self::events::{Event, Line, RunResult, ToolComplete, last_run_usage, parse_line};
use crate::claude::events::{Tagged, shape_error};
use crate::{
    AccountSource, AgentDriver, AgentEvent, Binary, CommandSpec, Decoder, DriverTraits, HostEnv,
    Install, Open, Outcome, PermissionMode, RunRequest, Session, SessionIds, SystemPrompt,
    UsageLimit,
};

/// The `copilot` on PATH, or `$OT_COPILOT_BIN`.
pub const BINARY: Binary = Binary {
    name: "copilot",
    aliases: &[],
    override_env: "OT_COPILOT_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/install-copilot-cli",
        commands: &[
            "curl -fsSL https://gh.io/copilot-install | bash",
            "npm i -g @github/copilot",
        ],
    },
};

/// Copilot Fusion: the service picks the model from what the plan offers. The only model a free
/// plan has; a paid plan takes any model id `copilot --model` accepts.
const DEFAULT_MODEL: &str = "auto";
/// The working directory plus three extra directories, as for Claude.
const MAX_TARGETS: u32 = 4;

/// GitHub Copilot, run non-interactively with `copilot -p --output-format json`.
#[derive(Clone, Debug)]
pub struct CopilotDriver {
    /// The executable: `copilot` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for CopilotDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
        }
    }
}

/// Where Copilot keeps its state: `$COPILOT_HOME`, else `~/.copilot`.
#[must_use]
pub fn copilot_home(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    set("COPILOT_HOME").or_else(|| set("HOME").map(|home| home.join(".copilot")))
}

impl CopilotDriver {
    /// The argument vector for `request` (already adapted: the system prompt is in the prompt), in
    /// the order the recordings carry it.
    ///
    /// # Errors
    ///
    /// For a fork: Copilot forks only interactively (`/fork`).
    pub fn args(request: &RunRequest) -> Result<Vec<String>, String> {
        let mut args = vec![
            format!("--prompt={}", request.prompt),
            "--output-format".to_owned(),
            "json".to_owned(),
            "--no-ask-user".to_owned(),
            "--disable-builtin-mcps".to_owned(),
            "--sync-session=off".to_owned(),
        ];
        match request.permission {
            PermissionMode::Default => args.push("--disallow-temp-dir".to_owned()),
            PermissionMode::AcceptEdits => {
                args.extend(["--allow-tool=write", "--disallow-temp-dir"].map(str::to_owned));
            }
            PermissionMode::Bypass => args.push("--allow-all".to_owned()),
        }
        for dir in &request.add_dirs {
            args.push(format!("--add-dir={}", dir.to_string_lossy()));
        }
        match &request.session {
            Session::New(id) => args.push(format!("--session-id={id}")),
            Session::Resume(id) => args.push(format!("--resume={id}")),
            Session::Fork { .. } => {
                return Err("copilot cannot fork a session non-interactively".to_owned());
            }
        }
        if let Some(model) = &request.model {
            args.push(format!("--model={model}"));
        }
        Ok(args)
    }
}

impl AgentDriver for CopilotDriver {
    fn id(&self) -> &'static str {
        "copilot"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "GitHub Copilot".to_owned(),
            models: vec![ModelOption {
                id: DEFAULT_MODEL.to_owned(),
                name: "Auto".to_owned(),
                is_default: true,
                context_window: None,
            }],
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

    fn account_source(&self) -> AccountSource {
        AccountSource::CopilotConfig
    }

    /// OT names the session; there is no system-prompt flag.
    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Requested,
            system_prompt: SystemPrompt::PromptPrefix,
            cwd_as_add_dir: false,
            close_stdin: true,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request.adapted(&self.traits());
        if let Some(effort) = request.effort.as_deref().filter(|e| !e.is_empty()) {
            return Err(format!(
                "copilot's auto model has no effort setting ({effort:?})"
            ));
        }
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request)?
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            // A resume otherwise moves to the directory the session was recorded in.
            env: vec![("COPILOT_DISABLE_RESUME_AUTO_CD".into(), "1".into())],
        })
    }

    /// `GH_TOKEN` and `GITHUB_TOKEN` are deliberately absent: they would bill whichever account
    /// `gh` or CI is logged in as, not the user's `copilot login`.
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["COPILOT_HOME", "COPILOT_GITHUB_TOKEN", "COPILOT_GH_HOST"],
            prefixes: &[],
        }
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(CopilotDecoder::new(copilot_home(|name| {
            std::env::var_os(name)
        })))
    }
}

/// Decodes one Copilot run.
#[derive(Debug, Default)]
pub struct CopilotDecoder {
    /// `$COPILOT_HOME`, where the run's token counts are read from when it ends.
    home: Option<PathBuf>,
    finished: bool,
    session: Option<String>,
    /// The latest non-empty message: the answer.
    answer: Option<String>,
    /// Tool names by call id, for a denial.
    tools: HashMap<String, String>,
    /// The latest `session.error`.
    error: Option<String>,
    aborted: bool,
    /// `assistant.turn_start`s: model calls.
    calls: u32,
}

fn other(kind: &str, raw: impl serde::Serialize) -> AgentEvent {
    AgentEvent::Other {
        kind: kind.to_owned(),
        raw: serde_json::to_value(raw).unwrap_or(Value::Null),
    }
}

fn unknown_or_malformed<T: Tagged>(unknown_kind: &str, raw: &Value) -> AgentEvent {
    match shape_error::<T>(raw) {
        Some((tag, error)) => {
            tracing::warn!(%tag, %error, "copilot json: known type with an unexpected shape");
            other(&format!("malformed/{tag}"), raw)
        }
        None => other(unknown_kind, raw),
    }
}

/// Whether `text` is one of Copilot's usage limits (`copilot help limits`, `help billing`): a rate
/// limit on the model, the session or the week, or a spent plan.
fn is_usage_limit(text: &str) -> bool {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    [
        "hit the rate limit",
        "hit your rate limit",
        "your session rate limit",
        "your weekly rate limit",
        "quota",
        "100% used",
        "session limit reached",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

fn add(a: TokenUsage, b: TokenUsage) -> TokenUsage {
    TokenUsage {
        input: a.input.saturating_add(b.input),
        output: a.output.saturating_add(b.output),
        cache_read: a.cache_read.saturating_add(b.cache_read),
        cache_creation: a.cache_creation.saturating_add(b.cache_creation),
    }
}

impl CopilotDecoder {
    /// A decoder that reads token counts from `home`'s session state; `None` reports none.
    #[must_use]
    pub fn new(home: Option<PathBuf>) -> Self {
        Self {
            home,
            ..Self::default()
        }
    }

    fn events_file(&self, session: &str) -> Option<PathBuf> {
        // A session id is a UUID; anything with a path separator is not read.
        if session.is_empty() || session.contains(['/', '\\']) || session.contains("..") {
            return None;
        }
        Some(
            self.home
                .as_deref()?
                .join("session-state")
                .join(session)
                .join("events.jsonl"),
        )
    }

    fn tool_complete(&mut self, done: ToolComplete) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if done.success {
            events.push(AgentEvent::ToolResult {
                id: done.tool_call_id,
                output: done.result.map(|r| r.content).unwrap_or_default(),
                is_error: false,
            });
            return events;
        }
        let error = done.error.unwrap_or_else(|| events::ToolError {
            message: "tool error".to_owned(),
            code: None,
        });
        let tool = self
            .tools
            .get(&done.tool_call_id)
            .cloned()
            .unwrap_or_default();
        events.push(AgentEvent::ToolResult {
            id: done.tool_call_id,
            output: error.message.clone(),
            is_error: true,
        });
        if error.code.as_deref() == Some("denied") {
            events.push(AgentEvent::PermissionDenied {
                tool,
                message: error.message,
            });
        }
        events
    }

    fn finish(&mut self, result: &RunResult, raw: &Value) -> Vec<AgentEvent> {
        if self.finished {
            return vec![other("result/after_finished", raw)];
        }
        self.finished = true;
        let session = result.session_id.clone().or_else(|| self.session.clone());
        let records = session
            .as_deref()
            .and_then(|s| self.events_file(s))
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| last_run_usage(&text))
            .unwrap_or_default();
        let usage = records.iter().map(TokenUsage::from).reduce(add);
        let last = records.last();
        let outcome = match (&self.error, result.exit_code) {
            (Some(message), _) if is_usage_limit(message) => Outcome::UsageLimited(UsageLimit {
                window: None,
                resets_at: None,
            }),
            (Some(message), _) => Outcome::Error {
                message: message.clone(),
            },
            (None, Some(0)) if !self.aborted => Outcome::Success,
            (None, _) if self.aborted => Outcome::Error {
                message: "copilot run cancelled".to_owned(),
            },
            (None, code) => Outcome::Error {
                message: format!("copilot exited {}", code.unwrap_or(-1)),
            },
        };
        let turns = u32::try_from(records.len())
            .ok()
            .filter(|n| *n > 0)
            .or((self.calls > 0).then_some(self.calls));
        vec![AgentEvent::Finished {
            result: matches!(outcome, Outcome::Success)
                .then(|| self.answer.take())
                .flatten(),
            outcome,
            cost_usd: None,
            turns,
            usage,
            last_call_usage: last.map(TokenUsage::from),
            context_window: last.and_then(|r| r.max_prompt_tokens),
        }]
    }

    fn event(&mut self, event: Event, raw: &Value) -> Vec<AgentEvent> {
        match event {
            Event::SessionStart(start) => {
                self.session = Some(start.data.session_id.clone());
                vec![AgentEvent::SessionStarted {
                    session_id: start.data.session_id,
                    model: None,
                }]
            }
            // A resumed session reports no id here; `result` carries it.
            Event::SessionResume(_) => vec![other("session.resume", raw)],
            Event::AutoModeResolved(_) => vec![other("session.auto_mode_resolved", raw)],
            Event::TurnStart(_) => {
                self.calls += 1;
                vec![other("assistant.turn_start", raw)]
            }
            Event::TurnEnd(_) => vec![other("assistant.turn_end", raw)],
            Event::MessageDelta(delta) if delta.data.delta_content.is_empty() => Vec::new(),
            Event::MessageDelta(delta) => vec![AgentEvent::TextDelta(delta.data.delta_content)],
            Event::Message(message) => {
                let text = message.data.content.trim();
                if text.is_empty() {
                    return Vec::new();
                }
                self.answer = Some(text.to_owned());
                vec![AgentEvent::Text(text.to_owned())]
            }
            Event::Reasoning(reasoning) if reasoning.data.content.trim().is_empty() => Vec::new(),
            Event::Reasoning(reasoning) => vec![AgentEvent::Thinking(reasoning.data.content)],
            Event::ToolStart(start) => {
                let start = start.data;
                self.tools
                    .insert(start.tool_call_id.clone(), start.tool_name.clone());
                vec![AgentEvent::ToolCall {
                    id: start.tool_call_id,
                    name: start.tool_name,
                    input: start.arguments,
                }]
            }
            Event::ToolComplete(done) => self.tool_complete(done.data),
            Event::SessionError(error) => {
                self.error = Some(error.data.message.clone());
                vec![other("session.error", raw)]
            }
            Event::Abort(_) => {
                self.aborted = true;
                vec![other("abort", raw)]
            }
            Event::Result(result) => self.finish(&result, raw),
        }
    }
}

impl Decoder for CopilotDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Status(tag)) => vec![other(&format!("status/{tag}"), Value::Null)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => vec![unknown_or_malformed::<Event>("unknown/event", &raw)],
                Open::Known(event) => {
                    let raw = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
                    self.event(event, &raw)
                }
            },
        }
    }
}

/// The path of a session's `events.jsonl` under `home`, for tests and the recorder.
#[must_use]
pub fn events_path(home: &Path, session: &str) -> PathBuf {
    home.join("session-state")
        .join(session)
        .join("events.jsonl")
}

#[cfg(test)]
mod tests {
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

    fn args(request: &RunRequest) -> Vec<String> {
        CopilotDriver::args(request).unwrap_or_default()
    }

    #[test]
    fn each_access_mode_maps_to_its_rules() {
        let supervised = args(&request(PermissionMode::Default));
        assert!(!supervised.iter().any(|a| a.starts_with("--allow")));
        assert!(supervised.contains(&"--disallow-temp-dir".to_owned()));
        let edits = args(&request(PermissionMode::AcceptEdits));
        assert!(edits.contains(&"--allow-tool=write".to_owned()));
        assert!(!edits.contains(&"--allow-all".to_owned()));
        let full = args(&request(PermissionMode::Bypass));
        assert!(full.contains(&"--allow-all".to_owned()));
        assert!(!full.contains(&"--disallow-temp-dir".to_owned()));
    }

    #[test]
    fn a_session_is_named_or_resumed_and_never_forked() {
        let new = args(&request(PermissionMode::Default));
        assert!(new.contains(&format!("--session-id={}", Uuid::nil())));
        let resume = args(&RunRequest {
            session: Session::Resume("abc".to_owned()),
            ..request(PermissionMode::Default)
        });
        assert!(resume.contains(&"--resume=abc".to_owned()));
        let fork = RunRequest {
            session: Session::Fork {
                from: "abc".to_owned(),
                new: Uuid::nil(),
            },
            ..request(PermissionMode::Default)
        };
        assert!(CopilotDriver::default().command(&fork).is_err());
    }

    #[test]
    fn the_prompt_is_one_argument_with_the_system_prompt_first() -> anyhow::Result<()> {
        let spec = CopilotDriver::default()
            .command(&RunRequest {
                append_system_prompt: Some("Be terse.".to_owned()),
                add_dirs: vec![PathBuf::from("/extra")],
                ..RunRequest::new("-not a flag", Uuid::nil())
            })
            .map_err(anyhow::Error::msg)?;
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "--prompt=Be terse.\n\n-not a flag");
        assert!(args.contains(&"--add-dir=/extra".to_owned()));
        let effort = RunRequest {
            effort: Some("high".to_owned()),
            ..request(PermissionMode::Default)
        };
        assert!(CopilotDriver::default().command(&effort).is_err());
        Ok(())
    }

    #[test]
    fn the_ambient_github_tokens_never_reach_the_cli() {
        let keys = CopilotDriver::default().host_env().keys;
        assert!(!keys.contains(&"GH_TOKEN"));
        assert!(!keys.contains(&"GITHUB_TOKEN"));
        assert!(keys.contains(&"COPILOT_GITHUB_TOKEN"));
    }

    #[test]
    fn a_rate_limit_is_a_usage_limit() {
        let error = r#"{"type":"session.error","data":{"errorType":"rate_limit","message":"You've hit your weekly rate limit. Your limit resets in 3 days."}}"#;
        let end = r#"{"type":"result","sessionId":"s","exitCode":1}"#;
        assert_usage_limited(&mut CopilotDecoder::default(), &[error, end]);
    }

    #[test]
    fn a_denied_tool_is_a_permission_denial() {
        let mut decoder = CopilotDecoder::default();
        let start = r#"{"type":"tool.execution_start","data":{"toolCallId":"c1","toolName":"bash","arguments":{"command":"touch b"}}}"#;
        let done = r#"{"type":"tool.execution_complete","data":{"toolCallId":"c1","success":false,"error":{"message":"Permission denied","code":"denied"}}}"#;
        let events: Vec<_> = [start, done]
            .iter()
            .flat_map(|l| decoder.decode(l))
            .collect();
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::PermissionDenied { tool, .. } if tool == "bash"
        )));
    }

    #[test]
    fn the_run_s_tokens_come_from_the_session_log() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let path = events_path(home.path(), "s1");
        std::fs::create_dir_all(path.parent().unwrap_or(home.path()))?;
        let record = |input: u64, output: u64| {
            format!(
                r#"{{"type":"session.usage_record","data":{{"usage":{{"inputTokens":{input},"outputTokens":{output},"cacheReadTokens":100,"cacheWriteTokens":0,"maxPromptTokens":922000}}}}}}"#
            )
        };
        let log = [
            r#"{"type":"session.start","data":{"sessionId":"s1"}}"#.to_owned(),
            record(9_999, 9),
            r#"{"type":"session.resume","data":{}}"#.to_owned(),
            record(1_000, 10),
            record(1_100, 20),
        ]
        .join("\n");
        std::fs::write(&path, log)?;
        let mut decoder = CopilotDecoder::new(Some(home.path().to_path_buf()));
        let lines = [
            r#"{"type":"session.resume","data":{}}"#,
            r#"{"type":"assistant.message","data":{"content":"heron"}}"#,
            r#"{"type":"result","sessionId":"s1","exitCode":0}"#,
        ];
        let finished = lines
            .iter()
            .flat_map(|l| decoder.decode(l))
            .find_map(|e| match e {
                AgentEvent::Finished {
                    usage,
                    last_call_usage,
                    turns,
                    context_window,
                    result,
                    ..
                } => Some((usage, last_call_usage, turns, context_window, result)),
                _ => None,
            });
        let call = |input, output| TokenUsage {
            input,
            output,
            cache_read: 100,
            cache_creation: 0,
        };
        assert_eq!(
            finished,
            Some((
                Some(TokenUsage {
                    input: 1_900,
                    output: 30,
                    cache_read: 200,
                    cache_creation: 0,
                }),
                Some(call(1_000, 20)),
                Some(2),
                Some(922_000),
                Some("heron".to_owned()),
            ))
        );
        Ok(())
    }

    #[test]
    fn a_session_id_with_a_path_in_it_is_not_read() {
        let decoder = CopilotDecoder::new(Some(PathBuf::from("/home")));
        assert!(decoder.events_file("../../etc").is_none());
        assert!(decoder.events_file("a/b").is_none());
        assert!(decoder.events_file("s1").is_some());
    }
}
