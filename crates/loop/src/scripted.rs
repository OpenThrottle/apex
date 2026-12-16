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
