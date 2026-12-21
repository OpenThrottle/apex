//! An Agent Client Protocol (ACP) client transport a driver can opt into (plan 01a2804e, PR3).
//!
//! ACP is JSON-RPC 2.0 over the agent's stdin and stdout, one message per line
//! (<https://agentclientprotocol.com>). Many agent CLIs speak it in a mode of their own (`agy acp`,
//! `copilot --acp`, `cursor-agent acp`, `goose acp`, `opencode acp`, `grok agent stdio`, Cline's
//! ACP mode). What it gives a driver that its CLI's headless mode does not is
//! `session/request_permission`: the agent asks the client before it runs a tool, so the app
//! answers, exactly as it answers Claude's control-protocol prompts. App-side enforcement of a
//! schedule's allowed commands, thread rules and "Allow on every run of <schedule>" then work
//! unchanged, because the request reaches the app in the same shape: a shell command is a `Bash`
//! request with a `command`, a file edit an `Edit` with a `file_path` ([`tools`]).
//!
//! # How a driver opts in
//!
//! It keeps its own [`AgentDriver::command`](crate::AgentDriver::command), which starts the CLI's
//! ACP mode, and:
//! - sets [`DriverTraits::duplex`](crate::DriverTraits::duplex) (stdin stays open both ways),
//!   [`SessionIds::Assigned`](crate::SessionIds::Assigned) and
//!   [`SystemPrompt::PromptPrefix`](crate::SystemPrompt::PromptPrefix) (ACP has no system prompt);
//! - returns [`prelude`] from `stdin_prelude`, an [`AcpDecoder`] for an [`AcpRun`] built from the
//!   request from `run_decoder`, and [`permission_response`] from `permission_response`;
//! - is run with [`crate::process::run_request`].
//!
//! The decoder drives the session: it answers `initialize` with `session/new` (or `session/load`
//! to resume), sets the run's mode and model when the driver names them, sends the prompt, and
//! ends the run when `session/prompt` returns. Every agent request it cannot serve (`fs/*`,
//! `terminal/*`: the client offers neither) is answered with a JSON-RPC error, so the agent never
//! waits on it.
//!
//! # Permission answers
//!
//! A request reaches the app only on a run that prompts ([`Asking::App`]). The app's allow picks
//! the agent's `allow_once` option and its deny `reject_once` (else `reject_always`); with no such
//! option the request is answered `cancelled`. `allow_always` is never picked: the agent would
//! then stop asking, and the app could no longer enforce the schedule's list or the thread's
//! rules. "Always allow" is the app's own rule instead, which answers the next request. ACP has
//! no message for a reject, so a deny's text does not reach the model. The options travel in the
//! request id ([`AgentEvent::PermissionRequested::request_id`]), so the driver needs no state to
//! answer.
//!
//! A driver gets `permission_prompts: true` only once its live test shows the CLI really sends
//! `session/request_permission` in ACP mode (Q14 of the plan); `tests/it/live_acp.rs` is that
//! probe.

mod tools;

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ot_api::domain::OutputTail;
use serde_json::{Value, json};

use crate::driver::{
    AgentEvent, Decoder, Outcome, PermissionDecision, PermissionMode, Session, Steer,
};
use ot_api::domain::AgentCommand;

use crate::{RunRequest, TokenUsage, prefixed_prompt};

pub use tools::{HostTool, host_tool};

/// The protocol version this client speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC's "method not found".
const METHOD_NOT_FOUND: i64 = -32601;

/// The id of the `initialize` request [`prelude`] sends; the decoder numbers its own after it.
const INITIALIZE_ID: u64 = 1;

/// Who answers the agent's `session/request_permission`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asking {
    /// The app: each request becomes an [`AgentEvent::PermissionRequested`].
    App,
    /// The decoder allows every request itself (full access, nobody asked).
    AllowAll,
    /// The decoder refuses every request itself (a run that cannot prompt), reporting each as
    /// an [`AgentEvent::PermissionDenied`].
    RejectAll,
}

/// One ACP run: what the decoder needs to open the session and send the prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpRun {
    /// The session's working directory; ACP requires an absolute one.
    pub cwd: PathBuf,
    /// A new session, or one to load ([`Session::Fork`] is refused by [`Self::from_request`]).
    pub session: Session,
    /// The prompt, with any system prompt already in front of it.
    pub prompt: String,
    /// The turn's images, sent as image blocks after the prompt, or named in it for an agent
    /// that does not advertise `promptCapabilities.image`.
    pub images: Vec<PathBuf>,
    /// The `mcpServers` of `session/new`, in ACP's own form; empty for none.
    pub mcp_servers: Vec<Value>,
    /// A session mode to set before the prompt (`session/set_mode`), in the agent's own ids.
    pub mode: Option<String>,
    /// A model to set before the prompt (`session/set_model`), in the agent's own ids.
    pub model: Option<String>,
    pub asking: Asking,
    /// The agent takes a second `session/prompt` while one runs, ending the first early and
    /// carrying on with both (Antigravity). Copilot cancels the running one and OpenCode refuses
    /// it, so neither sets this.
    pub steer: bool,
    /// Report the agent's `available_commands_update`: it runs a command sent as a prompt.
    pub commands: bool,
    /// Commands the agent reports that only work in its terminal UI, or that change what the
    /// app owns.
    pub hidden_commands: &'static [&'static str],
}

impl AcpRun {
    /// The run `request` asks for, with no MCP servers, mode or model: a driver sets those its
    /// own way. Errors without an absolute `cwd`, and on a fork (ACP has none).
    pub fn from_request(request: &RunRequest) -> Result<Self, String> {
        let cwd = request
            .cwd
            .clone()
            .filter(|cwd| cwd.is_absolute())
            .ok_or("an ACP run needs an absolute working directory")?;
        if matches!(request.session, Session::Fork { .. }) {
            return Err("an ACP agent cannot fork a session".to_owned());
        }
        let prompt = match &request.append_system_prompt {
            Some(system) => prefixed_prompt(system, &request.prompt),
            None => request.prompt.clone(),
        };
        let asking = if request.permission == PermissionMode::Bypass {
            Asking::AllowAll
        } else if request.permission_prompts {
            Asking::App
        } else {
            Asking::RejectAll
        };
        Ok(Self {
            cwd,
            session: request.session.clone(),
            prompt,
            images: request.images.clone(),
            mcp_servers: Vec::new(),
            mode: None,
            model: None,
            asking,
            steer: false,
            commands: true,
            hidden_commands: &[],
        })
    }
}

/// Whether `request` is a run a driver that speaks ACP only where it must (Antigravity, Copilot)
/// sends over ACP: one that asks the app ([`RunRequest::permission_prompts`]) outside full access
/// and Auto (the agent's own review decides, so there is nothing to ask).
/// A full-access run has nothing to ask, so it keeps the CLI's headless mode and its recordings.
#[must_use]
pub fn asks_the_app(request: &RunRequest) -> bool {
    request.permission_prompts
        && !matches!(
            request.permission,
            PermissionMode::Bypass | PermissionMode::Auto
        )
}

/// The lines a run starts with: the `initialize` request.
#[must_use]
pub fn prelude() -> Vec<String> {
    vec![request_line(
        INITIALIZE_ID,
        "initialize",
        &json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
            },
            "clientInfo": { "name": "openthrottle", "version": env!("CARGO_PKG_VERSION") },
        }),
    )]
}

/// The stdin line that answers the permission request `request_id` (as the decoder made it) with
/// `decision`; `None` for an id the decoder did not make. See the module docs for which option
/// each decision picks.
#[must_use]
pub fn permission_response(request_id: &str, decision: &PermissionDecision) -> Option<String> {
    let key: RequestKey = serde_json::from_str(request_id).ok()?;
    let option = match decision {
        PermissionDecision::Allow { .. } => key.allow,
        PermissionDecision::Deny { .. } => key.reject,
    };
    Some(response_line(&key.acp, &outcome(option.as_deref())))
}

/// What a permission request id carries: the agent's JSON-RPC id and the options to answer with.
#[derive(serde::Serialize, serde::Deserialize)]
struct RequestKey {
    acp: Value,
    allow: Option<String>,
    reject: Option<String>,
}

/// An image's type by its first bytes; PNG when they name none of the other three.
pub(crate) fn image_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        "image/png"
    }
}

/// A `session/request_permission` result: the option picked, or cancelled without one.
fn outcome(option: Option<&str>) -> Value {
    match option {
        Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

fn request_line(id: u64, method: &str, params: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

fn response_line(id: &Value, result: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn error_line(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// A request of ours the decoder waits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Initialize,
    OpenSession,
    SetMode,
    SetModel,
    Prompt,
}

impl Step {
    fn failed(self) -> &'static str {
        match self {
            Self::Initialize => "the agent refused to start an ACP connection",
            Self::OpenSession => "the agent could not open the session",
            Self::SetMode => "the agent could not switch to the run's mode",
            Self::SetModel => "the agent could not switch to the run's model",
            Self::Prompt => "the agent failed the prompt",
        }
    }
}

/// What the decoder knows of one tool call, merged from every update about it.
#[derive(Clone, Debug, Default)]
struct KnownCall {
    fields: serde_json::Map<String, Value>,
    /// Reported as an [`AgentEvent::ToolCall`].
    announced: bool,
    /// Reported as an [`AgentEvent::ToolResult`].
    ended: bool,
}

/// Decodes one ACP run's stdout and drives its session (see the module docs).
#[derive(Debug)]
pub struct AcpDecoder {
    run: AcpRun,
    next_id: u64,
    /// Our requests sent and not yet answered, by id.
    waiting: BTreeMap<u64, Step>,
    /// What to send once the current step is answered.
    queue: VecDeque<Step>,
    replies: Vec<String>,
    session_id: Option<String>,
    /// The agent advertised `promptCapabilities.image`.
    takes_images: bool,
    /// While a `session/load` replays the conversation, its updates are not this run's.
    loading: bool,
    calls: BTreeMap<String, KnownCall>,
    text: String,
    thinking: String,
    /// The assistant text since the last tool call: the run's result.
    result: String,
    /// A permission request was asked or refused this turn: a `cancelled` stop after it is the
    /// agent ending the turn on that answer (OpenCode does after a reject), not a failure, since
    /// the client never cancels.
    answered_permission: bool,
    finished: bool,
    /// The steered prompts sent and not yet taken: their request id and the message's own.
    steering: Vec<(u64, String)>,
    /// The tokens of the prompts a steered one ended early.
    earlier_usage: Option<TokenUsage>,
}

impl AcpDecoder {
    /// A decoder for `run`, which expects [`prelude`] to have been sent.
    #[must_use]
    pub fn new(run: AcpRun) -> Self {
        Self {
            run,
            next_id: INITIALIZE_ID + 1,
            waiting: BTreeMap::from([(INITIALIZE_ID, Step::Initialize)]),
            queue: VecDeque::new(),
            replies: Vec::new(),
            session_id: None,
            takes_images: false,
            loading: false,
            calls: BTreeMap::new(),
            text: String::new(),
            thinking: String::new(),
            result: String::new(),
            answered_permission: false,
            finished: false,
            steering: Vec::new(),
            earlier_usage: None,
        }
    }

    fn send(&mut self, step: Step, method: &str, params: &Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.waiting.insert(id, step);
        self.replies.push(request_line(id, method, params));
    }

    /// Send the next queued step, if nothing is waiting.
    fn advance(&mut self) {
        if !self.waiting.is_empty() {
            return;
        }
        let Some(step) = self.queue.pop_front() else {
            return;
        };
        let session = self.session_id.clone().unwrap_or_default();
        match step {
            Step::SetMode => {
                let mode = self.run.mode.clone().unwrap_or_default();
                self.send(
                    step,
                    "session/set_mode",
                    &json!({ "sessionId": session, "modeId": mode }),
                );
            }
            Step::SetModel => {
                let model = self.run.model.clone().unwrap_or_default();
                self.send(
                    step,
                    "session/set_model",
                    &json!({ "sessionId": session, "modelId": model }),
                );
            }
            Step::Prompt => {
                let blocks = self.prompt_blocks();
                self.send(
                    step,
                    "session/prompt",
                    &json!({ "sessionId": session, "prompt": blocks }),
                );
            }
            Step::Initialize | Step::OpenSession => {}
        }
    }

    /// The `session/prompt` content: the text, then each image as a block. An image that cannot
    /// be read, or every image for an agent that takes none, is named in the text instead.
    fn prompt_blocks(&self) -> Vec<Value> {
        let mut images = Vec::new();
        let mut by_path = Vec::new();
        for path in &self.run.images {
            match std::fs::read(path) {
                Ok(bytes) if self.takes_images => images.push(json!({
                    "type": "image",
                    "mimeType": image_mime(&bytes),
                    "data": BASE64.encode(&bytes),
                })),
                _ => by_path.push(path.clone()),
            }
        }
        let mut text = self.run.prompt.clone();
        if !by_path.is_empty() {
            let mut request = RunRequest::new(text, uuid::Uuid::nil());
            request.images = by_path;
            text = request.with_image_paths().prompt;
        }
        let mut blocks = vec![json!({ "type": "text", "text": text })];
        blocks.append(&mut images);
        blocks
    }

    fn finish(&mut self, outcome: Outcome, usage: Option<TokenUsage>) -> AgentEvent {
        self.finished = true;
        AgentEvent::Finished {
            outcome,
            result: (!self.result.is_empty()).then(|| self.result.clone()),
            cost_usd: None,
            turns: None,
            usage,
            last_call_usage: None,
            context_window: None,
        }
    }

    /// The streamed text and thinking so far, as complete blocks.
    fn flush(&mut self, events: &mut Vec<AgentEvent>) {
        if !self.thinking.is_empty() {
            events.push(AgentEvent::Thinking(std::mem::take(&mut self.thinking)));
        }
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            self.result.push_str(&text);
            events.push(AgentEvent::Text(text));
        }
    }

    fn prompting(&self) -> bool {
        self.waiting.values().any(|step| *step == Step::Prompt)
    }

    /// The answer to a steered prompt that has not been taken: the agent refused it.
    fn refused_steer(&mut self, id: u64, message: &Value, events: &mut Vec<AgentEvent>) -> bool {
        let Some(at) = self.steering.iter().position(|(sent, _)| *sent == id) else {
            return false;
        };
        let (_, steer) = self.steering.remove(at);
        // An answer that is no error means the agent ran it after all.
        events.push(AgentEvent::Steered {
            id: steer,
            taken: message.get("error").is_none(),
        });
        true
    }

    fn on_response(&mut self, id: &Value, message: &Value, events: &mut Vec<AgentEvent>) {
        if let Some(id) = id.as_u64()
            && self.refused_steer(id, message, events)
        {
            return;
        }
        let Some(step) = id.as_u64().and_then(|id| self.waiting.remove(&id)) else {
            events.push(other("acp_response", message));
            return;
        };
        if let Some(error) = message.get("error") {
            self.flush(events);
            let detail = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("no reason given");
            let event = self.finish(
                Outcome::Error {
                    message: format!("{}: {detail}", step.failed()),
                },
                None,
            );
            events.push(event);
            return;
        }
        let result = message.get("result").cloned().unwrap_or(Value::Null);
        match step {
            Step::Initialize => {
                self.takes_images = result
                    .pointer("/agentCapabilities/promptCapabilities/image")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.opened(&result, events);
            }
            Step::OpenSession => {
                self.loading = false;
                let id = result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| match &self.run.session {
                        Session::Resume(id) => Some(id.clone()),
                        _ => None,
                    });
                let Some(session_id) = id else {
                    let event = self.finish(
                        Outcome::Error {
                            message: "the agent opened a session without an id".to_owned(),
                        },
                        None,
                    );
                    events.push(event);
                    return;
                };
                self.session_id = Some(session_id.clone());
                let model = self.run.model.clone().or_else(|| current_model(&result));
                events.push(AgentEvent::SessionStarted { session_id, model });
                if self.run.mode.is_some() {
                    self.queue.push_back(Step::SetMode);
                }
                if self.run.model.is_some() {
                    self.queue.push_back(Step::SetModel);
                }
                self.queue.push_back(Step::Prompt);
            }
            Step::SetMode | Step::SetModel => {}
            Step::Prompt => {
                self.flush(events);
                let stop = result.get("stopReason").and_then(Value::as_str);
                let outcome = match stop {
                    Some("end_turn") | None => Outcome::Success,
                    Some("cancelled") if self.answered_permission => Outcome::Success,
                    Some("cancelled") => Outcome::Error {
                        message: "the agent cancelled the turn".to_owned(),
                    },
                    Some("refusal") => Outcome::Error {
                        message: "the agent refused to continue".to_owned(),
                    },
                    Some(other) => Outcome::Error {
                        message: format!("the agent stopped early: {other}"),
                    },
                };
                let usage = match (self.earlier_usage, result.get("usage").and_then(usage_of)) {
                    (Some(a), Some(b)) => Some(TokenUsage {
                        input: a.input.saturating_add(b.input),
                        output: a.output.saturating_add(b.output),
                        cache_read: a.cache_read.saturating_add(b.cache_read),
                        cache_creation: a.cache_creation.saturating_add(b.cache_creation),
                    }),
                    (a, b) => a.or(b),
                };
                // This prompt ended because a steered one took over, or ended just before the
                // agent read it: either way the run goes on under that one.
                if !self.steering.is_empty() && matches!(outcome, Outcome::Success) {
                    let (request, steer) = self.steering.remove(0);
                    self.waiting.insert(request, Step::Prompt);
                    self.earlier_usage = usage;
                    events.push(AgentEvent::Steered {
                        id: steer,
                        taken: true,
                    });
                    return;
                }
                let event = self.finish(outcome, usage);
                events.push(event);
                return;
            }
        }
        self.advance();
    }

    /// `initialize` answered: open or load the session.
    fn opened(&mut self, result: &Value, events: &mut Vec<AgentEvent>) {
        let cwd = self.run.cwd.display().to_string();
        let mcp = self.run.mcp_servers.clone();
        match self.run.session.clone() {
            Session::Resume(id) => {
                let can_load = result
                    .pointer("/agentCapabilities/loadSession")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !can_load {
                    let event = self.finish(
                        Outcome::Error {
                            message: "the agent cannot resume a session over ACP".to_owned(),
                        },
                        None,
                    );
                    events.push(event);
                    return;
                }
                self.loading = true;
                self.send(
                    Step::OpenSession,
                    "session/load",
                    &json!({ "sessionId": id, "cwd": cwd, "mcpServers": mcp }),
                );
            }
            Session::New(_) | Session::Fork { .. } => self.send(
                Step::OpenSession,
                "session/new",
                &json!({ "cwd": cwd, "mcpServers": mcp }),
            ),
        }
    }

    fn on_request(
        &mut self,
        id: &Value,
        method: &str,
        message: &Value,
        events: &mut Vec<AgentEvent>,
    ) {
        if method != "session/request_permission" {
            self.replies.push(error_line(
                id,
                METHOD_NOT_FOUND,
                &format!("the client does not offer {method}"),
            ));
            events.push(other("acp_request", message));
            return;
        }
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let mut update = params.get("toolCall").cloned().unwrap_or(Value::Null);
        // A request's content is why the agent asks (Cursor: "Not in allowlist: touch"), not
        // what the call produced: kept, it would read as the call's output.
        if let Some(fields) = update.as_object_mut() {
            fields.remove("content");
        }
        self.flush(events);
        let call_id = self.merge_call(&update);
        let fields = call_id
            .as_ref()
            .and_then(|id| self.calls.get(id))
            .map(|call| Value::Object(call.fields.clone()))
            .unwrap_or(update);
        let tool = host_tool(&fields, &self.run.cwd);
        if let Some(call_id) = &call_id {
            self.announce(call_id, events);
        }
        let options = params
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let pick = |kinds: &[&str]| {
            kinds.iter().find_map(|kind| {
                options.iter().find_map(|option| {
                    (option.get("kind").and_then(Value::as_str) == Some(kind))
                        .then(|| option.get("optionId").and_then(Value::as_str))
                        .flatten()
                        .map(str::to_owned)
                })
            })
        };
        let allow = pick(&["allow_once"]);
        let reject = pick(&["reject_once", "reject_always"]);
        self.answered_permission = true;
        match self.run.asking {
            Asking::App => {
                let key = RequestKey {
                    acp: id.clone(),
                    allow,
                    reject,
                };
                let Ok(request_id) = serde_json::to_string(&key) else {
                    self.replies.push(response_line(id, &outcome(None)));
                    return;
                };
                events.push(AgentEvent::PermissionRequested {
                    request_id,
                    tool: tool.name,
                    input: tool.input,
                    tool_use_id: call_id,
                    description: tool.title,
                    blocked_path: tool.blocked_path,
                });
            }
            Asking::AllowAll => self
                .replies
                .push(response_line(id, &outcome(allow.as_deref()))),
            Asking::RejectAll => {
                self.replies
                    .push(response_line(id, &outcome(reject.as_deref())));
                events.push(AgentEvent::PermissionDenied {
                    tool: tool.name,
                    message: "this run cannot ask for permission".to_owned(),
                });
            }
        }
    }

    /// Merge a tool call or tool call update into what is known of it; its id.
    fn merge_call(&mut self, update: &Value) -> Option<String> {
        let id = update.get("toolCallId").and_then(Value::as_str)?.to_owned();
        let call = self.calls.entry(id.clone()).or_default();
        if let Some(fields) = update.as_object() {
            for (key, value) in fields {
                if !value.is_null() {
                    call.fields.insert(key.clone(), value.clone());
                }
            }
        }
        Some(id)
    }

    /// Report the tool call `id` once, as the app's tool vocabulary names it.
    fn announce(&mut self, id: &str, events: &mut Vec<AgentEvent>) {
        let Some(call) = self.calls.get_mut(id) else {
            return;
        };
        if call.announced {
            return;
        }
        call.announced = true;
        let tool = host_tool(&Value::Object(call.fields.clone()), &self.run.cwd);
        // The answer that follows a tool call is the run's result, not what came before it.
        self.result.clear();
        events.push(AgentEvent::ToolCall {
            id: id.to_owned(),
            name: tool.name,
            input: tool.input,
        });
    }

    fn on_update(&mut self, message: &Value, events: &mut Vec<AgentEvent>) {
        let Some(update) = message.pointer("/params/update") else {
            events.push(other("acp_notification", message));
            return;
        };
        // Not part of a replayed conversation: a loaded session says them while it loads.
        if self.run.commands
            && update.get("sessionUpdate").and_then(Value::as_str)
                == Some("available_commands_update")
            && let Some(commands) = update.get("availableCommands").and_then(Value::as_array)
        {
            events.push(AgentEvent::Commands(
                commands
                    .iter()
                    .filter_map(|command| {
                        let name = command.get("name")?.as_str()?;
                        if self.run.hidden_commands.contains(&name) {
                            return None;
                        }
                        let description = command.get("description").and_then(Value::as_str);
                        AgentCommand::reported(name, description.unwrap_or_default())
                    })
                    .collect(),
            ));
            return;
        }
        if self.loading {
            events.push(other("acp_replay", message));
            return;
        }
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "agent_message_chunk" => {
                if let Some(text) = text_of(update.get("content")) {
                    if !self.thinking.is_empty() {
                        events.push(AgentEvent::Thinking(std::mem::take(&mut self.thinking)));
                    }
                    self.text.push_str(&text);
                    events.push(AgentEvent::TextDelta(text));
                }
            }
            "agent_thought_chunk" => {
                if let Some(text) = text_of(update.get("content")) {
                    if !self.text.is_empty() {
                        let text = std::mem::take(&mut self.text);
                        self.result.push_str(&text);
                        events.push(AgentEvent::Text(text));
                    }
                    self.thinking.push_str(&text);
                }
            }
            "tool_call" | "tool_call_update" => {
                self.flush(events);
                let Some(id) = self.merge_call(update) else {
                    events.push(other(kind, message));
                    return;
                };
                self.announce(&id, events);
                let Some(call) = self.calls.get_mut(&id) else {
                    return;
                };
                let status = call.fields.get("status").and_then(Value::as_str);
                if call.ended {
                    return;
                }
                if !matches!(status, Some("completed" | "failed")) {
                    // A running command's output so far: an update's content replaces what
                    // came before. Copilot streams it; other kinds' content is not output.
                    let command =
                        call.fields.get("kind").and_then(Value::as_str) == Some("execute");
                    if command && kind == "tool_call_update" && update.get("content").is_some() {
                        let text = update.as_object().map(output_of).unwrap_or_default();
                        if !text.is_empty() {
                            events.push(AgentEvent::ToolOutput {
                                id,
                                output: OutputTail::of(&text).text(),
                            });
                        }
                    }
                    return;
                }
                call.ended = true;
                let is_error = status == Some("failed");
                let output = output_of(&call.fields);
                events.push(AgentEvent::ToolResult {
                    id,
                    output,
                    is_error,
                });
            }
            _ => events.push(other(&format!("acp_{kind}"), message)),
        }
    }
}

impl Decoder for AcpDecoder {
    fn steer(&mut self, steer: &Steer) -> Option<String> {
        let session = self.session_id.clone()?;
        if !self.run.steer || self.finished || !self.prompting() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.steering.push((id, steer.id.clone()));
        Some(request_line(
            id,
            "session/prompt",
            &json!({
                "sessionId": session,
                "prompt": [{ "type": "text", "text": steer.text }],
            }),
        ))
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return vec![AgentEvent::Other {
                kind: "noise".to_owned(),
                raw: Value::String(line.to_owned()),
            }];
        };
        if self.finished {
            return vec![other("acp_after_result", &message)];
        }
        let id = message.get("id").filter(|id| !id.is_null()).cloned();
        let method = message.get("method").and_then(Value::as_str);
        match (id, method) {
            (Some(id), Some(method)) => {
                let method = method.to_owned();
                self.on_request(&id, &method, &message, &mut events);
            }
            (Some(id), None) => self.on_response(&id, &message, &mut events),
            (None, Some("session/update")) => self.on_update(&message, &mut events),
            (None, _) => events.push(other("acp_notification", &message)),
        }
        events
    }

    fn replies(&mut self) -> Vec<String> {
        std::mem::take(&mut self.replies)
    }
}

fn other(kind: &str, raw: &Value) -> AgentEvent {
    AgentEvent::Other {
        kind: kind.to_owned(),
        raw: raw.clone(),
    }
}

/// The text of a content block.
fn text_of(content: Option<&Value>) -> Option<String> {
    let content = content?;
    (content.get("type").and_then(Value::as_str) == Some("text"))
        .then(|| content.get("text").and_then(Value::as_str))
        .flatten()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// What a finished tool call produced: its text content, a diff's path, else its raw output.
fn output_of(fields: &serde_json::Map<String, Value>) -> String {
    let mut parts = Vec::new();
    for item in fields
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("type").and_then(Value::as_str) {
            Some("content") => {
                if let Some(text) = text_of(item.get("content")) {
                    parts.push(text);
                }
            }
            Some("diff") => {
                if let Some(path) = item.get("path").and_then(Value::as_str) {
                    parts.push(format!("edited {path}"));
                }
            }
            _ => {}
        }
    }
    if !parts.is_empty() {
        return parts.join("\n");
    }
    match fields.get("rawOutput") {
        Some(Value::String(text)) => text.clone(),
        Some(value) if !value.is_null() => value.to_string(),
        _ => String::new(),
    }
}

/// The model a `session/new` result reports as current (`models.currentModelId`).
fn current_model(result: &Value) -> Option<String> {
    result
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A prompt result's token usage, when the agent reports one.
fn usage_of(usage: &Value) -> Option<TokenUsage> {
    let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let input = usage.get("inputTokens").and_then(Value::as_u64)?;
    Some(TokenUsage {
        input,
        output: count("outputTokens"),
        cache_read: count("cachedReadTokens"),
        cache_creation: count("cachedWriteTokens"),
    })
}

#[cfg(test)]
mod tests;
