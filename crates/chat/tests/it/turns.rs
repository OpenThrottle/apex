//! Chat turns end to end: the worker, the runner, a replay-backed driver and the store.
//!
//! The driver plays a recording from `fixtures/replays/claude` through `sh`, so the real
//! `process::run` and the real Claude decoder are in the loop; only the CLI is faked.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDecoder;
use ot_agents::codex::CodexDecoder;
use ot_agents::replay::Recording;
use ot_agents::{
    AccountResolver, AgentDriver, AgentEvent, CommandSpec, Decoder, DriverCapabilities,
    DriverTraits, Drivers, Outcome, PermissionDecision, PermissionMode, RunRequest, Session,
    SessionIds, SubagentOutcome,
};
use ot_chat::{ChatConfig, ChatRunner, IssueReader};
use ot_jobs::{Jobs, Worker, WorkerConfig};
use ot_store::domain::{
    AgentAccount, AgentAccountIdentity, AgentSessionEnd, Attachment, AttachmentId, AttachmentMime,
    AutomationDraft, AutomationRunTrigger, AutomationSpec, Chat, ChatAccess, ChatGoal, ChatId,
    ChatSubject, ChatTurn, ChatTurnId, CheckoutKind, CredentialKind, Destination, GoalAction,
    GoalState, Issue, IssueState, IssueSummary, IssueTrackerKind, McpToolset, McpToolsets,
    MisfirePolicy, NewAutomation, NewChat, NewChatTurn, NewCheckout, NewPlan, NewRepository,
    NewTask, PermissionAnswer, PermissionResolvedBy, Question, QuestionAnswers,
    QuestionAttachments, QuestionOption, RESTART_RESUME_PROMPT, SettingKey, SettingsScope,
    TurnStatus, UnattributedReason, UnixMillis, Weekday, Workspace,
};
use ot_store::{QUESTION_DECLINED, Store, StoreError};
use ot_textgen::{FakeGenerator, TextGen, TextKind};
use tokio::sync::watch;

/// One scripted run of the fake CLI.
#[derive(Clone)]
struct Script {
    /// The recorded stdout lines to print.
    lines: Vec<String>,
    /// Sleep this long before printing.
    delay: Duration,
    /// Keep the process alive after printing (a turn that never ends).
    hang: bool,
}

impl Script {
    fn scenario(name: &str) -> anyhow::Result<Self> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/replays/claude")
            .join(format!("{name}.ndjson"));
        Ok(Self {
            lines: Recording::load(&path)?.stdout,
            delay: Duration::ZERO,
            hang: false,
        })
    }

    /// Every stdout line with `from` replaced by `to`: a recording bent to another scenario.
    fn replacing(mut self, from: &str, to: &str) -> Self {
        for line in &mut self.lines {
            *line = line.replace(from, to);
        }
        self
    }

    fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Only the lines up to the first text delta, then hang: a turn caught mid-stream. Returns
    /// the script and the text the deltas so far add up to.
    fn mid_stream(mut self) -> (Self, String) {
        let mut decoder = ClaudeDecoder::default();
        let mut text = String::new();
        let mut keep = 0;
        for (n, line) in self.lines.iter().enumerate() {
            for event in decoder.decode(line) {
                if let AgentEvent::TextDelta(delta) = event {
                    text.push_str(&delta);
                    keep = n + 1;
                }
            }
        }
        self.lines.truncate(keep);
        self.hang = true;
        (self, text)
    }
}

/// A driver that prints the next script and records every request it was given.
#[derive(Debug)]
struct ReplayDriver {
    dir: PathBuf,
    scripts: Mutex<VecDeque<Script>>,
    requests: Mutex<Vec<RunRequest>>,
    runs: Mutex<usize>,
    /// The recordings are Codex's, read by its decoder.
    codex: bool,
}

impl std::fmt::Debug for Script {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Script({} lines)", self.lines.len())
    }
}

impl ReplayDriver {
    fn new(dir: &Path, scripts: Vec<Script>) -> Arc<Self> {
        Arc::new(Self {
            dir: dir.to_owned(),
            scripts: Mutex::new(scripts.into()),
            requests: Mutex::new(Vec::new()),
            runs: Mutex::new(0),
            codex: false,
        })
    }

    fn codex(dir: &Path, scripts: Vec<Script>) -> Arc<Self> {
        Arc::new(Self {
            codex: true,
            ..Arc::into_inner(Self::new(dir, scripts)).expect("a new driver")
        })
    }

    fn requests(&self) -> Vec<RunRequest> {
        self.requests.lock().expect("requests").clone()
    }

    fn pid_file(&self, run: usize) -> PathBuf {
        self.dir.join(format!("run-{run}.pid"))
    }
}

impl AgentDriver for ReplayDriver {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "claude".to_owned(),
            name: "Replay".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 8,
            target_required: false,
            fork: true,
            permission_prompts: false,
            steer: false,
            native_compact: true,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: true,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let run = {
            let mut runs = self.runs.lock().expect("runs");
            *runs += 1;
            *runs
        };
        let script = self
            .scripts
            .lock()
            .expect("scripts")
            .pop_front()
            .ok_or("no script left")?;
        let out = self.dir.join(format!("run-{run}.out"));
        std::fs::write(&out, script.lines.join("\n") + "\n").map_err(|e| e.to_string())?;
        let tail = if script.hang { "exec sleep 30" } else { "true" };
        let shell = format!(
            "cat /proc/$$/winpid > '{pid}' 2>/dev/null || echo $$ > '{pid}'; sleep {delay}; cat '{out}'; {tail}",
            pid = self.pid_file(run).display(),
            delay = script.delay.as_secs_f64(),
            out = out.display(),
        );
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec!["-c".into(), shell.into()],
            cwd: None,
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        if self.codex {
            Box::new(CodexDecoder::default())
        } else {
            Box::new(ClaudeDecoder::default())
        }
    }
}

/// A second CLI, unlike Claude: it assigns its own session id (`stub-<n>`, reported in its first
/// line) and speaks a line format of its own (`session <id>`, `text <text>`, `done`).
#[derive(Debug, Default)]
struct StubDriver {
    requests: Mutex<Vec<RunRequest>>,
    /// The CLI cannot take MCP servers (`DriverCapabilities::mcp` false).
    no_mcp: bool,
    /// The CLI reads nothing outside its working directory.
    no_extra_dirs: bool,
    /// What the next runs print, one entry each, `{session}` standing for the session id; a run
    /// past the end prints a reply. An entry whose last line is `hang` prints the rest and then
    /// keeps running, as a CLI busy on a long turn does.
    outputs: Mutex<VecDeque<String>>,
}

impl StubDriver {
    fn then_print(&self, output: &str) {
        self.outputs
            .lock()
            .expect("outputs")
            .push_back(output.to_owned());
    }
}

impl AgentDriver for StubDriver {
    fn id(&self) -> &'static str {
        "stub"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "stub".to_owned(),
            name: "Stub".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: !self.no_mcp,
            images: false,
            native_subagents: false,
        }
    }

    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            ..DriverTraits::default()
        }
    }

    fn takes_extra_dirs(&self) -> bool {
        !self.no_extra_dirs
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let mut requests = self.requests.lock().expect("requests");
        requests.push(request.clone());
        // The requested id of a new session is only a hint, and this CLI ignores it.
        let session = match &request.session {
            Session::New(_) | Session::Fork { .. } => format!("stub-{}", requests.len()),
            Session::Resume(id) => id.clone(),
        };
        let output = self
            .outputs
            .lock()
            .expect("outputs")
            .pop_front()
            .unwrap_or_else(|| "session {session}\ntext stub reply\ndone".to_owned())
            .replace("{session}", &session);
        let (output, script) = match output.strip_suffix("\nhang") {
            // `{turn}` is the grant the turn's `ot-mcp` finds in its environment.
            Some(output) => (
                output.to_owned(),
                "printf '%s\\n' \"$0\" | sed \"s/{turn}/<$OT_TURN_GRANT>/\"; exec sleep 60",
            ),
            // `{grant}` is what `ot device` would find in the agent's environment.
            None if output.contains("{grant}") => (
                output,
                "printf '%s\\n' \"$0\" | sed \"s/{grant}/<$OT_DEVICES_GRANT>/\"",
            ),
            None => (output, "printf '%s\\n' \"$0\""),
        };
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec!["-c".into(), script.into(), output.into()],
            cwd: None,
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(StubDecoder)
    }
}

struct StubDecoder;

impl Decoder for StubDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        vec![match kind {
            "session" => AgentEvent::SessionStarted {
                session_id: rest.to_owned(),
                model: None,
            },
            "text" => AgentEvent::Text(rest.to_owned()),
            "delta" => AgentEvent::TextDelta(rest.to_owned()),
            "result" => AgentEvent::ToolResult {
                id: "t1".to_owned(),
                output: rest.to_owned(),
                is_error: false,
            },
            "running" => AgentEvent::ToolOutput {
                id: "t1".to_owned(),
                output: rest.to_owned(),
            },
            // `say <id> <text>`: a step of a subagent.
            "say" => {
                let (id, text) = rest.split_once(' ').unwrap_or((rest, ""));
                AgentEvent::Subagent {
                    id: id.to_owned(),
                    event: Box::new(AgentEvent::Text(text.to_owned())),
                }
            }
            "tool" => AgentEvent::ToolCall {
                id: "t1".to_owned(),
                name: rest.to_owned(),
                input: serde_json::json!({}),
            },
            // `child <id> [<parent id>]` and `childend <id>`: a subagent of the CLI's own.
            "child" => {
                let (id, parent) = rest
                    .split_once(' ')
                    .map_or((rest, None), |(id, parent)| (id, Some(parent.to_owned())));
                AgentEvent::SubagentStarted {
                    id: id.to_owned(),
                    parent,
                    call_id: None,
                    title: id.to_owned(),
                    prompt: None,
                }
            }
            "childend" => AgentEvent::SubagentEnded {
                id: rest.to_owned(),
                outcome: SubagentOutcome::Completed,
            },
            "overflow" => AgentEvent::Finished {
                outcome: Outcome::ContextOverflow {
                    message: "Prompt is too long".to_owned(),
                },
                result: None,
                cost_usd: rest.parse().ok(),
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            },
            "done" => AgentEvent::Finished {
                outcome: Outcome::Success,
                result: None,
                cost_usd: rest.parse().ok(),
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            },
            _ => AgentEvent::Other {
                kind: "noise".to_owned(),
                raw: line.into(),
            },
        }]
    }
}

/// A third CLI, one that asks before using a tool and waits on its stdin for the answer. Its
/// stdout lines are `ask <request id> <tool>`, `answer <the stdin line it got>` and `done`; the
/// answers it is given read `allow <id> <input>` or `deny <id> <message or ->`.
#[derive(Debug)]
struct PromptDriver {
    /// How many requests a prompting run makes, one after another.
    asks: usize,
    /// Exit right after the first request, without waiting for its answer or saying `done`.
    exits_on_ask: bool,
    /// The command each request is for, by its place; `ls` past the end. [`ASKS_A_QUESTION`] asks
    /// a clarifying question there instead.
    commands: Vec<&'static str>,
    requests: Mutex<Vec<RunRequest>>,
    /// Every permission answer, as the CLI is given it.
    answers: Arc<Mutex<Vec<String>>>,
}

impl PromptDriver {
    fn new(asks: usize) -> Arc<Self> {
        Arc::new(Self {
            asks,
            exits_on_ask: false,
            commands: Vec::new(),
            requests: Mutex::new(Vec::new()),
            answers: Arc::default(),
        })
    }

    /// A CLI that asks for each of these commands, one after another.
    fn asking(commands: Vec<&'static str>) -> Arc<Self> {
        Arc::new(Self {
            asks: commands.len(),
            exits_on_ask: false,
            commands,
            requests: Mutex::new(Vec::new()),
            answers: Arc::default(),
        })
    }

    /// A CLI that asks once and then exits, as one that crashes mid-prompt does.
    fn exiting() -> Arc<Self> {
        Arc::new(Self {
            asks: 1,
            exits_on_ask: true,
            commands: Vec::new(),
            requests: Mutex::new(Vec::new()),
            answers: Arc::default(),
        })
    }

    fn requests(&self) -> Vec<RunRequest> {
        self.requests.lock().expect("requests").clone()
    }
}

impl AgentDriver for PromptDriver {
    fn id(&self) -> &'static str {
        "prompt"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "prompt".to_owned(),
            name: "Prompt".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: true,
            steer: false,
            native_compact: false,
            allowed_commands: true,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let mut script = String::new();
        if request.permission_prompts {
            script.push_str("IFS= read -r prelude;");
            // Like Claude Code: full access asks no tool prompt, only a clarifying question.
            let ask = if request.permission == PermissionMode::Bypass {
                "question"
            } else {
                "ask"
            };
            if self.exits_on_ask {
                script.push_str(&format!("echo '{ask} req-1 Bash'; exit 0;"));
            }
            for n in 1..=self.asks {
                let command = self.commands.get(n - 1).copied().unwrap_or("ls");
                let ask = if command == ASKS_A_QUESTION {
                    "question"
                } else {
                    ask
                };
                script.push_str(&format!(
                    "echo '{ask} req-{n} Bash {command}'; IFS= read -r a; printf 'answer %s\\n' \"$a\";"
                ));
            }
        }
        script.push_str("echo done");
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec!["-c".into(), script.into()],
            cwd: None,
            env: Vec::new(),
        })
    }

    fn stdin_prelude(&self, request: &RunRequest) -> Vec<String> {
        // One line: the fake CLI reads the next one as an answer.
        vec![format!("prompt {}", request.prompt.replace('\n', " "))]
    }

    fn permission_response(
        &self,
        request_id: &str,
        decision: &PermissionDecision,
    ) -> Option<String> {
        let answer = match decision {
            PermissionDecision::Allow { input } => format!("allow {request_id} {input}"),
            PermissionDecision::Deny { message } => {
                format!("deny {request_id} {}", message.as_deref().unwrap_or("-"))
            }
        };
        self.answers.lock().expect("answers").push(answer.clone());
        Some(answer)
    }

    fn question_response(
        &self,
        request_id: &str,
        _input: &serde_json::Value,
        answers: &QuestionAnswers,
    ) -> Option<String> {
        // What the agent can read of the files an answer names, while the run lasts.
        let read: String = answers
            .values()
            .flat_map(|answer| answer.lines())
            .filter_map(|line| line.strip_prefix("- ")?.rsplit_once(" ("))
            .map(|(path, _)| format!(" read={:?}", std::fs::read_to_string(path).ok()))
            .collect();
        Some(format!(
            "answered {request_id} {}{read}",
            serde_json::to_string(answers).unwrap_or_default()
        ))
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(PromptDecoder)
    }
}

/// In [`PromptDriver::commands`], a clarifying question instead of a command.
const ASKS_A_QUESTION: &str = "?";

/// The question the fake CLI asks under full access.
const COLOR: &str = "Which color?";

struct PromptDecoder;

impl Decoder for PromptDecoder {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let (kind, rest) = line.split_once(' ').unwrap_or((line, ""));
        vec![match kind {
            "ask" => {
                let (id, call) = rest.split_once(' ').unwrap_or((rest, ""));
                let (tool, command) = call.split_once(' ').unwrap_or((call, "ls"));
                AgentEvent::PermissionRequested {
                    request_id: id.to_owned(),
                    tool: tool.to_owned(),
                    input: serde_json::json!({"command": command}),
                    tool_use_id: None,
                    description: Some("wants to run ls".to_owned()),
                    blocked_path: None,
                }
            }
            "question" => {
                let (id, _) = rest.split_once(' ').unwrap_or((rest, ""));
                let questions = vec![Question {
                    question: COLOR.to_owned(),
                    header: Some("Color".to_owned()),
                    options: ["red", "blue"]
                        .map(|label| QuestionOption {
                            label: label.to_owned(),
                            description: None,
                        })
                        .to_vec(),
                    multi_select: false,
                }];
                AgentEvent::QuestionAsked {
                    request_id: id.to_owned(),
                    input: serde_json::json!({"questions": questions}),
                    questions,
                    tool_use_id: None,
                }
            }
            "answer" => AgentEvent::Text(rest.to_owned()),
            "done" => AgentEvent::Finished {
                outcome: Outcome::Success,
                result: None,
                cost_usd: None,
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            },
            _ => AgentEvent::Other {
                kind: "noise".to_owned(),
                raw: line.into(),
            },
        }]
    }
}

struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    jobs: Jobs,
    driver: Arc<ReplayDriver>,
    /// A second replay, of Codex's recordings.
    codex: Arc<ReplayDriver>,
    stub: Arc<StubDriver>,
    prompt: Arc<PromptDriver>,
    steer: Arc<SteerDriver>,
    shutdown: watch::Sender<bool>,
    /// Stands in for the drivers' account probes when set.
    accounts: Option<AccountResolver>,
    /// Stands in for the issue trackers when set.
    issues: Option<IssueReader>,
    /// The runner's text generation (titles); disabled by default.
    textgen: TextGen,
    /// How long an automation turn's request waits for an answer.
    unattended_wait: Duration,
    /// How the browser server runs, when the daemon offers it; none by default.
    browser: Option<ot_agents::mcp::BrowserMcp>,
    /// How agents reach devices, when the daemon offers it; none by default.
    devices: Option<ot_agents::mcp::DevicesMcp>,
    /// How the built-in ot-mcp runs; `ot-mcp` off `PATH` by default.
    builtin: Option<ot_agents::mcp::BuiltinMcp>,
    /// The grants the turns get, as the daemon looks them up.
    turn_grants: ot_agents::turn_grant::TurnGrants,
}

impl Harness {
    async fn new(scripts: Vec<Script>, lease: Duration) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("otd.db")).await?;
        let jobs = Jobs::new(store.pool().clone(), lease);
        let driver = ReplayDriver::new(dir.path(), scripts);
        let codex_dir = dir.path().join("codex");
        std::fs::create_dir_all(&codex_dir)?;
        let codex = ReplayDriver::codex(&codex_dir, Vec::new());
        Ok(Self {
            dir,
            store,
            jobs,
            driver,
            codex,
            stub: Arc::default(),
            prompt: PromptDriver::new(1),
            steer: Arc::default(),
            shutdown: watch::channel(false).0,
            accounts: None,
            issues: None,
            textgen: TextGen::disabled(),
            unattended_wait: ChatConfig::default().unattended_wait,
            browser: None,
            devices: None,
            builtin: None,
            turn_grants: Default::default(),
        })
    }

    fn start_worker(&self) -> tokio::task::JoinHandle<()> {
        let mut runner = ChatRunner::new(
            self.store.clone(),
            Drivers::default()
                .with("claude", self.driver.clone())
                .with("codex", self.codex.clone())
                .with("stub", self.stub.clone())
                .with("prompt", self.prompt.clone())
                .with("steer", self.steer.clone()),
            ChatConfig {
                cancel_poll: Duration::from_millis(20),
                busy_poll: Duration::from_millis(20),
                textgen: self.textgen.clone(),
                unattended_wait: self.unattended_wait,
                mcp: ot_agents::mcp::McpContext {
                    browser: self.browser.clone(),
                    devices: self.devices.clone(),
                    builtin: self.builtin.clone(),
                    turn_grants: self.turn_grants.clone(),
                    ..ot_agents::mcp::McpContext::default()
                },
                ..ChatConfig::default()
            },
        );
        if let Some(accounts) = &self.accounts {
            runner = runner.with_account_resolver(accounts.clone());
        }
        if let Some(issues) = &self.issues {
            runner = runner.with_issue_reader(issues.clone());
        }
        let worker = Worker::new(
            self.jobs.clone(),
            Arc::new(runner),
            WorkerConfig {
                idle_poll: Duration::from_millis(20),
                retry_after: Duration::from_millis(50),
            },
        );
        tokio::spawn(worker.run(self.shutdown.subscribe()))
    }

    async fn chat(
        &self,
        access: ChatAccess,
        targets: Vec<ot_store::domain::CheckoutId>,
    ) -> anyhow::Result<Chat> {
        Ok(self
            .store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: Some("sonnet".to_owned()),
                effort: None,
                access,
                targets,
            })
            .await?)
    }

    /// A chat on the prompting driver.
    async fn prompt_chat(&self, access: ChatAccess) -> anyhow::Result<Chat> {
        Ok(self
            .store
            .create_chat(NewChat {
                id: None,
                title: "p".to_owned(),
                title_set_by_user: true,
                driver: "prompt".to_owned(),
                model: None,
                effort: None,
                access,
                targets: Vec::new(),
            })
            .await?)
    }

    /// The turn a supervised automation on the prompting driver starts now.
    async fn automation_turn(&self, allowed_commands: &[&str]) -> anyhow::Result<ChatTurn> {
        let path = self.dir.path().join("automation");
        std::fs::create_dir_all(&path)?;
        let repository = self
            .store
            .register_repository(NewRepository {
                id: None,
                name: "automation".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        let checkout = self
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let now = UnixMillis::now();
        let automation = self
            .store
            .create_automation(
                NewAutomation {
                    id: None,
                    draft: AutomationDraft {
                        name: "Nightly audit".to_owned(),
                        prompt: "look".to_owned(),
                        driver: "prompt".to_owned(),
                        model: None,
                        effort: None,
                        access: ChatAccess::Supervised,
                        destination: Destination::NewChat,
                        when_busy: Default::default(),
                        compact_between_runs: true,
                        workspace: Workspace::Checkout {
                            repository_id: repository.id,
                            checkout_id: checkout.id,
                        },
                        spec: AutomationSpec::AtTime {
                            time: "09:00".to_owned(),
                            weekdays: Weekday::WEEKDAYS.to_vec(),
                        },
                        timezone: "UTC".to_owned(),
                        misfire: MisfirePolicy::RunOnce,
                        action: Default::default(),
                        overlap: Default::default(),
                        if_interrupted: Default::default(),
                        agent_access: Default::default(),
                        timeout_minutes: 15,
                        notify_on_success: false,
                        allowed_commands: allowed_commands.iter().map(|&c| c.to_owned()).collect(),
                        keep_worktrees: 5,
                        keep_days: None,
                        tags: Vec::new(),
                    },
                    enabled: true,
                    imported_cron: None,
                    idempotency_key: None,
                },
                now,
            )
            .await?;
        let fired = self
            .store
            .fire_automation(automation.id, AutomationRunTrigger::RunNow, now, now)
            .await?;
        Ok(fired.turn)
    }

    /// Who decided a request, and how long after it was recorded.
    async fn decided(
        &self,
        turn: ChatTurnId,
        request_id: &str,
    ) -> anyhow::Result<(PermissionResolvedBy, Duration)> {
        let request = self
            .store
            .get_permission_request(turn, request_id)
            .await?
            .context("the request")?;
        let by = request.decided_by.context("undecided")?;
        let at = request.decided_at.context("undecided")?;
        let waited = u64::try_from(at.0 - request.requested_at.0)?;
        Ok((by, Duration::from_millis(waited)))
    }

    /// Wait for the turn's oldest unanswered permission request.
    async fn wait_pending(
        &self,
        turn: ChatTurnId,
    ) -> anyhow::Result<ot_store::domain::PermissionRequest> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(request) = self.store.pending_permission_request(turn).await? {
                return Ok(request);
            }
            ensure!(Instant::now() < deadline, "no permission request arrived");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The `text` events the turn stored, in order.
    async fn texts(&self, chat: ChatId) -> anyhow::Result<Vec<String>> {
        Ok(self
            .store
            .chat_events_after(chat, 0, 10_000)
            .await?
            .into_iter()
            .filter(|event| event.kind == "text")
            .filter_map(|event| event.payload["text"].as_str().map(str::to_owned))
            .collect())
    }

    /// A chat on the stub driver, with the CLI's own model.
    async fn stub_chat(&self) -> anyhow::Result<Chat> {
        Ok(self
            .store
            .create_chat(NewChat {
                id: None,
                title: "s".to_owned(),
                title_set_by_user: true,
                driver: "stub".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?)
    }

    async fn send(&self, chat: &Chat, prompt: &str) -> Result<ChatTurn, StoreError> {
        self.store
            .send_chat_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: prompt.to_owned(),
                model: chat.model.clone(),
                effort: chat.effort.clone(),
                access: chat.access,
                targets: chat.targets.clone(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            })
            .await
    }

    /// Turn Settings › Threads' "Continue threads after a restart" on or off.
    async fn continue_after_restart(&self, on: bool) -> anyhow::Result<()> {
        self.store
            .set_setting(
                SettingsScope::Global,
                SettingKey::ChatContinueAfterRestart,
                &serde_json::Value::Bool(on),
            )
            .await?;
        Ok(())
    }

    /// A chat whose turn one was claimed by an otd that died while it ran; the lease has expired.
    async fn killed_mid_turn(&self, chat: &Chat, prompt: &str) -> anyhow::Result<ChatTurn> {
        let one = self.send(chat, prompt).await?;
        self.jobs
            .claim("dead-otd")
            .await?
            .context("a job to claim")?;
        self.store.start_chat_turn(one.id).await?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        Ok(one)
    }

    async fn status(&self, id: ChatTurnId) -> anyhow::Result<TurnStatus> {
        Ok(self
            .store
            .get_chat_turn(id)
            .await?
            .context("turn gone")?
            .status)
    }

    async fn wait_status(&self, id: ChatTurnId, want: TurnStatus) -> anyhow::Result<ChatTurn> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let turn = self.store.get_chat_turn(id).await?.context("turn gone")?;
            if turn.status == want {
                return Ok(turn);
            }
            ensure!(
                Instant::now() < deadline,
                "turn stuck {}, wanted {want}",
                turn.status
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The turn once the background probe has stamped its account.
    async fn wait_account(&self, id: ChatTurnId) -> anyhow::Result<ChatTurn> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let turn = self.store.get_chat_turn(id).await?.context("turn gone")?;
            if turn.agent_account.is_some() {
                return Ok(turn);
            }
            ensure!(Instant::now() < deadline, "the turn never got its account");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn kinds(&self, chat: ChatId) -> anyhow::Result<Vec<String>> {
        Ok(self
            .store
            .chat_events_after(chat, 0, 10_000)
            .await?
            .into_iter()
            .map(|event| event.kind)
            .collect())
    }

    async fn stop(self, worker: tokio::task::JoinHandle<()>) -> anyhow::Result<()> {
        self.shutdown.send(true)?;
        tokio::time::timeout(Duration::from_secs(10), worker).await??;
        Ok(())
    }
}

/// Whether the process still runs; one that ended and is not reaped yet does not.
fn alive(pid: &str) -> anyhow::Result<bool> {
    if cfg!(windows) {
        return Ok(ot_platform::process::is_running(pid.parse()?));
    }
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()?;
    let stat = String::from_utf8_lossy(&out.stdout);
    Ok(out.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z'))
}

async fn wait_for_pid(file: &Path) -> anyhow::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(pid) = std::fs::read_to_string(file)
            && !pid.trim().is_empty()
        {
            return Ok(pid.trim().to_owned());
        }
        ensure!(Instant::now() < deadline, "the agent never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Wait until the hub holds buffered text for the chat; returns it.
async fn wait_for_buffer(store: &Store, chat: ChatId) -> anyhow::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(buffered) = store.join_chat(chat).await.buffered {
            return Ok(buffered.text);
        }
        ensure!(Instant::now() < deadline, "no deltas arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

const FIXTURE_SESSION: &str = "00000000-0000-4000-8000-000000000001";

/// A chat not named by the user, on the stub driver.
async fn unnamed_stub_chat(h: &Harness) -> anyhow::Result<Chat> {
    Ok(h.store
        .create_chat(NewChat {
            id: None,
            title: "New chat".to_owned(),
            title_set_by_user: false,
            driver: "stub".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?)
}

async fn wait_title(h: &Harness, chat: ChatId, want: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let title = h.store.get_chat(chat).await?.context("chat gone")?.title;
        if title == want {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "title stuck at {title:?}, wanted {want:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_first_turn_names_the_chat_and_a_users_title_stays() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let fake = Arc::new(FakeGenerator::new([
        Ok("\"Daemon start-up\"".to_owned()),
        Ok("Never used".to_owned()),
    ]));
    h.textgen = TextGen::new(fake.clone());
    let worker = h.start_worker();

    let chat = unnamed_stub_chat(&h).await?;
    let turn = h.send(&chat, "why won't otd start").await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    wait_title(&h, chat.id, "Daemon start-up").await?;
    let prompts = fake.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].kind, TextKind::Title);
    assert!(prompts[0].user.starts_with("why won't otd start"));
    assert!(prompts[0].user.contains("stub reply"));

    // A later turn never renames it.
    let second = h.send(&chat, "and now?").await?;
    h.wait_status(second.id, TurnStatus::Completed).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fake.prompts().len(), 1);

    // A chat the user named keeps its name.
    let named = h.stub_chat().await?;
    let turn = h.send(&named, "hello").await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        h.store.get_chat(named.id).await?.context("chat")?.title,
        "s"
    );

    h.stop(worker).await
}

#[tokio::test]
async fn two_turns_resume_the_first_ones_session() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![
            Script::scenario("resume.turn-1")?,
            Script::scenario("resume.turn-2")?,
        ],
        Duration::from_secs(30),
    )
    .await?;
    let worker = h.start_worker();

    // Two targets: the first is the cwd, the rest are extra directories.
    let (first, second) = (h.dir.path().join("one"), h.dir.path().join("two"));
    std::fs::create_dir_all(&first)?;
    std::fs::create_dir_all(&second)?;
    let repository = h
        .store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let mut targets = Vec::new();
    // A repository has one primary checkout, so the second folder is a worktree of it.
    for (path, kind) in [
        (&first, CheckoutKind::Primary),
        (&second, CheckoutKind::Worktree),
    ] {
        let checkout = h
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind,
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        targets.push(checkout.id);
    }
    let chat = h.chat(ChatAccess::FullAccess, targets).await?;

    let one = h.send(&chat, "Remember the code word: heron.").await?;
    let done = h.wait_status(one.id, TurnStatus::Completed).await?;
    assert!(done.started_at.is_some() && done.finished_at.is_some());
    let after_one = h.store.get_chat(chat.id).await?.context("chat")?;
    assert_eq!(
        after_one.resume_session_id.as_deref(),
        Some(FIXTURE_SESSION)
    );

    let two = h.send(&chat, "What was the code word?").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;

    let requests = h.driver.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].session, Session::New(chat.id.as_uuid()));
    assert_eq!(
        requests[1].session,
        Session::Resume(FIXTURE_SESSION.to_owned())
    );
    assert_eq!(requests[0].prompt, "Remember the code word: heron.");
    assert_eq!(requests[0].cwd.as_deref(), Some(first.as_path()));
    assert_eq!(requests[0].add_dirs, [second]);
    assert_eq!(requests[0].permission, PermissionMode::Bypass);
    assert_eq!(requests[0].model.as_deref(), Some("sonnet"));
    assert!(requests[0].partial);

    // Complete events are stored; deltas never are. The title was the user's and stays.
    let kinds = h.kinds(chat.id).await?;
    for kind in ["sessionStarted", "text", "finished", "turnUpdated"] {
        assert!(kinds.iter().any(|k| k == kind), "{kind} in {kinds:?}");
    }
    assert!(
        !kinds.iter().any(|k| k.to_lowercase().contains("delta")),
        "{kinds:?}"
    );
    let events = h.store.chat_events_after(chat.id, 0, 10_000).await?;
    let text = events
        .iter()
        .find(|e| e.kind == "text")
        .context("text event")?;
    assert_eq!(text.payload["kind"], "text");
    assert!(text.payload["text"].is_string());
    let finished = events
        .iter()
        .find(|e| e.kind == "finished")
        .context("finished")?;
    assert_eq!(finished.payload["outcome"]["status"], "success");
    // The numbers the session drawer reads ride in the same payload (OT plan 180bae08).
    assert!(finished.payload["usage"]["input"].is_u64());
    assert!(finished.payload["lastCallUsage"]["cacheRead"].is_u64());
    assert_eq!(finished.payload["contextWindow"], 1_000_000);
    assert!(
        serde_json::from_value::<ot_store::domain::ChatAgentEvent>(finished.payload.clone())
            .is_ok_and(|event| matches!(
                event,
                ot_store::domain::ChatAgentEvent::Finished {
                    usage: Some(_),
                    last_call_usage: Some(_),
                    context_window: Some(1_000_000),
                    ..
                }
            ))
    );
    assert_eq!(after_one.title, "t");
    assert!(
        h.store
            .get_chat(chat.id)
            .await?
            .context("chat")?
            .title_set_by_user
    );

    h.stop(worker).await
}

/// A second driver beside Claude runs a chat end to end, and the conversation resumes by the id
/// its CLI reported, not the one the chat asked for.
#[tokio::test]
async fn a_second_driver_runs_turns_and_resumes_by_the_cli_assigned_id() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;

    let one = h.send(&chat, "hello").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    let stored = h.store.get_chat(chat.id).await?.context("chat")?;
    assert_eq!(stored.resume_session_id.as_deref(), Some("stub-1"));

    let two = h.send(&chat, "again").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].session, Session::New(chat.id.as_uuid()));
    assert_eq!(requests[1].session, Session::Resume("stub-1".to_owned()));
    assert!(h.driver.requests().is_empty(), "claude never ran");

    let events = h.store.chat_events_after(chat.id, 0, 10_000).await?;
    let texts: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "text")
        .map(|e| e.payload["text"].clone())
        .collect();
    assert_eq!(texts, ["stub reply", "stub reply"]);
    let finished = events
        .iter()
        .filter(|e| e.kind == "finished")
        .collect::<Vec<_>>();
    assert_eq!(finished.len(), 2);
    assert_eq!(finished[0].payload["outcome"]["status"], "success");

    h.stop(worker).await
}

/// `/clear` begins a fresh session: the next turn starts a new CLI session instead of resuming,
/// and the turn after that resumes the new one.
#[tokio::test]
async fn after_a_clear_the_next_turn_starts_a_new_session() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;

    let one = h.send(&chat, "hello").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    let (ended, started) = h
        .store
        .begin_agent_session(chat.id, AgentSessionEnd::Cleared, false, None)
        .await?;
    assert_eq!(ended.session_id.as_deref(), Some("stub-1"));
    assert_eq!(started.after_turn_seq, one.seq);

    let two = h.send(&chat, "fresh").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    let three = h.send(&chat, "again").await?;
    h.wait_status(three.id, TurnStatus::Completed).await?;

    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].session, Session::New(chat.id.as_uuid()));
    assert!(
        matches!(requests[1].session, Session::New(id) if id != chat.id.as_uuid()),
        "{:?}",
        requests[1].session
    );
    assert_eq!(requests[2].session, Session::Resume("stub-2".to_owned()));
    let sessions = h.store.agent_sessions(chat.id).await?;
    assert_eq!(
        sessions
            .iter()
            .map(|s| s.session_id.as_deref())
            .collect::<Vec<_>>(),
        [Some("stub-1"), Some("stub-2")]
    );
    let kinds = h.kinds(chat.id).await?;
    assert!(
        kinds.iter().any(|k| k == "agentSessionStarted"),
        "{kinds:?}"
    );

    h.stop(worker).await
}

/// A restart resumes the same driver session in the next turn's new process, under a new
/// session row that carries the id.
#[tokio::test]
async fn after_a_restart_the_next_turn_resumes_the_same_session() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;

    let one = h.send(&chat, "hello").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    let (ended, started) = h
        .store
        .begin_agent_session(chat.id, AgentSessionEnd::Restarted, true, None)
        .await?;
    assert_eq!(ended.end_reason, Some(AgentSessionEnd::Restarted));
    assert_eq!(started.session_id.as_deref(), Some("stub-1"));

    let two = h.send(&chat, "after the restart").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].session, Session::Resume("stub-1".to_owned()));
    assert_eq!(h.store.agent_sessions(chat.id).await?.len(), 2);

    h.stop(worker).await
}

fn compact_turn(chat: &Chat, prompt: &str) -> NewChatTurn {
    NewChatTurn {
        chat_id: chat.id,
        prompt: prompt.to_owned(),
        model: chat.model.clone(),
        effort: chat.effort.clone(),
        access: chat.access,
        targets: chat.targets.clone(),
        enqueue: true,
        subject: None,
        attachments: Vec::new(),
    }
}

/// Native compaction with the recorded Claude stream: the `/compact` turn stores a `compacted`
/// event, the session ends `compacted` and the next one carries the same driver session and the
/// CLI's summary, which the next turn resumes (and is not reseeded with).
#[tokio::test]
async fn a_native_compaction_goes_on_under_the_same_session() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![
            Script::scenario("compact.turn-1")?,
            Script::scenario("compact.turn-2")?,
            Script::scenario("compact.turn-3")?,
        ],
        Duration::from_secs(30),
    )
    .await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;

    // Nothing to compact before a session exists.
    assert!(matches!(
        h.store
            .send_compact_turn(compact_turn(&chat, "/compact"))
            .await,
        Err(StoreError::Invalid(_))
    ));
    let one = h.send(&chat, "Remember the code word: heron.").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    let compact = h
        .store
        .send_compact_turn(compact_turn(&chat, "/compact"))
        .await?;
    h.wait_status(compact.id, TurnStatus::Completed).await?;

    let sessions = h.store.agent_sessions(chat.id).await?;
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert_eq!(sessions[0].end_reason, Some(AgentSessionEnd::Compacted));
    assert_eq!(sessions[0].compact_turn_seq, Some(compact.seq));
    assert_eq!(sessions[1].after_turn_seq, compact.seq);
    assert_eq!(sessions[1].session_id.as_deref(), Some(FIXTURE_SESSION));
    assert!(
        sessions[1]
            .summary
            .as_deref()
            .is_some_and(|summary| summary.contains("heron"))
    );
    let kinds = h.kinds(chat.id).await?;
    assert!(kinds.iter().any(|k| k == "compacted"), "{kinds:?}");

    let three = h.send(&chat, "What was the code word?").await?;
    h.wait_status(three.id, TurnStatus::Completed).await?;
    let requests = h.driver.requests();
    assert_eq!(requests[1].prompt, "/compact");
    assert_eq!(
        requests[1].session,
        Session::Resume(FIXTURE_SESSION.to_owned())
    );
    assert_eq!(
        requests[2].session,
        Session::Resume(FIXTURE_SESSION.to_owned())
    );
    assert_eq!(requests[2].append_system_prompt, None);

    h.stop(worker).await
}

/// A driver that cannot compact: the compaction turn's answer becomes the summary, and the next
/// turn starts a new session seeded with it.
#[tokio::test]
async fn without_native_compaction_the_summary_seeds_a_new_session() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;

    let one = h.send(&chat, "hello").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    let compact = h
        .store
        .send_compact_turn(compact_turn(&chat, ot_chat::SUMMARY_PROMPT))
        .await?;
    h.wait_status(compact.id, TurnStatus::Completed).await?;
    let sessions = h.store.agent_sessions(chat.id).await?;
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert_eq!(sessions[1].session_id, None);
    assert_eq!(sessions[1].summary.as_deref(), Some("stub reply"));

    let three = h.send(&chat, "carry on").await?;
    h.wait_status(three.id, TurnStatus::Completed).await?;
    let four = h.send(&chat, "and again").await?;
    h.wait_status(four.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[1].session, Session::Resume("stub-1".to_owned()));
    assert!(matches!(requests[2].session, Session::New(_)));
    assert!(
        requests[2]
            .append_system_prompt
            .as_deref()
            .is_some_and(|system| system.contains("stub reply")),
        "{:?}",
        requests[2].append_system_prompt
    );
    // Seeded once: the session's next turn resumes it with no seed.
    assert_eq!(requests[3].session, Session::Resume("stub-3".to_owned()));
    assert_eq!(requests[3].append_system_prompt, None);

    h.stop(worker).await
}

/// A thread with one finished turn (session `stub-1`), ready for a second that overflows.
async fn thread_with_one_turn(h: &Harness) -> anyhow::Result<Chat> {
    let chat = h.stub_chat().await?;
    let one = h.send(&chat, "first question").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    Ok(chat)
}

#[tokio::test]
async fn an_overflow_before_any_tool_is_answered_in_a_fresh_session() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = thread_with_one_turn(&h).await?;

    h.stub
        .then_print("session {session}\ntext thinking\noverflow 0.5");
    let two = h.send(&chat, "second question").await?;
    let done = h.wait_status(two.id, TurnStatus::Completed).await?;
    assert_eq!(done.outcome, None);

    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert_eq!(requests[1].session, Session::Resume("stub-1".to_owned()));
    assert!(matches!(requests[2].session, Session::New(_)));
    // The same prompt, with the thread's history ahead of it in the system prompt.
    assert_eq!(requests[2].prompt, "second question");
    assert!(
        requests[2]
            .append_system_prompt
            .as_deref()
            .is_some_and(|system| system.contains("first question")),
        "{:?}",
        requests[2].append_system_prompt
    );
    let sessions = h.store.agent_sessions(chat.id).await?;
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert_eq!(sessions[0].end_reason, Some(AgentSessionEnd::ContextFull));
    // The fresh session begins right before the turn that was run again.
    assert_eq!(sessions[1].after_turn_seq, two.seq - 1);
    assert_eq!(sessions[1].session_id.as_deref(), Some("stub-3"));
    h.stop(worker).await
}

#[tokio::test]
async fn both_attempts_of_a_retried_turn_are_billed() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = thread_with_one_turn(&h).await?;
    h.stub.then_print("session {session}\noverflow 0.5");
    h.stub.then_print("session {session}\ntext ok\ndone 0.25");
    let two = h.send(&chat, "second question").await?;
    let done = h.wait_status(two.id, TurnStatus::Completed).await?;
    assert_eq!(done.cost_usd, Some(0.75));
    h.stop(worker).await
}

#[tokio::test]
async fn a_second_overflow_fails_the_turn_and_is_not_retried_again() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = thread_with_one_turn(&h).await?;
    h.stub.then_print("session {session}\noverflow");
    h.stub.then_print("session {session}\noverflow");
    let two = h.send(&chat, "second question").await?;
    let failed = h.wait_status(two.id, TurnStatus::Failed).await?;
    assert!(
        failed
            .outcome
            .as_deref()
            .is_some_and(|text| text.contains("full again")),
        "{:?}",
        failed.outcome
    );
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 3, "once at most: {requests:?}");
    h.stop(worker).await
}

#[tokio::test]
async fn a_turn_that_changed_something_is_not_sent_again() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = thread_with_one_turn(&h).await?;
    h.stub.then_print("session {session}\ntool Edit\noverflow");
    let two = h.send(&chat, "second question").await?;
    let failed = h.wait_status(two.id, TurnStatus::Failed).await?;
    assert!(
        failed
            .outcome
            .as_deref()
            .is_some_and(|text| text.contains("not sent again")),
        "{:?}",
        failed.outcome
    );
    assert_eq!(h.stub.requests.lock().expect("requests").len(), 2);
    // A fresh session waits, after the failed turn, and the next message runs in it with history.
    let sessions = h.store.agent_sessions(chat.id).await?;
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert_eq!(sessions[0].end_reason, Some(AgentSessionEnd::ContextFull));
    assert_eq!(sessions[1].after_turn_seq, two.seq);
    let three = h.send(&chat, "third question").await?;
    h.wait_status(three.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert!(matches!(requests[2].session, Session::New(_)));
    assert!(
        requests[2]
            .append_system_prompt
            .as_deref()
            .is_some_and(|system| system.contains("first question")),
        "{:?}",
        requests[2].append_system_prompt
    );
    h.stop(worker).await
}

#[tokio::test]
async fn a_cancel_during_the_retry_stops_it_and_the_turn_ends_cancelled() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = thread_with_one_turn(&h).await?;
    h.stub.then_print("session {session}\noverflow 0.5");
    h.stub.then_print("session {session}\ntext retrying\nhang");
    let two = h.send(&chat, "second question").await?;

    // The retry is running in its fresh session.
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.stub.requests.lock().expect("requests").len() < 3 {
        ensure!(Instant::now() < deadline, "the turn was never retried");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(matches!(
        h.stub.requests.lock().expect("requests")[2].session,
        Session::New(_)
    ));

    h.store
        .request_chat_cancel(chat.id)
        .await?
        .context("a turn in flight")?;
    let done = h.wait_status(two.id, TurnStatus::Cancelled).await?;
    assert!(done.finished_at.is_some());
    // Cancelled, not failed: no overflow text, and the first attempt is still billed.
    assert_eq!(done.outcome, None);
    assert_eq!(done.cost_usd, Some(0.5));
    // Nothing was tried a third time.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.stub.requests.lock().expect("requests").len(), 3);
    h.stop(worker).await
}

#[tokio::test]
async fn a_read_only_tool_before_the_overflow_still_allows_the_retry() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = thread_with_one_turn(&h).await?;
    h.stub.then_print("session {session}\ntool Read\noverflow");
    let two = h.send(&chat, "second question").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    assert_eq!(h.stub.requests.lock().expect("requests").len(), 3);
    h.stop(worker).await
}

impl Harness {
    /// A plan of three tasks; the ids are the plan's, then each task's in run order.
    async fn plan_of_three(
        &self,
    ) -> anyhow::Result<(ot_store::domain::PlanId, Vec<ot_store::domain::TaskId>)> {
        let plan = self
            .store
            .create_plan(NewPlan {
                title: "Ship the thing".to_owned(),
                author: "a".to_owned(),
                category: "c".to_owned(),
                ..NewPlan::default()
            })
            .await?;
        let mut tasks = Vec::new();
        for (order, title) in ["First", "Second", "Third"].into_iter().enumerate() {
            let mut task = NewTask::new(plan.id, title);
            task.sort_order = Some(i64::try_from(order)?);
            tasks.push(self.store.create_task(task).await?.id);
        }
        Ok((plan.id, tasks))
    }

    async fn send_about(&self, chat: &Chat, subject: ChatSubject) -> Result<ChatTurn, StoreError> {
        self.store
            .send_chat_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: "rewrite this task's description".to_owned(),
                model: chat.model.clone(),
                effort: chat.effort.clone(),
                access: chat.access,
                targets: chat.targets.clone(),
                enqueue: false,
                subject: Some(subject),
                attachments: Vec::new(),
            })
            .await
    }
}

/// The browser server is in a turn's MCP set only when its chat has the browser on, and a new
/// chat has it off.
#[tokio::test]
async fn the_browser_server_runs_only_in_a_chat_with_the_browser_on() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.browser = Some(ot_agents::mcp::BrowserMcp {
        command: ot_platform::shell::sh_here(),
        socket: h.dir.path().join("otd.sock"),
    });
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    assert!(!chat.browser, "off for a new chat");
    let browser_servers = |request: &RunRequest| {
        request.mcp.as_ref().map_or(0, |mcp| {
            mcp.included
                .iter()
                .filter(|server| server.name.as_str() == "browser")
                .count()
        })
    };

    let first = h.send(&chat, "no browser").await?;
    h.wait_status(first.id, TurnStatus::Completed).await?;
    h.store.set_chat_browser(chat.id, true).await?;
    let second = h.send(&chat, "with the browser").await?;
    h.wait_status(second.id, TurnStatus::Completed).await?;
    h.store.set_chat_browser(chat.id, false).await?;
    let third = h.send(&chat, "off again").await?;
    h.wait_status(third.id, TurnStatus::Completed).await?;

    let requests = h.stub.requests.lock().expect("requests").clone();
    let counts: Vec<_> = requests.iter().map(browser_servers).collect();
    assert_eq!(counts, [0, 1, 0]);
    // The turn with the browser is told to use it, the others are not.
    let told: Vec<bool> = requests
        .iter()
        .map(|request| {
            request
                .append_system_prompt
                .as_deref()
                .is_some_and(|prompt| prompt.contains(ot_agents::mcp::BROWSER_SYSTEM_PROMPT))
        })
        .collect();
    assert_eq!(told, [false, true, false]);
    h.stop(worker).await
}

/// A driver that cannot take MCP servers is handed none, even on a chat with the browser on:
/// its CLI's own configuration is left alone, and the agent is not told about a browser.
#[tokio::test]
async fn a_driver_without_mcp_is_handed_no_servers() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.browser = Some(ot_agents::mcp::BrowserMcp {
        command: ot_platform::shell::sh_here(),
        socket: h.dir.path().join("otd.sock"),
    });
    h.stub = Arc::new(StubDriver {
        no_mcp: true,
        ..StubDriver::default()
    });
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    h.store.set_chat_browser(chat.id, true).await?;
    let turn = h.send(&chat, "hello").await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].mcp, None);
    assert!(
        requests[0]
            .append_system_prompt
            .as_deref()
            .is_none_or(|prompt| !prompt.contains(ot_agents::mcp::BROWSER_SYSTEM_PROMPT))
    );
    h.stop(worker).await
}

impl Harness {
    /// A daemon that offers devices, with the setting Agents can use devices at `allowed`.
    async fn with_devices(scripts: Vec<Script>, allowed: bool) -> anyhow::Result<Self> {
        let mut h = Self::new(scripts, Duration::from_secs(30)).await?;
        h.devices = Some(ot_agents::mcp::DevicesMcp {
            command: ot_platform::shell::sh_here(),
            socket: h.dir.path().join("otd.sock"),
            cli: Some("/Applications/Open Throttle/ot".into()),
        });
        h.allow_devices(allowed).await?;
        Ok(h)
    }

    async fn allow_devices(&self, allowed: bool) -> anyhow::Result<()> {
        let key = SettingKey::DevicesAgentsAllowed;
        self.store
            .set_setting(SettingsScope::Global, key, &serde_json::json!(allowed))
            .await?;
        Ok(())
    }

    /// Run a turn that prints its device grant: the request, and the grant between `<` and `>`.
    async fn device_turn(&self, chat: &Chat) -> anyhow::Result<(RunRequest, String)> {
        self.stub
            .then_print("session {session}\ntext {grant}\ndone");
        let turn = self.send(chat, "tap it").await?;
        self.wait_status(turn.id, TurnStatus::Completed).await?;
        let request = self.stub.requests.lock().expect("requests").last().cloned();
        let request = request.expect("the turn's request");
        let said = self.texts(chat.id).await?.pop().unwrap_or_default();
        let (_, grant) = said.split_once('<').expect("a grant");
        let (grant, _) = grant.split_once('>').expect("a grant");
        Ok((request, grant.to_owned()))
    }
}

fn devices_servers(request: &RunRequest) -> usize {
    request.mcp.as_ref().map_or(0, |mcp| {
        let servers = mcp.included.iter();
        servers
            .filter(|server| server.name.as_str() == "devices")
            .count()
    })
}

/// The devices server is in a turn's set only when agents may use devices and the thread's switch is
/// on; so is the grant that `ot device` needs.
#[tokio::test]
async fn devices_need_the_setting_and_the_threads_switch() -> anyhow::Result<()> {
    let h = Harness::with_devices(Vec::new(), false).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    assert!(!chat.devices, "off for a new chat");
    for (allowed, switch) in [(false, false), (true, false), (false, true), (true, true)] {
        h.allow_devices(allowed).await?;
        h.store.set_chat_devices(chat.id, switch).await?;
        let (request, grant) = h.device_turn(&chat).await?;
        let both = allowed && switch;
        let case = format!("allowed {allowed}, switch {switch}");
        assert_eq!(devices_servers(&request), usize::from(both), "{case}");
        assert_eq!(grant.len(), if both { 64 } else { 0 }, "{case}");
        let told = request.append_system_prompt.unwrap_or_default();
        assert_eq!(
            told.contains(ot_agents::mcp::DEVICES_SYSTEM_PROMPT),
            both,
            "{case}"
        );
        assert!(!told.contains("ot' device"), "{case}: it has the tools");
        // The token travels in the environment only.
        if both {
            let mcp = format!("{:?}{told}", request.mcp);
            assert!(!mcp.contains(&grant), "{case}");
        }
    }
    h.stop(worker).await
}

/// A driver that takes no MCP servers is handed none and told of `ot device` instead, with the grant
/// it needs.
#[tokio::test]
async fn a_driver_without_mcp_gets_devices_as_commands() -> anyhow::Result<()> {
    let mut h = Harness::with_devices(Vec::new(), true).await?;
    h.stub = Arc::new(StubDriver {
        no_mcp: true,
        ..StubDriver::default()
    });
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let (request, grant) = h.device_turn(&chat).await?;
    assert_eq!((request.append_system_prompt, grant.as_str()), (None, ""));

    h.store.set_chat_devices(chat.id, true).await?;
    let (request, grant) = h.device_turn(&chat).await?;
    assert_eq!(request.mcp, None);
    assert_eq!(grant.len(), 64);
    let told = request.append_system_prompt.unwrap_or_default();
    let command = format!(
        "'/Applications/Open Throttle/ot' device --socket '{}' list",
        h.dir.path().join("otd.sock").display()
    );
    assert!(told.contains(&command), "{told}");
    h.stop(worker).await
}

/// A chat with the browser on gets nothing when the daemon cannot offer it.
#[tokio::test]
async fn a_daemon_without_a_browser_server_adds_none_even_when_the_chat_asks() -> anyhow::Result<()>
{
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    h.store.set_chat_browser(chat.id, true).await?;
    let turn = h.send(&chat, "hello").await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert!(requests[0].mcp.as_ref().is_none_or(|mcp| {
        mcp.included
            .iter()
            .all(|server| server.name.as_str() != "browser")
    }));
    h.stop(worker).await
}

/// Edit from here on a driver with nothing native: the next turn starts a new session that is
/// told the turns still shown and nothing of the hidden ones. Undo, before a send, brings them
/// back with the session that had them.
#[tokio::test]
async fn an_edit_from_here_hands_the_new_session_only_what_is_left() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let mut turns = Vec::new();
    for n in 1..=5 {
        let turn = h.send(&chat, &format!("request number {n}")).await?;
        h.wait_status(turn.id, TurnStatus::Completed).await?;
        turns.push(turn);
    }
    let seqs = async || -> anyhow::Result<Vec<i64>> {
        let listed = h.store.list_chat_turns(chat.id).await?;
        Ok(listed.iter().map(|turn| turn.seq).collect())
    };
    let before = h.store.agent_sessions(chat.id).await?;

    h.store
        .edit_from_turn(chat.id, turns[2].id, None, None)
        .await?;
    assert_eq!(seqs().await?, [1, 2]);
    assert_eq!(h.store.undoable_edit(chat.id).await?, Some(3));
    let recalled = h.store.recent_sent_prompts(10).await?;
    assert!(!recalled.iter().any(|p| p.ends_with('3')), "{recalled:?}");

    h.store.undo_edit(chat.id).await?;
    assert_eq!(seqs().await?, [1, 2, 3, 4, 5]);
    assert_eq!(h.store.agent_sessions(chat.id).await?, before);
    assert_eq!(h.store.undoable_edit(chat.id).await?, None);

    h.store
        .edit_from_turn(chat.id, turns[2].id, None, None)
        .await?;
    let next = h.send(&chat, "a different third").await?;
    h.wait_status(next.id, TurnStatus::Completed).await?;
    assert_eq!(seqs().await?, [1, 2, next.seq]);
    // The send made the edit final.
    assert!(h.store.undo_edit(chat.id).await.is_err());

    let requests = h.stub.requests.lock().expect("requests").clone();
    let last = requests.last().context("no request")?;
    assert!(
        matches!(last.session, Session::New(_)),
        "{:?}",
        last.session
    );
    let system = last.append_system_prompt.clone().context("no history")?;
    assert!(system.contains("request number 1"), "{system}");
    assert!(system.contains("request number 2"), "{system}");
    for hidden in 3..=5 {
        assert!(
            !system.contains(&format!("request number {hidden}")),
            "{system}"
        );
    }
    assert!(!system.contains("left out here"), "{system}");
    h.stop(worker).await
}

/// A turn about a task tells the agent the plan and the task, with the task's place in run order;
/// a turn about nothing is told nothing.
#[tokio::test]
async fn a_turn_with_a_subject_names_its_plan_and_task_to_the_agent() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let (plan_id, tasks) = h.plan_of_three().await?;

    let plain = h.send(&chat, "hello").await?;
    h.wait_status(plain.id, TurnStatus::Completed).await?;
    let about = h
        .send_about(
            &chat,
            ChatSubject {
                plan_id,
                task_id: Some(tasks[1]),
            },
        )
        .await?;
    assert_eq!(about.subject.and_then(|s| s.task_id), Some(tasks[1]));
    h.wait_status(about.id, TurnStatus::Completed).await?;

    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests[0].append_system_prompt, None);
    let system = requests[1]
        .append_system_prompt
        .clone()
        .context("no system prompt")?;
    assert_eq!(
        system,
        format!(
            "You are working with the user on an OpenThrottle plan. Plan: Ship the thing (id {plan_id}). The user is looking at task 2 of 3: Second (id {}). When they say \"this plan\" or \"this task\" they mean these. Read and change plans and tasks with the OpenThrottle MCP tools (ot-mcp); never ask the user for an id.",
            tasks[1]
        )
    );
    h.stop(worker).await
}

/// A task deleted while its turn waited, or one of another plan, leaves the plan alone; a plan
/// deleted too leaves no prompt.
#[tokio::test]
async fn a_missing_task_falls_back_to_the_plan_and_a_missing_plan_to_nothing() -> anyhow::Result<()>
{
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let (plan_id, tasks) = h.plan_of_three().await?;
    let (_, others) = h.plan_of_three().await?;

    h.store.delete_task(tasks[2]).await?;
    let gone = h
        .send_about(
            &chat,
            ChatSubject {
                plan_id,
                task_id: Some(tasks[2]),
            },
        )
        .await?;
    h.wait_status(gone.id, TurnStatus::Completed).await?;
    let foreign = h
        .send_about(
            &chat,
            ChatSubject {
                plan_id,
                task_id: Some(others[0]),
            },
        )
        .await?;
    h.wait_status(foreign.id, TurnStatus::Completed).await?;
    h.store.delete_plan(plan_id).await?;
    let none = h
        .send_about(
            &chat,
            ChatSubject {
                plan_id,
                task_id: None,
            },
        )
        .await?;
    h.wait_status(none.id, TurnStatus::Completed).await?;

    let requests = h.stub.requests.lock().expect("requests").clone();
    for request in &requests[..2] {
        let system = request
            .append_system_prompt
            .as_deref()
            .context("no system prompt")?;
        assert!(system.contains(&plan_id.to_string()), "{system}");
        assert!(!system.contains("looking at"), "{system}");
    }
    assert_eq!(requests[2].append_system_prompt, None);
    h.stop(worker).await
}

fn max_plan() -> AgentAccountIdentity {
    AgentAccountIdentity {
        provider: "stub".to_owned(),
        external_account_id: "org-1:you@org.com".to_owned(),
        credential_kind: CredentialKind::Subscription,
        email: Some("you@org.com".to_owned()),
        org_id: Some("org-1".to_owned()),
        org_name: Some("Org".to_owned()),
        plan: Some("max".to_owned()),
    }
}

/// A turn records the account its driver reports, and a second turn on the same login reuses the
/// one `agent_accounts` row.
#[tokio::test]
async fn a_turn_records_the_account_it_bills() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.accounts = Some(AccountResolver::fixed(AgentAccount::Identified(max_plan())));
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;

    let one = h.send(&chat, "hello").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    let one = h.wait_account(one.id).await?;
    let two = h.send(&chat, "again").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    let two = h.wait_account(two.id).await?;

    let account = one.agent_account.context("the first turn has no account")?;
    assert_eq!(account.provider, "stub");
    assert_eq!(account.external_account_id, "org-1:you@org.com");
    assert_eq!(account.label(), "Stub (Max): you@org.com");
    assert_eq!(two.agent_account.map(|a| a.id), Some(account.id));
    assert_eq!(h.store.list_agent_accounts().await?.len(), 1);
    // The turn event the apps follow carries it too.
    let events = h.store.chat_events_after(chat.id, 0, 10_000).await?;
    assert!(
        events.iter().any(|e| e.kind == "turnUpdated"
            && e.payload["turn"]["agentAccount"]["email"] == "you@org.com"),
        "no turnUpdated carries the account"
    );

    h.stop(worker).await
}

/// A probe that hangs (a CLI stuck on `--version` or `auth status`) never holds the turn: it
/// starts and finishes while the probe is still out, and gets its account when the probe answers.
#[tokio::test]
async fn a_turn_does_not_wait_on_the_account_probe() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let (release, released) = watch::channel(false);
    h.accounts = Some(AccountResolver::new(move |_| {
        let mut released = released.clone();
        async move {
            let _ = released.wait_for(|go| *go).await;
            AgentAccount::Identified(max_plan())
        }
    }));
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;

    let turn = h.send(&chat, "hello").await?;
    let done = h.wait_status(turn.id, TurnStatus::Completed).await?;
    assert_eq!(done.agent_account, None, "the probe has not answered yet");

    release.send(true)?;
    let stamped = h.wait_account(turn.id).await?;
    assert_eq!(stamped.status, TurnStatus::Completed);
    assert_eq!(
        stamped.agent_account.map(|a| a.label()),
        Some("Stub (Max): you@org.com".to_owned())
    );

    h.stop(worker).await
}

/// An account that cannot be told leaves the turn unattributed and does not stop it.
#[tokio::test]
async fn an_unattributed_account_leaves_the_turn_unattributed_and_runs_it() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.accounts = Some(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::ProbeFailed,
    )));
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;

    let turn = h.send(&chat, "hello").await?;
    let turn = h.wait_status(turn.id, TurnStatus::Completed).await?;
    assert_eq!(turn.agent_account, None);
    assert!(h.store.list_agent_accounts().await?.is_empty());

    h.stop(worker).await
}

#[tokio::test]
async fn cancel_mid_stream_kills_the_agent_and_pauses_the_queue() -> anyhow::Result<()> {
    let (script, _) = Script::scenario("resume.turn-1")?.mid_stream();
    let h = Harness::new(
        vec![script, Script::scenario("resume.turn-2")?],
        Duration::from_secs(30),
    )
    .await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;

    let one = h.send(&chat, "go").await?;
    let queued = h.send(&chat, "then this").await?;
    assert_eq!(queued.job_id, None, "the follow-up waits");
    wait_for_buffer(&h.store, chat.id).await?;
    let pid = wait_for_pid(&h.driver.pid_file(1)).await?;
    assert!(alive(&pid)?);

    h.store
        .request_chat_cancel(chat.id)
        .await?
        .context("a turn in flight")?;
    let done = h.wait_status(one.id, TurnStatus::Cancelled).await?;
    assert!(done.finished_at.is_some());
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid)? {
        ensure!(Instant::now() < deadline, "the agent outlived the cancel");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Cancelled pauses the queue: the follow-up stays queued, without a job.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let waiting = h.store.get_chat_turn(queued.id).await?.context("turn")?;
    assert_eq!((waiting.status, waiting.job_id), (TurnStatus::Queued, None));
    assert_eq!(h.driver.requests().len(), 1);
    // Events from before the kill were kept.
    assert!(
        h.kinds(chat.id)
            .await?
            .iter()
            .any(|k| k == "sessionStarted")
    );

    h.stop(worker).await
}

#[tokio::test]
async fn a_queued_follow_up_runs_after_the_turn_completes() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![
            Script::scenario("resume.turn-1")?.delayed(Duration::from_millis(400)),
            Script::scenario("resume.turn-2")?,
        ],
        Duration::from_secs(30),
    )
    .await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;

    let one = h.send(&chat, "first").await?;
    let two = h.send(&chat, "second").await?;
    assert!(one.job_id.is_some() && two.job_id.is_none());
    assert_eq!(h.status(two.id).await?, TurnStatus::Queued);

    h.wait_status(one.id, TurnStatus::Completed).await?;
    let done = h.wait_status(two.id, TurnStatus::Completed).await?;
    assert!(done.job_id.is_some(), "the runner wrote its job");
    let requests = h.driver.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].prompt, "second");
    assert_eq!(
        requests[1].session,
        Session::Resume(FIXTURE_SESSION.to_owned())
    );

    h.stop(worker).await
}

#[tokio::test]
async fn a_failed_turn_pauses_the_queue_and_send_now_waits_its_turn() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![
            Script::scenario("error")?.delayed(Duration::from_millis(300)),
            Script::scenario("resume.turn-1")?,
        ],
        Duration::from_secs(30),
    )
    .await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;

    let one = h.send(&chat, "fails").await?;
    let two = h.send(&chat, "queued").await?;
    // Send now while the first still runs: its job exists, but it must not run concurrently.
    h.wait_status(one.id, TurnStatus::Running).await?;
    let two = h.store.enqueue_turn_job(two.id).await?;
    let failed = h.wait_status(one.id, TurnStatus::Failed).await?;
    assert!(failed.outcome.is_some());
    let done = h.wait_status(two.id, TurnStatus::Completed).await?;
    assert!(done.started_at >= failed.finished_at, "never concurrent");

    h.stop(worker).await
}

#[tokio::test]
async fn a_late_subscriber_gets_the_deltas_so_far() -> anyhow::Result<()> {
    let (script, expected) = Script::scenario("resume.turn-1")?.mid_stream();
    assert!(!expected.is_empty());
    let h = Harness::new(vec![script], Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    let one = h.send(&chat, "go").await?;

    // The deltas arrive one by one.
    let deadline = Instant::now() + Duration::from_secs(20);
    while wait_for_buffer(&h.store, chat.id).await? != expected {
        ensure!(Instant::now() < deadline, "not every delta arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let join = h.store.join_chat(chat.id).await;
    let buffered = join.buffered.context("buffered text")?;
    assert_eq!(buffered.turn_id, one.id);
    assert_eq!(buffered.text, expected);
    // Nothing was stored for it.
    assert!(!h.kinds(chat.id).await?.iter().any(|k| k == "text"));

    h.store.request_chat_cancel(chat.id).await?;
    h.wait_status(one.id, TurnStatus::Cancelled).await?;
    h.stop(worker).await
}

#[tokio::test]
async fn an_expired_lease_mid_turn_interrupts_it_and_the_next_send_resumes() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![
            Script::scenario("resume.turn-1")?,
            Script::scenario("resume.turn-2")?,
        ],
        Duration::from_millis(300),
    )
    .await?;
    h.continue_after_restart(false).await?;
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    h.store
        .set_chat_resume_session(chat.id, FIXTURE_SESSION)
        .await?;

    // The first otd claims the job and starts the turn, then dies: no heartbeat, no settling.
    let one = h.send(&chat, "lost to a crash").await?;
    let lease = h.jobs.claim("dead-otd").await?.context("a job to claim")?;
    h.store.start_chat_turn(one.id).await?;
    assert_eq!(lease.job.kind, ot_chat::CHAT_TURN_JOB);
    tokio::time::sleep(Duration::from_millis(400)).await;

    // The restarted worker re-claims the expired job and finds its turn RUNNING.
    let worker = h.start_worker();
    let done = h.wait_status(one.id, TurnStatus::Interrupted).await?;
    assert!(done.finished_at.is_some() && done.outcome.is_some());
    assert!(h.driver.requests().is_empty(), "the prompt is never re-run");

    // The conversation goes on from the stored session.
    let two = h.send(&chat, "carry on").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    let requests = h.driver.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].session,
        Session::Resume(FIXTURE_SESSION.to_owned())
    );

    h.stop(worker).await
}

#[tokio::test]
async fn a_turn_cancelled_before_it_started_is_a_no_op() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_secs(30),
    )
    .await?;
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    let one = h.send(&chat, "never mind").await?;
    h.store.request_chat_cancel(chat.id).await?;
    assert_eq!(h.status(one.id).await?, TurnStatus::Cancelled);
    let worker = h.start_worker();
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.jobs.has_queued(ot_chat::CHAT_TURN_JOB).await? {
        ensure!(Instant::now() < deadline, "the job was never claimed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(h.driver.requests().is_empty());
    assert_eq!(h.status(one.id).await?, TurnStatus::Cancelled);
    h.stop(worker).await
}

#[tokio::test]
async fn an_allowed_request_reaches_the_agent_with_its_own_input() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "list").await?;

    let request = h.wait_pending(one.id).await?;
    assert_eq!(
        (request.request_id.as_str(), request.tool.as_str()),
        ("req-1", "Bash")
    );
    // Waiting on the user: the turn is still running.
    assert_eq!(h.status(one.id).await?, TurnStatus::Running);
    h.store
        .answer_permission_request(
            one.id,
            "req-1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;

    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(
        h.texts(chat.id).await?,
        ["allow req-1 {\"command\":\"ls\"}"]
    );
    let kinds = h.kinds(chat.id).await?;
    assert_eq!(
        kinds.iter().filter(|k| *k == "permissionRequested").count(),
        1,
        "recorded once: {kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|k| *k == "permissionResolved").count(),
        1
    );
    let sent = h.prompt.requests();
    assert!(sent[0].permission_prompts);
    h.stop(worker).await
}

#[tokio::test]
async fn a_request_a_rule_covers_reaches_the_agent_allowed_without_asking() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let spec =
        ot_api::domain::RuleSpec::for_request("Bash", &serde_json::json!({"command": "ls"}), None)
            .ok_or_else(|| anyhow::anyhow!("no rule for ls"))?;
    let rule = h.store.add_chat_rule(chat.id, &spec).await?;
    let one = h.send(&chat, "list").await?;

    // Nobody answers: the agent still gets its allow, and the transcript says a rule did it.
    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(
        h.texts(chat.id).await?,
        ["allow req-1 {\"command\":\"ls\"}"]
    );
    let request = h
        .store
        .get_permission_request(one.id, "req-1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("not recorded"))?;
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Rule));

    // Revoked, the next turn's request waits for the user again.
    h.store.revoke_chat_rule(chat.id, rule.id).await?;
    let two = h.send(&chat, "list again").await?;
    let pending = h.wait_pending(two.id).await?;
    assert_eq!(pending.request_id, "req-1");
    h.store
        .answer_permission_request(
            two.id,
            "req-1",
            PermissionAnswer::Deny { message: None },
            PermissionResolvedBy::User,
        )
        .await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    h.stop(worker).await
}

#[tokio::test]
async fn a_denied_request_reaches_the_agent_with_the_message() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::AutoAcceptEdits).await?;
    let one = h.send(&chat, "list").await?;

    h.wait_pending(one.id).await?;
    h.store
        .answer_permission_request(
            one.id,
            "req-1",
            PermissionAnswer::Deny {
                message: Some("nope".to_owned()),
            },
            PermissionResolvedBy::User,
        )
        .await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(h.texts(chat.id).await?, ["deny req-1 nope"]);
    assert!(h.prompt.requests()[0].permission_prompts);
    h.stop(worker).await
}

#[tokio::test]
async fn an_automation_runs_unanswered_requests_are_refused_and_it_goes_on() -> anyhow::Result<()> {
    const WAIT: Duration = Duration::from_millis(1500);
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.unattended_wait = WAIT;
    h.prompt = PromptDriver::asking(vec![
        "git fetch; git log",
        "gh pr list",
        "ls",
        ASKS_A_QUESTION,
    ]);
    let turn = h.automation_turn(&["ls"]).await?;
    let worker = h.start_worker();
    h.wait_status(turn.id, TurnStatus::Completed).await?;

    // The first waits in full, the next unlisted one not at all, and a listed one still runs.
    let (by, waited) = h.decided(turn.id, "req-1").await?;
    assert_eq!(by, PermissionResolvedBy::Unanswered);
    assert!(waited >= WAIT, "{waited:?}");
    let (by, waited) = h.decided(turn.id, "req-2").await?;
    assert_eq!(by, PermissionResolvedBy::Unanswered);
    assert!(waited < WAIT, "{waited:?}");
    let (by, _) = h.decided(turn.id, "req-3").await?;
    assert_eq!(by, PermissionResolvedBy::Automation);
    let (by, waited) = h.decided(turn.id, "req-4").await?;
    assert_eq!(by, PermissionResolvedBy::Unanswered);
    assert!(waited < WAIT, "{waited:?}");

    let told = h.texts(turn.chat_id).await?;
    assert_eq!(told.len(), 4, "{told:?}");
    for refused in &told[..2] {
        assert!(
            refused.contains("Nobody answered") && refused.contains("Do not retry"),
            "{refused}"
        );
    }
    assert_eq!(told[2], "allow req-3 {\"command\":\"ls\"}");
    assert!(
        told[3].starts_with("deny req-4 No answer came"),
        "{}",
        told[3]
    );
    h.stop(worker).await
}

#[tokio::test]
async fn an_unanswered_question_in_an_automation_run_is_closed_after_the_wait() -> anyhow::Result<()>
{
    const WAIT: Duration = Duration::from_millis(300);
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.unattended_wait = WAIT;
    h.prompt = PromptDriver::asking(vec![ASKS_A_QUESTION]);
    let turn = h.automation_turn(&[]).await?;
    let worker = h.start_worker();
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    let (by, waited) = h.decided(turn.id, "req-1").await?;
    assert_eq!(by, PermissionResolvedBy::Unanswered);
    assert!(waited >= WAIT, "{waited:?}");
    let told = h.texts(turn.chat_id).await?;
    assert!(told[0].starts_with("deny req-1 No answer came"), "{told:?}");
    h.stop(worker).await
}

#[tokio::test]
async fn an_automation_request_the_user_answers_in_time_leaves_the_next_its_full_wait()
-> anyhow::Result<()> {
    const WAIT: Duration = Duration::from_secs(3);
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.unattended_wait = WAIT;
    h.prompt = PromptDriver::new(2);
    let turn = h.automation_turn(&[]).await?;
    let worker = h.start_worker();
    h.wait_pending(turn.id).await?;
    h.store
        .answer_permission_request(
            turn.id,
            "req-1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    assert_eq!(
        h.texts(turn.chat_id).await?[0],
        "allow req-1 {\"command\":\"ls\"}"
    );
    let (by, waited) = h.decided(turn.id, "req-2").await?;
    assert_eq!(by, PermissionResolvedBy::Unanswered);
    assert!(waited >= WAIT, "{waited:?}");
    h.stop(worker).await
}

#[tokio::test]
async fn a_request_in_a_thread_the_user_started_waits_with_no_limit() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.unattended_wait = Duration::from_millis(50);
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "list").await?;
    h.wait_pending(one.id).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(h.store.pending_permission_request(one.id).await?.is_some());
    assert_eq!(h.status(one.id).await?, TurnStatus::Running);
    h.store.request_chat_cancel(chat.id).await?;
    h.wait_status(one.id, TurnStatus::Cancelled).await?;
    h.stop(worker).await
}

#[tokio::test]
async fn cancel_while_a_request_is_pending_denies_it_by_cancel() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "list").await?;
    h.wait_pending(one.id).await?;

    h.store
        .request_chat_cancel(chat.id)
        .await?
        .context("a turn in flight")?;
    h.wait_status(one.id, TurnStatus::Cancelled).await?;
    let request = h
        .store
        .get_permission_request(one.id, "req-1")
        .await?
        .context("the request")?;
    assert_eq!(
        request.answer,
        Some(PermissionAnswer::Deny { message: None })
    );
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Cancel));
    assert!(h.store.pending_permission_request(one.id).await?.is_none());
    assert!(
        h.texts(chat.id).await?.is_empty(),
        "nothing was sent to the agent"
    );
    h.stop(worker).await
}

#[tokio::test]
async fn several_requests_in_one_turn_are_answered_in_turn() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.prompt = PromptDriver::new(2);
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "list").await?;

    h.wait_pending(one.id).await?;
    h.store
        .answer_permission_request(
            one.id,
            "req-1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    let second = h.wait_pending(one.id).await?;
    assert_eq!(second.request_id, "req-2");
    h.store
        .answer_permission_request(
            one.id,
            "req-2",
            PermissionAnswer::Deny { message: None },
            PermissionResolvedBy::User,
        )
        .await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(
        h.texts(chat.id).await?,
        ["allow req-1 {\"command\":\"ls\"}", "deny req-2 -"]
    );
    h.stop(worker).await
}

#[tokio::test]
async fn the_queues_next_turn_starts_only_after_the_prompting_turn_settles() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "first").await?;
    let two = h.send(&chat, "second").await?;

    h.wait_pending(one.id).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.status(two.id).await?, TurnStatus::Queued);
    assert_eq!(h.prompt.requests().len(), 1, "the second has not started");

    h.store
        .answer_permission_request(
            one.id,
            "req-1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    let first = h.wait_status(one.id, TurnStatus::Completed).await?;
    // The second turn asks too.
    h.wait_pending(two.id).await?;
    h.store
        .answer_permission_request(
            two.id,
            "req-1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    let second = h.wait_status(two.id, TurnStatus::Completed).await?;
    assert!(second.started_at >= first.finished_at);
    h.stop(worker).await
}

#[tokio::test]
async fn full_access_still_asks_a_question_and_only_the_user_answers_it() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::FullAccess).await?;
    let one = h.send(&chat, "pick").await?;

    let request = h.wait_pending(one.id).await?;
    assert!(request.is_question());
    assert!(h.prompt.requests()[0].permission_prompts);
    // Full access answers nothing for the user: the turn waits.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(h.status(one.id).await?, TurnStatus::Running);
    // A question is not answered as a tool prompt.
    assert!(
        h.store
            .answer_permission_request(
                one.id,
                "req-1",
                PermissionAnswer::Allow,
                PermissionResolvedBy::User,
            )
            .await
            .is_err()
    );
    h.store
        .answer_question(
            one.id,
            "req-1",
            Some(QuestionAnswers::from([(
                COLOR.to_owned(),
                "blue".to_owned(),
            )])),
        )
        .await?;

    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(
        h.texts(chat.id).await?,
        ["answered req-1 {\"Which color?\":\"blue\"}"]
    );
    let kinds = h.kinds(chat.id).await?;
    assert!(
        !kinds.iter().any(|k| k == "permissionRequested"),
        "{kinds:?}"
    );
    assert_eq!(kinds.iter().filter(|k| *k == "questionAsked").count(), 1);
    assert_eq!(kinds.iter().filter(|k| *k == "questionAnswered").count(), 1);
    h.stop(worker).await
}

#[tokio::test]
async fn an_answers_files_reach_the_agent_and_are_not_the_prompts() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::FullAccess).await?;
    let one = h.send(&chat, "pick").await?;
    h.wait_pending(one.id).await?;

    let mut ids = Vec::new();
    for (name, mime, body) in [
        ("shot.png", AttachmentMime::Png, "pixels"),
        ("notes.md", AttachmentMime::Text, "keep it blue"),
    ] {
        let id = AttachmentId::new_v7();
        let path = h.dir.path().join(id.to_string());
        std::fs::write(&path, body)?;
        let attachment = Attachment {
            id,
            mime,
            byte_size: body.len() as u64,
            file_name: name.to_owned(),
            created_at: UnixMillis::now(),
            turn_id: None,
        };
        h.store
            .insert_attachment(&attachment, &path.to_string_lossy())
            .await?;
        ids.push(id);
    }
    // A file for a question the agent did not ask is refused, and nothing changes.
    let stray = QuestionAttachments::from([("Which size?".to_owned(), ids.clone())]);
    assert!(
        h.store
            .answer_question_with_files(one.id, "req-1", Some(QuestionAnswers::new()), stray)
            .await
            .is_err()
    );
    // No words: the files are the answer.
    h.store
        .answer_question_with_files(
            one.id,
            "req-1",
            Some(QuestionAnswers::new()),
            QuestionAttachments::from([(COLOR.to_owned(), ids.clone())]),
        )
        .await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;

    let folder = h.prompt.requests()[0]
        .add_dirs
        .last()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("no folder was granted"))?;
    let sent = h.texts(chat.id).await?.join("\n");
    let image = folder.join("1").join("shot.png");
    // As the JSON it is in writes a path.
    let image = image.display().to_string().replace('\\', r"\\");
    assert!(sent.contains(&image), "{sent}");
    assert!(sent.contains("notes.md\\n```md\\nkeep it blue"), "{sent}");
    assert!(sent.ends_with("read=Some(\"pixels\")"), "{sent}");
    assert!(!folder.exists(), "staged files last until the turn ends");
    // Kept with the turn, but not sent by its prompt, so a retry does not send them again.
    let turn = h
        .store
        .get_chat_turn(one.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no turn"))?;
    assert!(turn.attachments.is_empty());
    let kept = h.store.get_attachments(&ids).await?;
    assert!(kept.iter().all(|a| a.attachment.turn_id == Some(one.id)));
    let request = h
        .store
        .get_permission_request(one.id, "req-1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no request"))?;
    let files = request.files.unwrap_or_default();
    assert_eq!(files[COLOR].len(), 2);
    h.stop(worker).await
}

#[tokio::test]
async fn a_declined_question_tells_the_agent_no_answer_came() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::FullAccess).await?;
    let one = h.send(&chat, "pick").await?;
    h.wait_pending(one.id).await?;
    h.store.answer_question(one.id, "req-1", None).await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(
        h.texts(chat.id).await?,
        [format!("deny req-1 {QUESTION_DECLINED}")]
    );
    h.stop(worker).await
}

#[tokio::test]
async fn cancel_while_a_question_is_open_resolves_it_unanswered() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::FullAccess).await?;
    let one = h.send(&chat, "pick").await?;
    h.wait_pending(one.id).await?;
    h.store
        .request_chat_cancel(chat.id)
        .await?
        .context("a turn in flight")?;
    h.wait_status(one.id, TurnStatus::Cancelled).await?;
    let request = h
        .store
        .get_permission_request(one.id, "req-1")
        .await?
        .context("the question")?;
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Cancel));
    assert_eq!(request.answers, None);
    let kinds = h.kinds(chat.id).await?;
    assert!(kinds.iter().any(|k| k == "questionAnswered"), "{kinds:?}");
    assert!(
        !kinds.iter().any(|k| k == "permissionResolved"),
        "{kinds:?}"
    );
    h.stop(worker).await
}

#[tokio::test]
async fn a_driver_that_cannot_prompt_never_prompts() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_secs(30),
    )
    .await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    let one = h.send(&chat, "go").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert!(!h.driver.requests()[0].permission_prompts);
    h.stop(worker).await
}

/// OT plan 01a2bf4f: the thread's first repository decides, whatever is set for all of them.
#[tokio::test]
async fn a_repository_can_keep_its_threads_from_continuing_after_a_restart() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_millis(300)).await?;
    h.continue_after_restart(true).await?;
    let folder = tempfile::tempdir()?;
    let repository = h
        .store
        .register_repository(NewRepository {
            name: "quiet".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = h
        .store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: folder.path().to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    h.store
        .set_setting(
            SettingsScope::Repository(repository.id),
            SettingKey::ChatContinueAfterRestart,
            &serde_json::Value::Bool(false),
        )
        .await?;
    let chat = h.chat(ChatAccess::Supervised, vec![checkout.id]).await?;
    h.store
        .set_chat_resume_session(chat.id, FIXTURE_SESSION)
        .await?;
    let one = h.killed_mid_turn(&chat, "lost to a crash").await?;

    let worker = h.start_worker();
    h.wait_status(one.id, TurnStatus::Interrupted).await?;
    // Long enough for a continuation, which is sent with the interruption.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(h.driver.requests().is_empty(), "nothing carries on");
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 1);
    h.stop(worker).await
}

#[tokio::test]
async fn a_restart_with_a_request_pending_interrupts_the_turn_and_the_request() -> anyhow::Result<()>
{
    let h = Harness::new(Vec::new(), Duration::from_millis(300)).await?;
    h.continue_after_restart(false).await?;
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "list").await?;
    // The first otd claims the job, starts the turn and records a request, then dies.
    h.jobs.claim("dead-otd").await?.context("a job to claim")?;
    h.store.start_chat_turn(one.id).await?;
    h.store
        .record_permission_request(one.id, "req-1", "Bash", &serde_json::json!({}), None, None)
        .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let worker = h.start_worker();
    h.wait_status(one.id, TurnStatus::Interrupted).await?;
    let request = h
        .store
        .get_permission_request(one.id, "req-1")
        .await?
        .context("the request")?;
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Interrupted));
    assert!(h.prompt.requests().is_empty(), "the prompt is never re-run");
    h.stop(worker).await
}

#[tokio::test]
async fn a_lost_lease_with_a_request_pending_interrupts_the_turn_and_the_request()
-> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_millis(300)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "list").await?;
    h.wait_pending(one.id).await?;

    // Another otd takes the job over while this worker is still alive: its next heartbeat fails.
    let stolen = sqlx::query(
        "UPDATE jobs SET lease_owner = 'another-otd' WHERE kind = ?1 AND status = 'RUNNING'",
    )
    .bind(ot_chat::CHAT_TURN_JOB)
    .execute(h.store.pool())
    .await?;
    assert_eq!(stolen.rows_affected(), 1);

    let done = h.wait_status(one.id, TurnStatus::Interrupted).await?;
    assert_eq!(
        done.outcome.as_deref(),
        Some("the job's lease was lost while this turn was running")
    );
    let request = h
        .store
        .get_permission_request(one.id, "req-1")
        .await?
        .context("the request")?;
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Interrupted));
    assert_eq!(
        request.answer,
        Some(PermissionAnswer::Deny { message: None })
    );
    assert!(h.store.pending_permission_request(one.id).await?.is_none());
    assert!(
        h.texts(chat.id).await?.is_empty(),
        "nothing was sent to the agent"
    );

    // The stolen lease expires and this worker claims the job again: the settled turn stays put.
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.jobs.has_queued(ot_chat::CHAT_TURN_JOB).await? || running_jobs(&h.store).await? > 0 {
        ensure!(Instant::now() < deadline, "the job was never reclaimed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.status(one.id).await?, TurnStatus::Interrupted);
    assert_eq!(h.prompt.requests().len(), 1, "the prompt is never re-run");
    h.stop(worker).await
}

#[tokio::test]
async fn a_child_that_exits_with_a_request_pending_interrupts_the_request() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.prompt = PromptDriver::exiting();
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let one = h.send(&chat, "list").await?;

    // The agent stopped before finishing, so the turn fails: nothing outside it stopped it, which
    // is what an interrupted turn means. Only the request it left open is interrupted.
    let done = h.wait_status(one.id, TurnStatus::Failed).await?;
    let outcome = done.outcome.unwrap_or_default();
    assert!(
        outcome.starts_with("exited with 0 before finishing"),
        "{outcome}"
    );
    let request = h
        .store
        .get_permission_request(one.id, "req-1")
        .await?
        .context("the request was recorded")?;
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Interrupted));
    assert_eq!(
        request.answer,
        Some(PermissionAnswer::Deny { message: None })
    );
    assert!(h.store.pending_permission_request(one.id).await?.is_none());
    assert_eq!(h.prompt.requests().len(), 1, "the prompt is never re-run");
    h.stop(worker).await
}

/// How many jobs are leased right now.
async fn running_jobs(store: &Store) -> anyhow::Result<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE status = 'RUNNING'")
            .fetch_one(store.pool())
            .await?,
    )
}

/// `tool-use` with its `Read` turned into `gh pr create`, whose output is the pull request.
fn opens_pr(number: u32) -> anyhow::Result<Script> {
    Ok(Script::scenario("tool-use")?
        .replacing(r#""name":"Read""#, r#""name":"Bash""#)
        .replacing(
            r#""file_path":"#,
            r#""command":"gh pr create --fill","file_path":"#,
        )
        .replacing(
            "This file exists so a tool-use scenario has something to read.",
            &format!("https://github.com/acme/app/pull/{number}"),
        ))
}

#[tokio::test]
async fn a_turn_that_opens_a_pr_leaves_it_on_the_chat_until_a_later_one_replaces_it()
-> anyhow::Result<()> {
    let h = Harness::new(
        vec![
            opens_pr(7)?,
            Script::scenario("resume.turn-2")?,
            opens_pr(8)?,
        ],
        Duration::from_secs(30),
    )
    .await?;
    let mut list = h.store.subscribe_chat_list();
    let worker = h.start_worker();
    // A pull request is kept per repository, so the chat works in a registered checkout.
    let folder = h.dir.path().join("pr");
    std::fs::create_dir_all(&folder)?;
    let repository = h
        .store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = h
        .store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: folder.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = h.chat(ChatAccess::Supervised, vec![checkout.id]).await?;
    let pr_url = |n: u32| Some(format!("https://github.com/acme/app/pull/{n}"));
    let stored = || async {
        anyhow::Ok(
            h.store
                .get_chat(chat.id)
                .await?
                .context("the chat is gone")?
                .first_pull_request_url()
                .map(str::to_owned),
        )
    };

    let one = h.send(&chat, "open a pr").await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(stored().await?, pr_url(7));
    // The sidebar heard about it.
    let mut heard = false;
    while let Ok(item) = list.try_recv() {
        if let ot_store::ChatStreamItem::ListChanged(item) = item {
            heard |= item.chat.id == chat.id
                && item.chat.first_pull_request_url().map(str::to_owned) == pr_url(7);
        }
    }
    assert!(
        heard,
        "the chat list delivered the row with its pull request"
    );

    // A turn that opens none leaves it alone.
    let two = h.send(&chat, "anything else?").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;
    assert_eq!(stored().await?, pr_url(7));

    // The latest wins.
    let three = h.send(&chat, "open another").await?;
    h.wait_status(three.id, TurnStatus::Completed).await?;
    assert_eq!(stored().await?, pr_url(8));

    h.stop(worker).await
}

/// A delegated chat never runs with more access than its parent allows at the time the turn
/// starts, whatever the turn was sent with (plan 01a2344c).
#[tokio::test]
async fn a_delegated_turn_runs_under_its_parents_access() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let parent = h.stub_chat().await?;
    let child = h
        .store
        .create_child_chat(
            NewChat {
                id: None,
                title: "child".to_owned(),
                title_set_by_user: true,
                driver: "stub".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::FullAccess,
                targets: Vec::new(),
            },
            parent.id,
        )
        .await?;
    let turn = h.send(&child, "go").await?;
    assert_eq!(turn.access, ChatAccess::FullAccess);
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].permission,
        PermissionMode::from(ChatAccess::Supervised)
    );
    h.stop(worker).await
}

/// The built-in ot-mcp serves every toolset in a thread, the core only in a delegated chat, and
/// what the delegation gave a child besides (plan 01a28f12): `--toolsets` in its arguments.
#[tokio::test]
async fn a_delegated_chat_gets_the_core_ot_tools_and_a_thread_gets_every_one() -> anyhow::Result<()>
{
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.builtin = Some(ot_agents::mcp::BuiltinMcp {
        command: ot_platform::shell::sh_here(),
        socket: h.dir.path().join("otd.sock"),
    });
    let worker = h.start_worker();
    let parent = h.stub_chat().await?;
    let child = |title: &str| NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: true,
        driver: "stub".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
    };
    let core = h.store.create_child_chat(child("core"), parent.id).await?;
    let given = h.store.create_child_chat(child("given"), parent.id).await?;
    let issues = McpToolsets::none().with(McpToolset::Issues);
    h.store.set_chat_mcp_toolsets(given.id, issues).await?;
    assert_eq!(
        h.store.chat_mcp_toolsets(&parent).await?,
        McpToolsets::all()
    );
    assert_eq!(h.store.chat_mcp_toolsets(&core).await?, McpToolsets::none());
    assert_eq!(h.store.chat_mcp_toolsets(&given).await?, issues);

    for chat in [&parent, &core, &given] {
        let turn = h.send(chat, "go").await?;
        h.wait_status(turn.id, TurnStatus::Completed).await?;
    }
    let requests = h.stub.requests.lock().expect("requests").clone();
    let args: Vec<Option<Vec<String>>> = requests
        .iter()
        .map(|request| {
            let server = request
                .mcp
                .as_ref()?
                .included
                .iter()
                .find(|server| server.name.as_str() == ot_store::domain::BUILTIN_MCP_NAME)?;
            match &server.transport {
                ot_store::domain::McpResolvedTransport::Stdio { args, .. } => Some(args.clone()),
                ot_store::domain::McpResolvedTransport::Http { .. } => None,
            }
        })
        .collect();
    let toolsets = |list: &str| Some(vec!["--toolsets".to_owned(), list.to_owned()]);
    assert_eq!(
        args,
        [Some(Vec::new()), toolsets("none"), toolsets("none,issues")]
    );
    h.stop(worker).await
}

/// A turn's `ot-mcp` holds a grant that names the turn, in its environment only, and it and a secret
/// the agent still waits for end with the turn.
#[tokio::test]
async fn a_turns_grant_and_its_secret_request_end_with_it() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.builtin = Some(ot_agents::mcp::BuiltinMcp {
        command: "/bin/sh".into(),
        socket: h.dir.path().join("otd.sock"),
    });
    h.stub.then_print("session {session}\ntext {turn}\nhang");
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let turn = h.send(&chat, "go").await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let said = loop {
        if let Some(said) = h.texts(chat.id).await?.pop() {
            break said;
        }
        ensure!(Instant::now() < deadline, "the agent said nothing");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let token = said.trim_matches(['<', '>']).to_owned();
    let named = h.turn_grants.lookup(&token).context("a live grant")?;
    assert_eq!((named.chat, named.turn), (chat.id, turn.id));
    let requests = h.stub.requests.lock().expect("requests").clone();
    let mcp = format!("{:?}", requests[0].mcp);
    assert!(
        mcp.contains("OT_TURN_GRANT") && !mcp.contains(&token),
        "{mcp}"
    );

    let ask = ot_store::domain::SecretAsk {
        name: "KEY".to_owned(),
        reason: "to call the API".to_owned(),
        destination: Default::default(),
    };
    h.store.record_secret_request(turn.id, "s1", &ask).await?;
    h.store.request_chat_cancel(chat.id).await?;
    h.wait_status(turn.id, TurnStatus::Cancelled).await?;
    let request = h.store.get_permission_request(turn.id, "s1").await?;
    let request = request.context("the request")?;
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Cancel));
    assert_eq!(h.turn_grants.lookup(&token), None);
    let kinds = h.kinds(chat.id).await?;
    assert!(
        kinds.iter().any(|kind| kind == "secretResolved"),
        "{kinds:?}"
    );
    h.stop(worker).await
}

/// A fresh session's history points at `get_chat` only in a chat whose ot-mcp serves the chats
/// toolset, and never on a driver that takes no MCP servers.
#[tokio::test]
async fn the_handoff_points_at_get_chat_only_with_the_chats_toolset() -> anyhow::Result<()> {
    for no_mcp in [false, true] {
        let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
        h.builtin = Some(ot_agents::mcp::BuiltinMcp {
            command: ot_platform::shell::sh_here(),
            socket: h.dir.path().join("otd.sock"),
        });
        h.stub = Arc::new(StubDriver {
            no_mcp,
            ..StubDriver::default()
        });
        let worker = h.start_worker();
        let parent = h.stub_chat().await?;
        let child = |title: &str| NewChat {
            id: None,
            title: title.to_owned(),
            title_set_by_user: true,
            driver: "stub".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        };
        let core = h.store.create_child_chat(child("core"), parent.id).await?;
        let given = h.store.create_child_chat(child("given"), parent.id).await?;
        let chats = McpToolsets::none().with(McpToolset::Chats);
        h.store.set_chat_mcp_toolsets(given.id, chats).await?;

        for (chat, has_tool) in [(&parent, true), (&core, false), (&given, true)] {
            let one = h.send(chat, "first question").await?;
            h.wait_status(one.id, TurnStatus::Completed).await?;
            h.store
                .begin_agent_session(chat.id, AgentSessionEnd::ContextFull, false, None)
                .await?;
            let two = h.send(chat, "carry on").await?;
            h.wait_status(two.id, TurnStatus::Completed).await?;
            let requests = h.stub.requests.lock().expect("requests").clone();
            let system = requests
                .last()
                .and_then(|request| request.append_system_prompt.clone())
                .context("a handoff")?;
            assert!(system.contains("first question"), "{system}");
            assert_eq!(
                system.contains("get_chat"),
                has_tool && !no_mcp,
                "{} without mcp: {no_mcp}: {system}",
                chat.title
            );
        }
        h.stop(worker).await?;
    }
    Ok(())
}

fn tracker_issue(key: &str, title: &str, body: &str) -> Issue {
    let summary = IssueSummary {
        tracker: IssueTrackerKind::GitHub,
        key: key.to_owned(),
        title: title.to_owned(),
        state: IssueState::open(),
        assignees: Vec::new(),
        labels: Vec::new(),
        url: format!("https://github.com/o/r/issues/{key}"),
        updated_at: None,
        created_at: None,
        opened_by: None,
        priority: None,
        project: None,
        cycle: None,
        estimate: None,
        parent: None,
    };
    Issue {
        body: body.to_owned(),
        ..Issue::new(summary)
    }
}

/// Linked issues go ahead of the next turn's prompt, read afresh, and only once; the stored
/// prompt stays as typed. One the tracker cannot read goes as its stored title and URL.
#[tokio::test]
async fn linked_issues_go_to_the_agent_once_ahead_of_the_prompt() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.issues = Some(IssueReader::new(|_, key: String| async move {
        if key == "42" {
            Ok(tracker_issue(
                "42",
                "Crash on launch",
                "Fresh body from the tracker.",
            ))
        } else {
            Err("the tracker is signed out".to_owned())
        }
    }));
    let worker = h.start_worker();
    let repo = h
        .store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let chat = h.stub_chat().await?;
    h.store
        .link_chat_issue(
            chat.id,
            repo.id,
            &tracker_issue("42", "Old title", "").summary,
        )
        .await?;
    h.store
        .link_chat_issue(chat.id, repo.id, &tracker_issue("7", "Docs", "").summary)
        .await?;

    let one = h.send(&chat, "Fix them").await?;
    let one = h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(one.prompt, "Fix them", "the stored prompt stays as typed");
    let two = h.send(&chat, "Thanks").await?;
    h.wait_status(two.id, TurnStatus::Completed).await?;

    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 2);
    let first = &requests[0].prompt;
    assert!(
        first.starts_with("<linked-issues>\nLinked issue #42:\nGitHub #42"),
        "{first}"
    );
    assert!(first.contains("Fresh body from the tracker."), "{first}");
    assert!(
        first.contains(
            "Linked issue #7:\nDocs\nhttps://github.com/o/r/issues/7\n\
             (could not read it from the tracker: the tracker is signed out)"
        ),
        "{first}"
    );
    assert!(first.ends_with("</linked-issues>\n\nFix them"), "{first}");
    assert_eq!(
        requests[1].prompt, "Thanks",
        "a second send carries no preamble"
    );
    let links = h.store.chat_issue_links(chat.id).await?;
    assert!(links.iter().all(|link| link.sent));
    let stored = h.store.get_chat_turn(one.id).await?.context("turn gone")?;
    assert!(!stored.prompt.contains("linked-issues"));

    h.stop(worker).await
}

/// An uploaded image whose file is `name` in the harness's folder.
async fn upload(h: &Harness, name: &str) -> anyhow::Result<(Attachment, PathBuf)> {
    let path = h.dir.path().join(name);
    std::fs::write(&path, b"\x89PNG\r\n\x1a\n")?;
    let attachment = Attachment {
        id: AttachmentId::new_v7(),
        mime: AttachmentMime::Png,
        byte_size: 8,
        file_name: name.to_owned(),
        created_at: UnixMillis::now(),
        turn_id: None,
    };
    h.store
        .insert_attachment(&attachment, &path.to_string_lossy())
        .await?;
    Ok((attachment, path))
}

/// [`Harness::send`] with images.
async fn send_with_images(
    h: &Harness,
    chat: &Chat,
    images: &[&Attachment],
) -> Result<ChatTurn, StoreError> {
    h.store
        .send_chat_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "what is in these?".to_owned(),
            model: chat.model.clone(),
            effort: chat.effort.clone(),
            access: chat.access,
            targets: chat.targets.clone(),
            enqueue: false,
            subject: None,
            attachments: images.iter().map(|image| image.id).collect(),
        })
        .await
}

#[tokio::test]
async fn a_turns_images_reach_the_drivers_request_as_paths() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_secs(30),
    )
    .await?;
    let worker = h.start_worker();
    let (one, one_path) = upload(&h, "one.png").await?;
    let (two, two_path) = upload(&h, "two.png").await?;
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;

    let turn = send_with_images(&h, &chat, &[&two, &one]).await?;
    let sent: Vec<AttachmentId> = turn.attachments.iter().map(|image| image.id).collect();
    assert_eq!(sent.len(), 2);
    assert!(sent.contains(&one.id) && sent.contains(&two.id));
    assert!(
        turn.attachments
            .iter()
            .all(|image| image.turn_id == Some(turn.id))
    );
    h.wait_status(turn.id, TurnStatus::Completed).await?;

    let requests = h.driver.requests();
    assert_eq!(requests.len(), 1);
    let mut images = requests[0].images.clone();
    images.sort();
    assert_eq!(images, [one_path, two_path]);
    // The prompt as stored stays as typed: the driver decides how it shows the images.
    assert_eq!(requests[0].prompt, "what is in these?");

    // The turn replays with its images.
    let stored = h.store.get_chat_turn(turn.id).await?.context("turn gone")?;
    assert_eq!(stored.attachments, turn.attachments);

    h.stop(worker).await
}

#[tokio::test]
async fn a_driver_that_reads_no_other_folder_fails_a_turn_with_a_file_saying_so()
-> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.stub = Arc::new(StubDriver {
        no_extra_dirs: true,
        ..StubDriver::default()
    });
    let worker = h.start_worker();
    let (mut file, path) = upload(&h, "shot.png").await?;
    file.id = AttachmentId::new_v7();
    file.mime = AttachmentMime::File;
    file.file_name = "report.pdf".to_owned();
    h.store
        .insert_attachment(&file, &path.to_string_lossy())
        .await?;
    let chat = h.stub_chat().await?;

    let turn = send_with_images(&h, &chat, &[&file]).await?;
    let failed = h.wait_status(turn.id, TurnStatus::Failed).await?;
    let outcome = failed.outcome.unwrap_or_default();
    assert!(
        outcome.contains("cannot read files outside its working directory")
            && outcome.contains("report.pdf"),
        "{outcome}"
    );
    assert!(h.stub.requests.lock().expect("requests").is_empty());

    h.stop(worker).await
}

#[tokio::test]
async fn a_driver_without_images_is_given_each_one_by_path() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let (image, _) = upload(&h, "shot.png").await?;
    let chat = h.stub_chat().await?;

    let turn = send_with_images(&h, &chat, &[&image]).await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    let requests = h.stub.requests.lock().expect("requests").clone();
    assert!(requests[0].images.is_empty());
    assert_eq!(requests[0].add_dirs.len(), 1, "the staged folder");
    let listed = requests[0]
        .prompt
        .lines()
        .find(|line| line.contains("shot.png"));
    assert!(
        listed.is_some_and(|line| line.contains("(PNG file, ")),
        "{}",
        requests[0].prompt
    );

    h.stop(worker).await
}

/// The native subagent threads of `parent`, oldest first.
async fn native_threads(h: &Harness, parent: ChatId) -> anyhow::Result<Vec<Chat>> {
    let key = parent.to_string();
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM chats WHERE parent_chat_id = ?1 AND native_subagent = 1
         ORDER BY created_at, id",
    )
    .bind(key)
    .fetch_all(h.store.pool())
    .await?;
    let mut chats = Vec::new();
    for id in ids {
        chats.push(h.store.get_chat(id.parse()?).await?.context("a thread")?);
    }
    Ok(chats)
}

/// The recording's own cost, as its `result` reports it.
fn recorded_cost(script: &Script) -> Option<f64> {
    script.lines.iter().find_map(|line| {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        (value["type"] == "result")
            .then(|| value["total_cost_usd"].as_f64())
            .flatten()
    })
}

/// OT plan 95d8cd91, P8: a real recording of a turn that starts two subagents at once. Each lands in
/// a thread of its own with its own steps; the parent keeps one card each and none of their steps.
#[tokio::test]
async fn two_subagents_run_in_read_only_threads_of_their_own() -> anyhow::Result<()> {
    let script = Script::scenario("subagents")?;
    let cost = recorded_cost(&script);
    let h = Harness::new(vec![script], Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    let turn = h.send(&chat, "go").await?;
    let done = h.wait_status(turn.id, TurnStatus::Completed).await?;
    // Tokens the subagents spent are in the run's one total, never added again.
    assert_eq!(done.cost_usd, cost);

    let threads = native_threads(&h, chat.id).await?;
    assert_eq!(threads.len(), 2);
    let mut titles = Vec::new();
    for thread in &threads {
        assert!(thread.native_subagent && thread.parent_chat_id == Some(chat.id));
        assert!(!thread.unread, "a subagent's thread never asks for a look");
        titles.push(thread.title.clone());
        let kinds = h.kinds(thread.id).await?;
        assert!(
            kinds.iter().filter(|k| *k == "toolCall").count() >= 1,
            "its own calls: {kinds:?}"
        );
        assert!(kinds.iter().any(|k| k == "toolResult"));
        assert!(kinds.iter().any(|k| k == "text"));
        let turns = h.store.list_chat_turns(thread.id).await?;
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].status, TurnStatus::Completed);
        assert_eq!(turns[0].cost_usd, None);
    }
    titles.sort();
    titles.dedup();
    assert_eq!(titles.len(), 2, "two different subagents");

    // The parent's own timeline: its two Agent calls, a card each, no Bash of theirs.
    let events = h.store.chat_events_after(chat.id, 0, 10_000).await?;
    let calls: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == "toolCall")
        .filter_map(|e| e.payload["name"].as_str())
        .collect();
    assert_eq!(calls, ["Agent", "Agent"]);
    let started = events
        .iter()
        .filter(|e| e.kind == "subagentStarted")
        .count();
    let ended = events.iter().filter(|e| e.kind == "subagentEnded").count();
    assert_eq!((started, ended), (2, 2));

    // Not a delegated chat, not in the list, not a reason to refuse an archive.
    assert!(h.store.child_chats(chat.id).await?.is_empty());
    assert!(h.store.running_descendants(chat.id).await?.is_empty());
    assert_eq!(h.store.count_chats().await?, 1);

    // They go with their parent.
    h.store.archive_chat(chat.id).await?;
    for thread in native_threads(&h, chat.id).await? {
        assert!(thread.archived_at.is_some());
    }
    h.store.delete_chat(chat.id).await?;
    for thread in native_threads(&h, chat.id).await? {
        assert!(thread.deleted_at.is_some());
    }
    h.stop(worker).await
}

/// Plan 01a2a64a: a subagent's own subagent is a thread under the subagent's, with its card there,
/// and the card says it ended even when its subagent was done before it.
#[tokio::test]
async fn a_nested_subagent_has_its_card_in_the_subagents_thread() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.stub
        .then_print("session {session}\nchild outer\nchild inner outer\nchildend outer\ndone");
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let turn = h.send(&chat, "go").await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;

    let outer = native_threads(&h, chat.id).await?;
    assert_eq!(outer.len(), 1, "the grandchild is not the run's own");
    let inner = native_threads(&h, outer[0].id).await?;
    assert_eq!(inner.len(), 1);
    assert_eq!(
        (outer[0].title.as_str(), inner[0].title.as_str()),
        ("outer", "inner")
    );
    let card_turn = h.store.list_chat_turns(outer[0].id).await?[0].id;
    let cards: Vec<_> = h
        .store
        .chat_events_after(outer[0].id, 0, 1_000)
        .await?
        .into_iter()
        .filter(|e| e.kind.starts_with("subagent"))
        .map(|e| {
            let child = e.payload["childChatId"].as_str().map(str::to_owned);
            (e.kind, e.turn_id, child)
        })
        .collect();
    let id = Some(inner[0].id.to_string());
    assert_eq!(
        cards,
        [
            ("subagentStarted".to_owned(), Some(card_turn), id.clone()),
            ("subagentEnded".to_owned(), Some(card_turn), id),
        ]
    );
    h.stop(worker).await
}

/// A parent cancelled while its subagents run ends them with it.
#[tokio::test]
async fn cancelling_the_parent_ends_its_subagents() -> anyhow::Result<()> {
    let mut script = Script::scenario("subagents")?;
    // Up to the first step of a subagent, then hang.
    let cut = script
        .lines
        .iter()
        .position(|line| {
            line.contains(r#""type":"assistant""#)
                && line.contains(r#""parent_tool_use_id":"toolu_"#)
        })
        .context("a subagent's step")?;
    script.lines.truncate(cut + 1);
    script.hang = true;
    let h = Harness::new(vec![script], Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    let turn = h.send(&chat, "go").await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let threads = native_threads(&h, chat.id).await?;
        if threads.len() == 2 {
            let mut stepped = 0;
            for thread in &threads {
                stepped += h
                    .kinds(thread.id)
                    .await?
                    .iter()
                    .filter(|k| *k == "toolCall")
                    .count();
            }
            if stepped > 0 {
                break;
            }
        }
        ensure!(Instant::now() < deadline, "the subagents never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for thread in native_threads(&h, chat.id).await? {
        assert_eq!(
            h.store.list_chat_turns(thread.id).await?[0].status,
            TurnStatus::Running
        );
    }
    h.store.request_chat_cancel(chat.id).await?;
    h.wait_status(turn.id, TurnStatus::Cancelled).await?;
    for thread in native_threads(&h, chat.id).await? {
        assert_eq!(
            h.store.list_chat_turns(thread.id).await?[0].status,
            TurnStatus::Cancelled
        );
    }
    h.stop(worker).await
}

/// A fourth CLI, one that takes messages while it runs. What a turn does with one is its prompt:
/// [`TAKES`] says it has it, [`SWALLOWS`] reads it and never says so, [`ENDS`] is over before it
/// can be given one. Any other prompt just ends.
#[derive(Debug, Default)]
struct SteerDriver {
    prompts: Mutex<Vec<String>>,
}

const TAKES: &str = "takes a message";
const SWALLOWS: &str = "swallows a message";
const ENDS: &str = "ends first";

impl AgentDriver for SteerDriver {
    fn id(&self) -> &'static str {
        "steer"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "steer".to_owned(),
            name: "Steer".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            steer: true,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        self.prompts
            .lock()
            .expect("prompts")
            .push(request.prompt.clone());
        let script = match request.prompt.as_str() {
            TAKES => "read -r go; echo ready; read -r line; echo \"steered $line\"; echo done",
            SWALLOWS => "read -r go; echo ready; read -r line; echo done",
            ENDS => "read -r go; sleep 1; echo done",
            _ => "echo done",
        };
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec!["-c".into(), script.into()],
            cwd: None,
            env: Vec::new(),
        })
    }

    fn steers_run(&self, _access: PermissionMode, _unattended: bool) -> bool {
        true
    }

    fn duplex_for(&self, request: &RunRequest) -> bool {
        request.steerable
    }

    fn stdin_prelude(&self, _request: &RunRequest) -> Vec<String> {
        vec!["go".to_owned()]
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(SteerDecoder { ready: false })
    }
}

/// Lines are `ready`, `steered <message id> <text>` and `done`.
struct SteerDecoder {
    ready: bool,
}

impl Decoder for SteerDecoder {
    fn steer(&mut self, steer: &ot_agents::Steer) -> Option<String> {
        self.ready.then(|| format!("{} {}", steer.id, steer.text))
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        match line.split_once(' ') {
            Some(("steered", rest)) => {
                let (id, text) = rest.split_once(' ').unwrap_or((rest, ""));
                vec![
                    AgentEvent::Steered {
                        id: id.to_owned(),
                        taken: true,
                    },
                    AgentEvent::Text(format!("got {text}")),
                ]
            }
            _ if line == "ready" => {
                self.ready = true;
                Vec::new()
            }
            _ if line == "done" => vec![AgentEvent::Finished {
                outcome: Outcome::Success,
                result: None,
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

/// A running turn with `prompt` on the steering driver, and a message sent after it that is
/// marked to go into it.
async fn steered_pair(h: &Harness, prompt: &str) -> anyhow::Result<(Chat, ChatTurn, ChatTurn)> {
    let chat = h
        .store
        .create_chat(NewChat {
            id: None,
            title: "st".to_owned(),
            title_set_by_user: true,
            driver: "steer".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let running = h.send(&chat, prompt).await?;
    h.wait_status(running.id, TurnStatus::Running).await?;
    let message = h.send(&chat, "and this").await?;
    h.store.request_steer(message.id, running.id).await?;
    Ok((chat, running, message))
}

#[tokio::test]
async fn a_steered_message_reaches_the_running_turn_once() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let (chat, running, message) = steered_pair(&h, TAKES).await?;

    h.wait_status(running.id, TurnStatus::Completed).await?;
    assert_eq!(h.texts(chat.id).await?, ["got and this"]);
    let kinds = h.kinds(chat.id).await?;
    assert_eq!(kinds.iter().filter(|kind| *kind == "steered").count(), 1);
    // It is no longer a turn of its own, and no run started for it.
    assert!(h.store.get_chat_turn(message.id).await?.is_none());
    assert_eq!(*h.steer.prompts.lock().expect("prompts"), [TAKES]);
    h.stop(worker).await
}

#[tokio::test]
async fn a_message_the_turn_ends_without_taking_runs_next_and_only_once() -> anyhow::Result<()> {
    // Written and never confirmed, or never written at all.
    for prompt in [SWALLOWS, ENDS] {
        let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
        let worker = h.start_worker();
        let (chat, running, message) = steered_pair(&h, prompt).await?;

        h.wait_status(running.id, TurnStatus::Completed).await?;
        h.wait_status(message.id, TurnStatus::Completed).await?;
        assert!(!h.kinds(chat.id).await?.iter().any(|kind| kind == "steered"));
        assert_eq!(
            *h.steer.prompts.lock().expect("prompts"),
            [prompt, "and this"]
        );
        h.stop(worker).await?;
    }
    Ok(())
}

// Goals (`/goal`, plan 01a29437), on a replayed Codex.

/// Codex's recorded reply, saying `reply` instead.
fn codex_says(reply: &str) -> anyhow::Result<Script> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays/codex/simple-turn.ndjson");
    let script = Script {
        lines: Recording::load(&path)?.stdout,
        delay: Duration::ZERO,
        hang: false,
    };
    let text = serde_json::to_string(reply)?;
    Ok(script.replacing(r#""text":"pong""#, &format!(r#""text":{text}"#)))
}

impl Harness {
    fn codex_scripts(&self, scripts: Vec<Script>) {
        self.codex.scripts.lock().expect("scripts").extend(scripts);
    }

    async fn codex_chat(&self) -> anyhow::Result<Chat> {
        Ok(self
            .store
            .create_chat(NewChat {
                id: None,
                title: "g".to_owned(),
                title_set_by_user: true,
                driver: "codex".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?)
    }

    async fn set_goal(&self, chat: &Chat, criteria: &str, limit: u32) -> anyhow::Result<ChatTurn> {
        let new = NewChatTurn {
            chat_id: chat.id,
            prompt: criteria.to_owned(),
            model: chat.model.clone(),
            effort: chat.effort.clone(),
            access: chat.access,
            targets: chat.targets.clone(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        };
        Ok(self.store.send_goal_turn(new, None, limit).await?)
    }

    /// The goal once it is in `state` and no turn is waiting or running.
    async fn wait_goal(&self, chat: ChatId, state: GoalState) -> anyhow::Result<ChatGoal> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let goal = self.store.chat_goal(chat).await?.context("no goal")?;
            let open = self
                .store
                .list_chat_turns(chat)
                .await?
                .iter()
                .any(|turn| !turn.status.is_settled() && turn.job_id.is_some());
            if goal.state == state && !open {
                return Ok(goal);
            }
            ensure!(Instant::now() < deadline, "the goal is {goal:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn a_goal_runs_turns_on_its_own_until_met_and_never_above_the_threads_access()
-> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.codex_scripts(vec![
        codex_says("Wrote the code.\nGOAL: NOT MET - write the tests")?,
        codex_says("Wrote the tests, no marker.")?,
        codex_says("All passing.\nGOAL: MET")?,
    ]);
    let chat = h.codex_chat().await?;
    let worker = h.start_worker();
    let mut live = h.store.join_chat(chat.id).await.rx;
    let first = h.set_goal(&chat, "the tests pass", 20).await?;
    assert_eq!((first.goal_step, first.app_sent), (Some(1), true));

    let goal = h.wait_goal(chat.id, GoalState::Met).await?;
    assert_eq!((goal.turns_used, goal.reason), (3, None));
    let turns = h.store.list_chat_turns(chat.id).await?;
    let steps: Vec<_> = turns.iter().map(|t| (t.goal_step, t.app_sent)).collect();
    assert_eq!(steps, [(Some(1), true), (Some(2), true), (Some(3), true)]);
    assert_eq!(turns[0].prompt, "the tests pass");
    assert_eq!(
        turns[1].prompt,
        "Carry on with the goal:\nthe tests pass\n\nStill left: write the tests"
    );
    assert_eq!(turns[2].prompt, "Carry on with the goal:\nthe tests pass");
    let requests = h.codex.requests();
    for (n, request) in requests.iter().enumerate() {
        assert_eq!(
            request.permission,
            PermissionMode::from(ChatAccess::Supervised)
        );
        assert!(
            request.prompt.contains(&format!("goal turn {}", n + 1)),
            "{}",
            request.prompt
        );
    }
    // A subscriber drops an event older than one it has had, so the goal's are published in order.
    let mut published = Vec::new();
    while let Ok(item) = live.try_recv() {
        if let ot_store::ChatStreamItem::Event(event) = item {
            published.push((event.id, event.kind));
        }
    }
    assert!(published.is_sorted_by_key(|(id, _)| *id), "{published:?}");
    assert!(published.iter().any(|(_, kind)| kind == "goalChanged"));
    h.stop(worker).await
}

#[tokio::test]
async fn a_goal_stops_at_its_turn_limit_on_a_failed_turn_and_without_progress() -> anyhow::Result<()>
{
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();

    h.codex_scripts(vec![
        codex_says("GOAL: NOT MET - two things")?,
        codex_says("GOAL: NOT MET - one thing")?,
    ]);
    let chat = h.codex_chat().await?;
    h.set_goal(&chat, "limit", 2).await?;
    let goal = h.wait_goal(chat.id, GoalState::Stopped).await?;
    assert_eq!(
        goal.reason.as_deref(),
        Some("it reached its limit of 2 turns")
    );
    // Out of turns: resuming would run past the limit.
    assert!(
        h.store
            .control_goal(chat.id, GoalAction::Resume)
            .await
            .is_err()
    );

    h.codex_scripts(vec![Script {
        lines: Vec::new(),
        delay: Duration::ZERO,
        hang: false,
    }]);
    let chat = h.codex_chat().await?;
    h.set_goal(&chat, "failing", 20).await?;
    let goal = h.wait_goal(chat.id, GoalState::Stopped).await?;
    let reason = goal.reason.context("a reason")?;
    assert!(reason.starts_with("a turn failed: "), "{reason}");
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 1);

    let same = "GOAL: NOT MET - the same thing";
    h.codex_scripts(vec![
        codex_says(same)?,
        codex_says(same)?,
        codex_says(same)?,
    ]);
    let chat = h.codex_chat().await?;
    h.set_goal(&chat, "stuck", 20).await?;
    let goal = h.wait_goal(chat.id, GoalState::Stopped).await?;
    assert_eq!(
        (goal.turns_used, goal.reason.as_deref()),
        (3, Some("two turns in a row made no progress"))
    );
    h.stop(worker).await
}

#[tokio::test]
async fn stop_ends_a_goal_and_pause_resume_and_clear_work() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let mut hanging = codex_says("never said")?;
    hanging.lines.clear();
    hanging.hang = true;
    h.codex_scripts(vec![hanging]);
    let chat = h.codex_chat().await?;
    let first = h.set_goal(&chat, "stop me", 20).await?;
    h.wait_status(first.id, TurnStatus::Running).await?;
    h.store.request_chat_cancel(chat.id).await?;
    let goal = h.wait_goal(chat.id, GoalState::Stopped).await?;
    assert_eq!(goal.reason.as_deref(), Some("you stopped it"));

    // Paused while its turn runs, the goal waits; resumed, it goes on.
    h.codex_scripts(vec![
        codex_says("GOAL: NOT MET - more")?.delayed(Duration::from_millis(500)),
    ]);
    h.store.control_goal(chat.id, GoalAction::Resume).await?;
    let goal = h
        .store
        .control_goal(chat.id, GoalAction::Pause)
        .await?
        .context("goal")?;
    assert_eq!(goal.state, GoalState::Paused);
    h.wait_goal(chat.id, GoalState::Paused).await?;
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 2);
    h.codex_scripts(vec![codex_says("GOAL: MET")?]);
    h.store.control_goal(chat.id, GoalAction::Resume).await?;
    let goal = h.wait_goal(chat.id, GoalState::Met).await?;
    assert_eq!(goal.turns_used, 3);

    assert_eq!(
        h.store.control_goal(chat.id, GoalAction::Clear).await?,
        None
    );
    assert_eq!(h.store.chat_goal(chat.id).await?, None);
    h.stop(worker).await
}

#[tokio::test]
async fn a_users_message_goes_first_and_the_goal_continues_after_it() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.codex_scripts(vec![
        codex_says("GOAL: NOT MET - more")?.delayed(Duration::from_millis(400)),
        codex_says("Here is your answer.")?,
        codex_says("GOAL: MET")?,
    ]);
    let chat = h.codex_chat().await?;
    let worker = h.start_worker();
    let first = h.set_goal(&chat, "done", 20).await?;
    h.wait_status(first.id, TurnStatus::Running).await?;
    let mine = h.send(&chat, "a question of mine").await?;
    let goal = h.wait_goal(chat.id, GoalState::Met).await?;
    assert_eq!(goal.turns_used, 2);
    let turns = h.store.list_chat_turns(chat.id).await?;
    let steps: Vec<_> = turns.iter().map(|t| t.goal_step).collect();
    assert_eq!(turns[1].id, mine.id);
    assert_eq!(steps, [Some(1), None, Some(2)]);
    h.stop(worker).await
}

#[tokio::test]
async fn a_goal_turn_that_asks_a_question_stops_the_goal() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.prompt_chat(ChatAccess::FullAccess).await?;
    let one = h.set_goal(&chat, "pick", 20).await?;
    h.wait_pending(one.id).await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let goal = h.store.chat_goal(chat.id).await?.context("goal")?;
        if goal.state == GoalState::Stopped {
            assert_eq!(goal.reason.as_deref(), Some("the agent asked a question"));
            break;
        }
        ensure!(Instant::now() < deadline, "the goal is {goal:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.store.answer_question(one.id, "req-1", None).await?;
    h.wait_status(one.id, TurnStatus::Completed).await?;
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 1);
    h.stop(worker).await
}

#[tokio::test]
async fn a_restart_mid_goal_never_starts_a_second_turn() -> anyhow::Result<()> {
    // Between turns: the first turn settled with the next one's job written, then otd died.
    let h = Harness::new(Vec::new(), Duration::from_millis(300)).await?;
    h.codex_scripts(vec![codex_says("GOAL: MET")?]);
    let chat = h.codex_chat().await?;
    let first = h.set_goal(&chat, "restart", 20).await?;
    let lease = h.jobs.claim("dead-otd").await?.context("a job to claim")?;
    assert_eq!(lease.job.kind, ot_chat::CHAT_TURN_JOB);
    h.store.start_chat_turn(first.id).await?;
    let report = ot_store::TurnReport {
        reply: "GOAL: NOT MET - more",
        changed: true,
    };
    h.store
        .finish_chat_turn_reporting(first.id, TurnStatus::Completed, None, None, Some(report))
        .await?;
    let worker = h.start_worker();
    let goal = h.wait_goal(chat.id, GoalState::Met).await?;
    assert_eq!(goal.turns_used, 2);
    // Past the dead worker's lease, its job is claimed again and finds its turn settled.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.codex.requests().len(), 1);
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 2);
    h.stop(worker).await?;

    // Mid-turn: the running turn is interrupted, never re-run, and the goal says so.
    let h = Harness::new(Vec::new(), Duration::from_millis(300)).await?;
    let chat = h.codex_chat().await?;
    let first = h.set_goal(&chat, "restart", 20).await?;
    h.jobs.claim("dead-otd").await?.context("a job to claim")?;
    h.store.start_chat_turn(first.id).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let worker = h.start_worker();
    let goal = h.wait_goal(chat.id, GoalState::Stopped).await?;
    assert_eq!(
        goal.reason.as_deref(),
        Some("a turn failed: the daemon stopped while this turn was running")
    );
    assert!(h.codex.requests().is_empty());
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 1);
    h.stop(worker).await
}

/// A message that quotes or comments on a file the user also edited: the edited-files line comes
/// first, once, and the chips' text follows it untouched.
#[tokio::test]
async fn the_edited_files_line_comes_before_a_quote_of_the_same_file() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let first = h.send(&chat, "hello").await?;
    h.wait_status(first.id, TurnStatus::Completed).await?;

    let checkout = ot_store::domain::CheckoutId::new_v7();
    h.store
        .record_chat_user_edit(chat.id, checkout, "src/a.rs")
        .await?;
    let message = "[Quote 1] why?\n\n[Quote 1] The user quoted these lines of src/a.rs:3-4:\n> x";
    let second = h.send(&chat, message).await?;
    h.wait_status(second.id, TurnStatus::Completed).await?;

    let requests = h.stub.requests.lock().expect("requests").clone();
    let edited = "The user edited these files since your last turn: src/a.rs";
    assert_eq!(requests[1].prompt, format!("{edited}\n\n{message}"));
    assert_eq!(requests[1].prompt.matches(edited).count(), 1);
    worker.abort();
    Ok(())
}

/// Files the user saved in the Files view are told to the agent once, ahead of the next prompt,
/// whatever the driver; the transcript's prompt stays as typed (plan 01a29eaa, decision 12).
#[tokio::test]
async fn the_agent_hears_once_of_the_files_the_user_edited() -> anyhow::Result<()> {
    let h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let worker = h.start_worker();
    let chat = h.stub_chat().await?;
    let first = h.send(&chat, "hello").await?;
    h.wait_status(first.id, TurnStatus::Completed).await?;

    let checkout = ot_store::domain::CheckoutId::new_v7();
    h.store
        .record_chat_user_edit(chat.id, checkout, "src/b.rs")
        .await?;
    h.store
        .record_chat_user_edit(chat.id, checkout, "a.rs")
        .await?;
    h.store
        .record_chat_user_edit(chat.id, checkout, "a.rs")
        .await?;
    let second = h.send(&chat, "now what").await?;
    h.wait_status(second.id, TurnStatus::Completed).await?;
    let third = h.send(&chat, "and then").await?;
    h.wait_status(third.id, TurnStatus::Completed).await?;

    let requests = h.stub.requests.lock().expect("requests").clone();
    assert_eq!(requests[0].prompt, "hello");
    assert!(
        requests[1].prompt.starts_with(
            "The user edited these files since your last turn: src/b.rs, a.rs\n\nnow what"
        ) || requests[1].prompt.starts_with(
            "The user edited these files since your last turn: a.rs, src/b.rs\n\nnow what"
        ),
        "{}",
        requests[1].prompt
    );
    assert_eq!(requests[2].prompt, "and then");
    worker.abort();
    Ok(())
}

/// A replay chat with the fixture's session already recorded, as a turn that reported one leaves it.
async fn session_chat(h: &Harness) -> anyhow::Result<Chat> {
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    h.store
        .set_chat_resume_session(chat.id, FIXTURE_SESSION)
        .await?;
    Ok(chat)
}

#[tokio::test]
async fn a_turn_cut_off_by_a_restart_continues_in_the_same_session() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_millis(300),
    )
    .await?;
    let chat = session_chat(&h).await?;
    let one = h.killed_mid_turn(&chat, "lost to a crash").await?;

    let worker = h.start_worker();
    h.wait_status(one.id, TurnStatus::Interrupted).await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let two = loop {
        let turns = h.store.list_chat_turns(chat.id).await?;
        if let Some(two) = turns.into_iter().find(|t| t.seq == 2)
            && two.status == TurnStatus::Completed
        {
            break two;
        }
        ensure!(
            Instant::now() < deadline,
            "the continuation never completed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(two.prompt, RESTART_RESUME_PROMPT);
    assert!(two.app_sent, "the thread can tell it was sent by otd");
    assert_eq!(two.access, one.access);
    let requests = h.driver.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].session,
        Session::Resume(FIXTURE_SESSION.to_owned())
    );
    assert_eq!(requests[0].prompt, RESTART_RESUME_PROMPT);
    h.stop(worker).await
}

#[tokio::test]
async fn a_turn_the_user_stopped_is_not_continued() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_millis(300),
    )
    .await?;
    let chat = session_chat(&h).await?;
    let one = h.send(&chat, "stopped by hand").await?;
    h.jobs.claim("dead-otd").await?.context("a job to claim")?;
    h.store.start_chat_turn(one.id).await?;
    // The Stop was recorded, then otd died before it settled the turn.
    h.store.request_chat_cancel(chat.id).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let worker = h.start_worker();
    h.wait_status(one.id, TurnStatus::Interrupted).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(h.driver.requests().is_empty());
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 1);
    h.stop(worker).await
}

#[tokio::test]
async fn a_turn_cut_off_over_a_day_ago_is_not_continued() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_millis(300),
    )
    .await?;
    let chat = session_chat(&h).await?;
    let one = h.killed_mid_turn(&chat, "long ago").await?;
    let old = UnixMillis::now().0 - 25 * 60 * 60 * 1000;
    sqlx::query("UPDATE chat_turns SET started_at = ?1, created_at = ?1 WHERE id = ?2")
        .bind(old)
        .bind(one.id.to_string())
        .execute(h.store.pool())
        .await?;

    let worker = h.start_worker();
    h.wait_status(one.id, TurnStatus::Interrupted).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(h.driver.requests().is_empty());
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 1);
    h.stop(worker).await
}

#[tokio::test]
async fn with_the_setting_off_a_cut_off_turn_stays_interrupted() -> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_millis(300),
    )
    .await?;
    h.continue_after_restart(false).await?;
    let chat = session_chat(&h).await?;
    let one = h.killed_mid_turn(&chat, "off").await?;

    let worker = h.start_worker();
    h.wait_status(one.id, TurnStatus::Interrupted).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(h.driver.requests().is_empty());
    assert_eq!(h.store.list_chat_turns(chat.id).await?.len(), 1);
    h.stop(worker).await
}

#[tokio::test]
async fn a_turn_before_any_session_is_sent_again_once_and_a_continuation_is_not_repeated()
-> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?],
        Duration::from_millis(300),
    )
    .await?;
    let chat = h.chat(ChatAccess::Supervised, Vec::new()).await?;
    let one = h.killed_mid_turn(&chat, "never started").await?;

    let worker = h.start_worker();
    h.wait_status(one.id, TurnStatus::Interrupted).await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let two = loop {
        if let Some(two) = h
            .store
            .list_chat_turns(chat.id)
            .await?
            .into_iter()
            .find(|t| t.seq == 2 && t.status == TurnStatus::Completed)
        {
            break two;
        }
        ensure!(Instant::now() < deadline, "the second run never completed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(two.prompt, "never started");
    assert_eq!(h.driver.requests()[0].prompt, "never started");
    h.stop(worker).await
}

impl Harness {
    /// Turn the stand-in Claude on or off at `scope`.
    async fn switch_claude(&self, scope: SettingsScope, on: bool) -> anyhow::Result<()> {
        let value = serde_json::json!({ "claude": on });
        self.store
            .set_setting(scope, SettingKey::AgentsEnabled, &value)
            .await?;
        Ok(())
    }

    /// A project with one repository of its name, and a thread in that repository.
    async fn project_chat(
        &self,
        name: &str,
    ) -> anyhow::Result<(ot_store::domain::ProjectId, Chat)> {
        let folder = self.dir.path().join(name);
        std::fs::create_dir_all(&folder)?;
        let repository = self
            .store
            .register_repository(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = self
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: folder.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let project = self
            .store
            .create_project(ot_store::domain::NewProject {
                name: name.to_owned(),
                ..ot_store::domain::NewProject::default()
            })
            .await?
            .project
            .id;
        self.store.link_repository(project, repository.id).await?;
        let chat = self.chat(ChatAccess::Supervised, vec![checkout.id]).await?;
        Ok((project, chat))
    }
}

/// Switched off in one project, an agent starts nothing there and works on elsewhere; a project can
/// also switch on what is off for all of them.
#[tokio::test]
async fn an_agent_that_is_off_in_a_project_starts_no_turn_there() -> anyhow::Result<()> {
    let turn = || Script::scenario("resume.turn-1");
    let h = Harness::new(vec![turn()?, turn()?], Duration::from_secs(30)).await?;
    let (apex, off) = h.project_chat("Apex").await?;
    let (zebra, on) = h.project_chat("Zebra").await?;
    h.switch_claude(SettingsScope::Project(apex), false).await?;
    let worker = h.start_worker();

    let refused = h.send(&off, "go").await?;
    let refused = h.wait_status(refused.id, TurnStatus::Failed).await?;
    let why = refused.outcome.unwrap_or_default();
    assert!(
        why.contains("is turned off for the project Apex"),
        "it names the agent and the project: {why}"
    );
    assert!(h.driver.requests().is_empty(), "the agent never started");

    let ran = h.send(&on, "go").await?;
    h.wait_status(ran.id, TurnStatus::Completed).await?;

    // Off for all repositories, on for the other project.
    h.switch_claude(SettingsScope::Global, false).await?;
    h.switch_claude(SettingsScope::Project(zebra), true).await?;
    let ran = h.send(&on, "again").await?;
    h.wait_status(ran.id, TurnStatus::Completed).await?;
    assert_eq!(h.driver.requests().len(), 2);

    h.stop(worker).await
}

#[tokio::test]
async fn switching_an_agent_off_lets_the_running_turn_finish_and_fails_the_queued_one()
-> anyhow::Result<()> {
    let h = Harness::new(
        vec![Script::scenario("resume.turn-1")?.delayed(Duration::from_millis(500))],
        Duration::from_secs(30),
    )
    .await?;
    let (apex, chat) = h.project_chat("Apex").await?;
    let worker = h.start_worker();

    let running = h.send(&chat, "first").await?;
    let queued = h.send(&chat, "second").await?;
    h.wait_status(running.id, TurnStatus::Running).await?;
    wait_for_pid(&h.driver.pid_file(1)).await?;
    h.switch_claude(SettingsScope::Project(apex), false).await?;

    h.wait_status(running.id, TurnStatus::Completed).await?;
    let queued = h.wait_status(queued.id, TurnStatus::Failed).await?;
    let why = queued.outcome.unwrap_or_default();
    assert!(why.contains("is turned off for the project Apex"), "{why}");
    assert_eq!(h.driver.requests().len(), 1);

    h.stop(worker).await
}

/// A secret's value (plan 01a2c5bb), and `printf %s` of it in base64.
const SECRET: &str = "hunter2-hunter2";
const SECRET_BASE64: &str = "aHVudGVyMi1odW50ZXIy";

/// Whether the database, or its write-ahead log, holds the secret in some form.
fn secret_on_disk(h: &Harness) -> anyhow::Result<bool> {
    for name in ["otd.db", "otd.db-wal"] {
        let bytes = std::fs::read(h.dir.path().join(name))?;
        for form in [SECRET, SECRET_BASE64] {
            if bytes.windows(form.len()).any(|at| at == form.as_bytes()) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[tokio::test]
async fn what_an_agent_repeats_of_a_secret_is_stored_and_shown_nowhere() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    let fake = Arc::new(FakeGenerator::new([Ok("A title".to_owned())]));
    h.textgen = TextGen::new(fake.clone());
    let chat = unnamed_stub_chat(&h).await?;
    let files = ot_chat::secret_files::SecretFiles::new(h.store.clone(), h.dir.path().join("s"));
    files
        .create(chat.id, "KEY", SECRET, UnixMillis::now())
        .await?;
    h.stub.then_print(&format!(
        "session {{session}}\nchild sub\nsay sub it is {SECRET}\nchildend sub\ntool Bash\n\
         running hunter2-hun\nresult {SECRET} {SECRET_BASE64}\ndelta I saw hunter2\n\
         delta -hunter2 there\ntext I saw {SECRET} there\ndone"
    ));
    let mut live = h.store.subscribe_chat_list();
    let worker = h.start_worker();
    let turn = h.send(&chat, "go").await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    wait_title(&h, chat.id, "A title").await?;

    let mut shown = String::new();
    while let Ok(item) = live.try_recv() {
        if let ot_store::ChatStreamItem::TextDelta { text, .. } = &item {
            shown.push_str(text);
        }
        let item = format!("{item:?}");
        ensure!(!item.contains(SECRET), "published: {item}");
        ensure!(!item.contains("hunter2-hun"), "published: {item}");
    }
    assert_eq!(shown, "I saw [secret KEY] there");
    assert_eq!(h.texts(chat.id).await?, ["I saw [secret KEY] there"]);
    let result = h
        .store
        .chat_events_after(chat.id, 0, 100)
        .await?
        .into_iter()
        .find(|event| event.kind == "toolResult")
        .context("the tool's result")?;
    assert_eq!(result.payload["output"], "[secret KEY] [secret KEY]");
    // What a title is made from.
    let prompts = fake.prompts();
    ensure!(prompts[0].user.contains("I saw [secret KEY] there"));
    ensure!(!prompts[0].user.contains(SECRET));
    ensure!(!secret_on_disk(&h)?, "the secret is in the database");
    h.stop(worker).await
}

#[tokio::test]
async fn an_allowed_command_with_a_secret_in_it_runs_as_it_was_asked() -> anyhow::Result<()> {
    let mut h = Harness::new(Vec::new(), Duration::from_secs(30)).await?;
    h.prompt = PromptDriver::asking(vec!["login hunter2-hunter2"]);
    let chat = h.prompt_chat(ChatAccess::Supervised).await?;
    let files = ot_chat::secret_files::SecretFiles::new(h.store.clone(), h.dir.path().join("s"));
    files
        .create(chat.id, "KEY", SECRET, UnixMillis::now())
        .await?;
    let worker = h.start_worker();
    let turn = h.send(&chat, "go").await?;
    let request = h.wait_pending(turn.id).await?;
    assert_eq!(request.input["command"], "login [secret KEY]");
    // The stored request cannot tell what the agent got; its echo of the answer can, unscrubbed.
    let stdin = h.prompt.answers.clone();
    h.store
        .answer_permission_request(
            turn.id,
            &request.request_id,
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    h.wait_status(turn.id, TurnStatus::Completed).await?;
    let answered = stdin.lock().expect("answers").clone();
    assert_eq!(
        answered,
        ["allow req-1 {\"command\":\"login hunter2-hunter2\"}"]
    );
    ensure!(!secret_on_disk(&h)?, "the secret is in the database");
    h.stop(worker).await
}
