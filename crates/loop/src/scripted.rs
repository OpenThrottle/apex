//! The scripted driver: an agent that needs no CLI, no network and no model, for running the real
//! plan runner (worktree, commits, the review gate) in a sandbox or a test.
//!
//! Each turn runs `/bin/sh` in the task's worktree. The first turn writes `scripted.txt`; a turn
//! that resumes a session (a review's fix turn) appends one canned line to it. The runner then
//! commits the change and settles the turn as for any driver, so a review round goes back to
//! AWAITING through the normal path. It reads no recording: the shell prints the two lines the
//! decoder below understands, and nothing else leaves the process.

use std::sync::Arc;

use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Decoder, DriverCapabilities, Outcome, RunRequest, Session,
};

/// The file every turn changes, in the task's worktree.
pub const SCRIPTED_FILE: &str = "scripted.txt";

/// The session id every scripted turn reports.
const SESSION: &str = "scripted-session";

/// The one line a review's fix turn adds.
pub const FIX_LINE: &str = "scripted fix for review";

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
            access_modes: Vec::new(),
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
