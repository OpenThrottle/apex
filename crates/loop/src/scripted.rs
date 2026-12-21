//! The scripted driver: an agent that needs no CLI, no network and no model, for running the real
//! plan runner (worktree, commits, the review gate) in a sandbox or a test.
//!
//! Each turn runs `/bin/sh` in the task's worktree. The first turn writes `scripted.txt`; a turn
//! that resumes a session (a review's fix turn) appends one canned line to it. The runner then
//! commits the change and settles the turn as for any driver, so a review round goes back to
//! AWAITING through the normal path. It reads no recording: the shell prints the two lines the
//! decoder below understands, and nothing else leaves the process.
//!
//! **A browsing turn** (plan 01a27bad). A prompt `scripted-browse <url> [<url>…]` on a turn that
//! was given the browser server (a thread with the browser on) runs that server, `ot-mcp
//! --browser`, as an agent would: it calls its `open` tool with each address over MCP, a tab each,
//! and keeps the server, and so the tabs, open for [`BROWSE_HOLD_SECS`] before the turn ends. otd learns the tab as the agent's, so a
//! sandbox has an agent tab to watch with no agent CLI.
//!
//! **A visual turn.** The prompt `scripted-visual` ends the turn with a finished `show_visual`
//! call drawing [`VISUAL_HTML`], so a thread has a visual to attach.
//!
//! **An asking turn** (plan 01a29438). The prompt `scripted-ask` asks to run [`ASK_COMMAND`],
//! waits [`ASK_AGAIN_SECS`], asks again and stays running, so a sandbox has a permission card to
//! answer and a second request for a saved rule to cover. Nothing runs either command.
//! `scripted-push` asks once to run [`PUSH_COMMAND`], for the card that names a push's hooks.
//!
//! **A subagents turn** (OT plan 95d8cd91). The prompt `scripted-subagents` starts two subagents at
//! once, each with its own steps, and ends them: a thread whose agent has subagents of its own.

use std::sync::Arc;

use ot_agents::{
    AgentDriver, AgentEvent, ChatAccess, CommandSpec, Decoder, DriverCapabilities, Outcome,
    RunRequest, Session,
};

/// The file every turn changes, in the task's worktree.
pub const SCRIPTED_FILE: &str = "scripted.txt";

/// The session id every scripted turn reports.
const SESSION: &str = "scripted-session";

/// The one line a review's fix turn adds.
pub const FIX_LINE: &str = "scripted fix for review";

/// What a browsing turn's prompt starts with, before the address.
pub(crate) const BROWSE_PREFIX: &str = "scripted-browse ";

/// What a visual turn's prompt is: the agent draws [`VISUAL_HTML`] with `show_visual`.
pub(crate) const VISUAL_PROMPT: &str = "scripted-visual";

/// What an asking turn's prompt is.
pub(crate) const ASK_PROMPT: &str = "scripted-ask";

/// The command an asking turn asks to run, twice.
pub(crate) const ASK_COMMAND: &str = "cargo test --workspace";

/// What a pushing turn's prompt is.
pub(crate) const PUSH_PROMPT: &str = "scripted-push";

/// The command a pushing turn asks to run.
pub(crate) const PUSH_COMMAND: &str = "git push origin main";

/// How long after its first request an asking turn makes its second.
pub(crate) const ASK_AGAIN_SECS: u32 = 30;

/// What a subagents turn's prompt is.
pub(crate) const SUBAGENTS_PROMPT: &str = "scripted-subagents";

/// The lines a subagents turn prints: two subagents started together, their steps interleaved,
/// then both ended. `subagent <verb> <id> <rest>`; the decoder below reads them.
const SUBAGENT_LINES: &str = "session scripted-session
subagent start folders List the files in this folder
subagent start date Print today's date
subagent tool folders tool-ls ls -la
subagent tool date tool-date date
subagent result folders tool-ls notes.md scripted.txt
subagent result date tool-date Sun Dec 20 2026
subagent text folders Two files: notes.md and scripted.txt.
subagent text date Today is Sunday, December 20, 2026.
subagent end folders
subagent end date
done
";

/// The HTML a visual turn's `show_visual` call carries. A sandbox that wants the call's visual
/// kept (`visual.record`) records this same text.
pub(crate) const VISUAL_HTML: &str =
    "<title>Scripted tabs</title><h1>Tabs</h1><p>Pinned and plain</p>";

/// How long a browsing turn keeps its tab open.
pub(crate) const BROWSE_HOLD_SECS: u32 = 300;

/// `text` in single quotes for `/bin/sh`.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The shell words that start the browser server of `request`, with its environment: `None` when
/// the turn was not given one.
fn browser_server(request: &RunRequest) -> Option<String> {
    let mcp = request.mcp.as_ref()?;
    mcp.included.iter().find_map(|spec| {
        let spec = serde_json::to_value(spec).ok()?;
        let transport = spec.get("transport")?;
        if transport.get("kind")?.as_str()? != "stdio" {
            return None;
        }
        let args: Vec<&str> = transport
            .get("args")?
            .as_array()?
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        if !args.contains(&"--browser") {
            return None;
        }
        let mut words = vec!["env".to_owned()];
        for (name, value) in transport.get("env")?.as_object()? {
            let text = match value.get("kind")?.as_str()? {
                "plain" => quoted(value.get("value")?.as_str()?),
                // The daemon puts the secret in this env var of the agent process.
                _ => format!(
                    "{}\"${}\"",
                    quoted(
                        value
                            .get("prefix")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                    ),
                    value.get("var")?.as_str()?
                ),
            };
            words.push(format!("{name}={text}"));
        }
        words.push(quoted(transport.get("command")?.as_str()?));
        words.extend(args.into_iter().map(quoted));
        Some(words.join(" "))
    })
}

/// The shell of a browsing turn: `open` each of `urls` with the browser server, hold the tabs,
/// then end.
fn browse(server: &str, urls: &[&str]) -> String {
    let message = |value: serde_json::Value| quoted(&value.to_string());
    let initialize = message(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "scripted", "version": "1" }
        }
    }));
    let initialized = message(serde_json::json!({
        "jsonrpc": "2.0", "method": "notifications/initialized"
    }));
    let open: Vec<String> = urls
        .iter()
        .zip(2_u32..)
        .map(|(url, id)| {
            message(serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "open", "arguments": { "url": url } }
            }))
        })
        .collect();
    let open = open.join(" ");
    format!(
        "printf 'session {SESSION}\\n'; \
         {{ printf '%s\\n' {initialize}; sleep 1; printf '%s\\n' {initialized} {open}; \
         sleep {BROWSE_HOLD_SECS}; }} | {server} >/dev/null 2>&1; printf 'done\\n'"
    )
}

/// The scripted driver, answering to `id`.
#[derive(Clone, Copy, Debug)]
pub struct ScriptedDriver {
    id: &'static str,
}

impl ScriptedDriver {
    /// A driver registered under `id` (`claude`, to stand in for the default driver).
    #[must_use]
    pub const fn new(id: &'static str) -> Self {
        Self { id }
    }

    /// As `new`, ready for [`ot_agents::Drivers::with`].
    #[must_use]
    pub fn shared(id: &'static str) -> Arc<dyn AgentDriver> {
        Arc::new(Self::new(id))
    }
}

impl AgentDriver for ScriptedDriver {
    fn id(&self) -> &'static str {
        self.id
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id.to_owned(),
            name: self.id.to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            // It ignores access, so a chat on it may name any (a browsing turn, plan 01a27bad).
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if let Some(urls) = request.prompt.trim().strip_prefix(BROWSE_PREFIX.trim_end()) {
            let server = browser_server(request)
                .ok_or("a scripted browsing turn needs the thread's browser on")?;
            let urls: Vec<&str> = urls.split_whitespace().collect();
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), browse(&server, &urls).into()],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == PUSH_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\npush push-1\\n'; \
                         sleep {BROWSE_HOLD_SECS}; printf 'done\\n'"
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == SUBAGENTS_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf '%s' {}", quoted(SUBAGENT_LINES)).into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == ASK_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\nask ask-1\\n'; sleep {ASK_AGAIN_SECS}; \
                         printf 'ask ask-2\\n'; sleep {BROWSE_HOLD_SECS}; printf 'done\\n'"
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == VISUAL_PROMPT {
            let input = serde_json::json!({ "html": VISUAL_HTML }).to_string();
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\ntool visual-1 %s\\nresult visual-1\\ndone\\n' {}",
                        quoted(&input)
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        let change = if matches!(request.session, Session::Resume(_)) {
            format!("echo '{FIX_LINE}' >> {SCRIPTED_FILE}")
        } else {
            format!("echo 'scripted work' > {SCRIPTED_FILE}")
        };
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("{change}; printf 'session {SESSION}\\ndone\\n'").into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ScriptedDecoder)
    }
}

struct ScriptedDecoder;

impl Decoder for ScriptedDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("session") => vec![AgentEvent::SessionStarted {
                session_id: words.next().unwrap_or_default().to_owned(),
                model: None,
            }],
            Some("subagent") => decode_subagent(line),
            Some("tool") => {
                let id = words.next().unwrap_or_default().to_owned();
                let rest = line.trim_start().splitn(3, char::is_whitespace).nth(2);
                vec![AgentEvent::ToolCall {
                    id,
                    name: "mcp__openthrottle-apex__show_visual".to_owned(),
                    input: rest
                        .and_then(|json| serde_json::from_str(json).ok())
                        .unwrap_or_default(),
                }]
            }
            Some("result") => vec![AgentEvent::ToolResult {
                id: words.next().unwrap_or_default().to_owned(),
                output: "Shown.".to_owned(),
                is_error: false,
            }],
            Some("ask") => vec![AgentEvent::PermissionRequested {
                request_id: words.next().unwrap_or_default().to_owned(),
                tool: "Bash".to_owned(),
                input: serde_json::json!({ "command": ASK_COMMAND }),
                tool_use_id: None,
                description: Some("Run the tests".to_owned()),
                blocked_path: None,
            }],
            Some("push") => vec![AgentEvent::PermissionRequested {
                request_id: words.next().unwrap_or_default().to_owned(),
                tool: "Bash".to_owned(),
                input: serde_json::json!({ "command": PUSH_COMMAND }),
                tool_use_id: None,
                description: Some("Push the branch".to_owned()),
                blocked_path: None,
            }],
            Some("done") => vec![AgentEvent::Finished {
                outcome: Outcome::Success,
                result: Some("scripted turn done".to_owned()),
                cost_usd: None,
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            }],
            _ => Vec::new(),
        }
    }
}

/// One `subagent <verb> <id> <rest>` line of a subagents turn.
fn decode_subagent(line: &str) -> Vec<AgentEvent> {
    let mut words = line.trim().splitn(4, ' ').skip(1);
    let (Some(verb), Some(id)) = (words.next(), words.next()) else {
        return Vec::new();
    };
    let id = id.to_owned();
    let rest = words.next().unwrap_or_default().to_owned();
    let step = |event: AgentEvent| {
        vec![AgentEvent::Subagent {
            id: id.clone(),
            event: Box::new(event),
        }]
    };
    match verb {
        "start" => vec![AgentEvent::SubagentStarted {
            id: id.clone(),
            parent: None,
            call_id: None,
            prompt: Some(rest.clone()),
            title: rest,
        }],
        "tool" => {
            let (call, command) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
            step(AgentEvent::ToolCall {
                id: call.to_owned(),
                name: "Bash".to_owned(),
                input: serde_json::json!({ "command": command }),
            })
        }
        "result" => {
            let (call, output) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
            step(AgentEvent::ToolResult {
                id: call.to_owned(),
                output: output.to_owned(),
                is_error: false,
            })
        }
        "text" => step(AgentEvent::Text(rest)),
        "end" => vec![AgentEvent::SubagentEnded {
            id,
            outcome: ot_agents::SubagentOutcome::Completed,
        }],
        _ => Vec::new(),
    }
}
