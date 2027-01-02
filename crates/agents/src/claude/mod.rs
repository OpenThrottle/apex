//! The Claude Code driver.

pub mod events;

use std::collections::BTreeMap;
use std::ffi::OsString;

use ot_api::domain::{
    AgentCommand, ChatAccess, DriverCapabilities, McpResolution, McpResolvedTransport,
    McpResolvedValue, McpServerSpec, ModelOption, QUESTION_TOOL, Question, QuestionAnswers,
    TokenUsage, with_preamble,
};
use serde_json::{Value, json};
use uuid::Uuid;

use self::events::{
    ApiStreamEvent, Content, ContentBlock, ControlRequest, ControlRequestBody, Delta, LimitStatus,
    Line, MessageEvent, ModelUsage, StreamEventEnvelope, StreamJson, System, Tagged, parse_line,
    shape_error,
};
use crate::{
    AgentDriver, AgentEvent, AllowedCommandForm, Binary, CommandSpec, Decoder, HostEnv, Install,
    Open, Outcome, PermissionDecision, PermissionMode, RunRequest, Session, StagedImages, Steer,
    SubagentOutcome, UsageLimit,
};

/// The `claude` on PATH, or `$OT_CLAUDE_BIN`.
pub const BINARY: Binary = Binary {
    name: "claude",
    aliases: &[],
    override_env: "OT_CLAUDE_BIN",
    version_args: &["--version"],
    install: Install {
        url: "https://code.claude.com/docs/en/setup",
        commands: &["curl -fsSL https://claude.ai/install.sh | bash"],
    },
};

/// Claude Code, run non-interactively with `--print --output-format stream-json`.
#[derive(Clone, Debug)]
pub struct ClaudeDriver {
    /// The executable: `claude` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
}

impl Default for ClaudeDriver {
    fn default() -> Self {
        Self {
            program: BINARY.program(),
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
        // A subagent's text and thinking, as messages that name the call that started it, so they
        // go to its own thread (OT plan 95d8cd91); its tool calls come without the flag.
        args.push("--forward-subagent-text".to_owned());
        args.push("--verbose".to_owned());
        match &request.session {
            Session::New(id) => args.extend(["--session-id".to_owned(), id.to_string()]),
            Session::Resume(id) => args.extend(["--resume".to_owned(), id.clone()]),
            Session::Fork { from, new } => args.extend([
                "--resume".to_owned(),
                from.clone(),
                "--fork-session".to_owned(),
                "--session-id".to_owned(),
                new.to_string(),
            ]),
        }
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        match request.permission {
            // A prompting turn names the mode: left out, the CLI inherits the user's own
            // `defaultMode` (`auto`, say) and never asks.
            PermissionMode::Default if request.permission_prompts => {
                args.extend(["--permission-mode".to_owned(), "manual".to_owned()]);
            }
            PermissionMode::Default => {}
            PermissionMode::AcceptEdits => {
                args.extend(["--permission-mode".to_owned(), "acceptEdits".to_owned()])
            }
            PermissionMode::Auto => {
                args.extend(["--permission-mode".to_owned(), "auto".to_owned()])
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
        for dir in &request.add_dirs {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        // The images' folder (the turn's staging folder, [`AgentDriver::stage_images`]) is granted,
        // so the Read tool may open them from outside the working directory.
        let mut image_dirs: Vec<&std::path::Path> = Vec::new();
        for dir in request.images.iter().filter_map(|image| image.parent()) {
            if !image_dirs.contains(&dir) && !request.add_dirs.iter().any(|added| added == dir) {
                image_dirs.push(dir);
                args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
            }
        }
        // A run without tools gets no servers either, whatever it asked for: `--tools ""` drops
        // only the built-in ones.
        let no_servers = McpResolution::default();
        let (mcp, allowed_commands) = if request.no_tools {
            args.extend(["--tools".to_owned(), String::new()]);
            (Some(&no_servers), [].as_slice())
        } else {
            (request.mcp.as_ref(), request.allowed_commands.as_slice())
        };
        if let Some(mcp) = mcp {
            // Exactly OT's set: `--strict-mcp-config` drops the user's own servers and the
            // repository's `.mcp.json`. Secrets stay `${VAR}` references, expanded by the CLI from
            // its environment, so no value is ever in the argv.
            args.extend([
                "--mcp-config".to_owned(),
                Self::mcp_config(mcp).to_string(),
                "--strict-mcp-config".to_owned(),
            ]);
        }
        let mcp_rules: Vec<String> = mcp
            .iter()
            .flat_map(|mcp| mcp.included.iter())
            .flat_map(McpServerSpec::allowed_tool_patterns)
            .collect();
        // One flag, one value per shell rule: a command may hold a space, so the rules are not
        // joined, and nothing here is ever parsed by a shell. The MCP rules stay one joined value.
        if !mcp_rules.is_empty() || !allowed_commands.is_empty() {
            let mut values = Vec::new();
            if !mcp_rules.is_empty() {
                values.push(mcp_rules.join(","));
            }
            values.extend(
                allowed_commands
                    .iter()
                    .map(|command| format!("Bash({command})")),
            );
            args.push("--allowedTools".to_owned());
            args.extend(values);
        }
        if !request.hidden_skills.is_empty() {
            // A hidden skill is a denied `Skill` tool call: the CLI never loads it. One value
            // per skill, like the shell rules above.
            args.push("--disallowedTools".to_owned());
            args.extend(
                request
                    .hidden_skills
                    .iter()
                    .map(|skill| format!("Skill({skill})")),
            );
        }
        if let Some(prompt) = &request.append_system_prompt {
            args.extend(["--append-system-prompt".to_owned(), prompt.clone()]);
        }
        if request.permission_prompts {
            // The prompt is the first stdin line ([`Self::user_message`]), not an argument, and
            // `--permission-prompt-tool stdio` is what makes the CLI ask rather than deny.
            args.extend(
                [
                    "--input-format",
                    "stream-json",
                    "--permission-prompts",
                    "host",
                    "--permission-prompt-tool",
                    "stdio",
                ]
                .map(str::to_owned),
            );
        } else {
            // `--` ends the options: a prompt starting with `-` is still a prompt.
            args.extend(["--".to_owned(), Self::prompt(request)]);
        }
        args
    }

    /// On Windows, the variables that make its commands run in Git's bash and nowhere else: a
    /// permission rule for a command (`Bash(git log *)`) says nothing about its PowerShell tool.
    fn windows_shell() -> Vec<(OsString, OsString)> {
        if !cfg!(windows) {
            return Vec::new();
        }
        let mut env = vec![("CLAUDE_CODE_USE_POWERSHELL_TOOL".into(), "0".into())];
        let path = crate::search_path::current();
        if let Ok(sh) = ot_platform::shell::sh(path.as_deref()) {
            let bash = sh.with_file_name("bash.exe");
            if bash.is_file() {
                env.push(("CLAUDE_CODE_GIT_BASH_PATH".into(), bash.into()));
            }
        }
        env
    }

    /// The prompt the CLI is given: [`RunRequest::prompt`], after an "Attached images" preamble
    /// listing the images' absolute paths when the turn sent any (as v1 did). The agent opens
    /// each with its Read tool; the bytes are never inlined.
    #[must_use]
    pub fn prompt(request: &RunRequest) -> String {
        if request.images.is_empty() {
            return request.prompt.clone();
        }
        let mut preamble = "The user attached these images (absolute paths). View each one with \
                            your Read tool before answering:"
            .to_owned();
        for image in &request.images {
            preamble.push_str("\n- ");
            preamble.push_str(&image.to_string_lossy());
        }
        with_preamble(&preamble, &request.prompt)
    }

    /// The `--mcp-config` JSON for `mcp`: `{"mcpServers": {name: server}}`, a stdio server as
    /// `type`, `command`, `args`, `env` and an HTTP one as `type`, `url`, `headers`. A secret is
    /// `${VAR}` (after its prefix), which the CLI expands from its own environment.
    #[must_use]
    pub fn mcp_config(mcp: &McpResolution) -> Value {
        let render =
            |values: &BTreeMap<String, McpResolvedValue>| -> serde_json::Map<String, Value> {
                values
                    .iter()
                    .map(|(key, value)| {
                        let text = match value {
                            McpResolvedValue::Plain { value } => value.clone(),
                            McpResolvedValue::Secret { var, prefix, .. } => {
                                format!("{}${{{var}}}", prefix.as_deref().unwrap_or_default())
                            }
                        };
                        (key.clone(), Value::String(text))
                    })
                    .collect()
            };
        let servers: serde_json::Map<String, Value> = mcp
            .included
            .iter()
            .map(|spec| {
                let server = match &spec.transport {
                    McpResolvedTransport::Stdio { command, args, env } => json!({
                        "type": "stdio",
                        "command": command,
                        "args": args,
                        "env": render(env),
                    }),
                    McpResolvedTransport::Http { url, headers } => json!({
                        "type": "http",
                        "url": url,
                        "headers": render(headers),
                    }),
                };
                (spec.name.to_string(), server)
            })
            .collect();
        json!({ "mcpServers": servers })
    }

    /// The first stdin line of a prompting turn ([`RunRequest::permission_prompts`]): the prompt as
    /// a user message. No trailing newline.
    #[must_use]
    pub fn user_message(prompt: &str) -> String {
        json!({"type": "user", "message": {"role": "user", "content": prompt}}).to_string()
    }

    /// The stdin line that asks the CLI what it can do, for its commands with their
    /// descriptions (the init event names them only). Written after the prompt, which the CLI
    /// takes all the same. No trailing newline.
    #[must_use]
    pub fn commands_request() -> String {
        json!({
            "type": "control_request",
            "request_id": COMMANDS_REQUEST_ID,
            "request": {"subtype": "initialize"},
        })
        .to_string()
    }

    /// The stdin line that lets the `can_use_tool` request `request_id` run, with `input` (the
    /// request's own `input`, unchanged) as the tool's input. No trailing newline.
    #[must_use]
    pub fn allow_response(request_id: &str, input: &Value) -> String {
        control_response(
            request_id,
            json!({"behavior": "allow", "updatedInput": input}),
        )
    }

    /// The stdin line that answers the `AskUserQuestion` request `request_id`: an allow whose
    /// `updatedInput` is the request's `input` with `answers` added (question text to answer, as
    /// the Agent SDK documents it). No trailing newline.
    #[must_use]
    pub fn answer_response(request_id: &str, input: &Value, answers: &QuestionAnswers) -> String {
        let mut updated = input.clone();
        if let Value::Object(fields) = &mut updated {
            fields.insert("answers".to_owned(), json!(answers));
        } else {
            updated = json!({"answers": answers});
        }
        control_response(
            request_id,
            json!({"behavior": "allow", "updatedInput": updated}),
        )
    }

    /// The stdin line that refuses the `can_use_tool` request `request_id`; the model sees
    /// `message` (or [`DEFAULT_DENY_MESSAGE`]) as the tool's error. No trailing newline.
    #[must_use]
    pub fn deny_response(request_id: &str, message: Option<&str>) -> String {
        control_response(
            request_id,
            json!({"behavior": "deny", "message": message.unwrap_or(DEFAULT_DENY_MESSAGE)}),
        )
    }
}

const COMMANDS_REQUEST_ID: &str = "ot-commands";

/// Built-in commands that change the terminal UI or a session the app owns (its own `/clear`,
/// `/compact`, model, effort and MCP servers).
const HIDDEN_BUILTINS: &[&str] = &[
    "__remote-workflow",
    "agents",
    "auto-mode-setup",
    "autocompact",
    "clear",
    "color",
    "compact",
    "config",
    "effort",
    "extra-usage",
    "fast",
    "focus",
    "heapdump",
    "import",
    "mcp",
    "model",
    "output-style",
    "reload-plugins",
    "reload-skills",
    "rename",
    "usage-credits",
    "workflow-launch-exec",
];

/// The commands of an `initialize` answer. A custom command named like a built-in that is left
/// out is kept: only the CLI's own carry `builtin`.
fn listed_commands(raw: &Value) -> Option<Vec<AgentCommand>> {
    if raw.get("type")?.as_str()? != "control_response"
        || raw.pointer("/response/request_id")?.as_str()? != COMMANDS_REQUEST_ID
    {
        return None;
    }
    let commands = raw.pointer("/response/response/commands")?.as_array()?;
    Some(
        commands
            .iter()
            .filter_map(|command| {
                let name = command.get("name")?.as_str()?;
                if command.get("builtin").and_then(Value::as_bool) == Some(true)
                    && HIDDEN_BUILTINS.contains(&name)
                {
                    return None;
                }
                let description = command.get("description").and_then(Value::as_str);
                AgentCommand::reported(name, description.unwrap_or_default())
            })
            .collect(),
    )
}

/// What a refused tool call says when the user gave no reason.
pub const DEFAULT_DENY_MESSAGE: &str = "The user denied this tool call.";

fn control_response(request_id: &str, response: Value) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": response},
    })
    .to_string()
}

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const DEFAULT_EFFORT: &str = "medium";
const DEFAULT_MODEL: &str = "opus";
/// The working directory plus three `--add-dir`s.
const MAX_TARGETS: u32 = 4;
/// What the CLI reports as `contextWindow` for these models (the replay fixtures).
const CONTEXT_WINDOW: u64 = 1_000_000;

impl AgentDriver for ClaudeDriver {
    /// Claude's `--allowedTools Bash(entry)` matches exactly as OT's format reads (plan
    /// 01a2804e, Q16), and the app also answers its prompts from the list.
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Exact
    }

    fn id(&self) -> &'static str {
        "claude"
    }

    /// Anthropic's prompt caching docs: the cache lasts 5 minutes from its last use (the default; the 1 hour option is not what Claude Code's CLI sets).
    fn prompt_cache_lifetime(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs(300))
    }

    fn capabilities(&self) -> DriverCapabilities {
        let model = |id: &str, name: &str| ModelOption {
            id: id.to_owned(),
            name: name.to_owned(),
            is_default: id == DEFAULT_MODEL,
            context_window: Some(CONTEXT_WINDOW),
            removed: false,
        };
        DriverCapabilities {
            id: self.id().to_owned(),
            name: "Claude Code".to_owned(),
            models: vec![
                model("opus", "Opus"),
                model("sonnet", "Sonnet"),
                model("fable", "Fable"),
            ],
            efforts: EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            default_effort: DEFAULT_EFFORT.to_owned(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: MAX_TARGETS,
            target_required: true,
            fork: true,
            permission_prompts: true,
            steer: true,
            native_compact: true,
            allowed_commands: true,
            hide_skills: true,
            no_tools: true,
            mcp: true,
            images: true,
            native_subagents: true,
        }
    }

    /// Claude Code records the full id (`claude-sonnet-5-5`), and is run by the family's alias.
    fn listed_model(&self, native: &str) -> Option<String> {
        let (family, version) = native.strip_prefix("claude-")?.split_once('-')?;
        if !version.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        self.capabilities()
            .models
            .into_iter()
            .map(|model| model.id)
            .find(|id| id == family)
    }

    fn binary(&self) -> Option<Binary> {
        Some(BINARY)
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &request.adapted(&self.traits());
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
            env: Self::windows_shell(),
        })
    }

    /// Stage the turn's images into a folder of their own, which [`Self::args`] grants with
    /// `--add-dir`, so the agent can read this turn's images and no other upload.
    fn stage_images(&self, request: &mut RunRequest) -> Result<Option<StagedImages>, String> {
        StagedImages::stage_request(request)
    }

    fn account_source(&self) -> crate::AccountSource {
        crate::AccountSource::ClaudeAuthStatus
    }

    /// An API-key login and an operator-isolated config dir; a subscription login is found
    /// through `HOME` + `USER` (the Keychain). Never `CLAUDE_CODE_*` from a parent session.
    fn host_env(&self) -> HostEnv {
        HostEnv {
            keys: &["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR"],
            prefixes: &[],
        }
    }

    fn stdin_prelude(&self, request: &RunRequest) -> Vec<String> {
        if request.permission_prompts {
            let prompt = Self::prompt(&request.adapted(&self.traits()));
            vec![if request.steerable {
                // The CLI reports what it does with a message only when the message has an id
                // ([`ClaudeDecoder::steer`] waits for that report).
                identified_message(&Uuid::now_v7().to_string(), &prompt)
            } else {
                Self::user_message(&prompt)
            }]
            .into_iter()
            .chain(request.list_commands.then(Self::commands_request))
            .collect()
        } else {
            Vec::new()
        }
    }

    fn permission_response(
        &self,
        request_id: &str,
        decision: &PermissionDecision,
    ) -> Option<String> {
        Some(match decision {
            PermissionDecision::Allow { input } => Self::allow_response(request_id, input),
            PermissionDecision::Deny { message } => {
                Self::deny_response(request_id, message.as_deref())
            }
        })
    }

    /// A run that prompts has stdin open for messages; the one that does not is a full-access
    /// run nobody started.
    fn steers_run(&self, access: PermissionMode, unattended: bool) -> bool {
        !(access == PermissionMode::Bypass && unattended)
    }

    fn question_response(
        &self,
        request_id: &str,
        input: &Value,
        answers: &QuestionAnswers,
    ) -> Option<String> {
        Some(Self::answer_response(request_id, input, answers))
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
    /// The run's model, from the init event.
    model: Option<String>,
    /// The usage of the latest top-level assistant message: the last model call so far.
    last_call: Option<TokenUsage>,
    /// A `compact_boundary` whose summary message has not come yet: `(pre, post)` tokens.
    compacting: Option<(Option<u64>, Option<u64>)>,
    /// The subagents the run started, by the `Agent` call that started each (their id), open or
    /// ended (OT plan 95d8cd91).
    subagents: BTreeMap<String, bool>,
    /// The subagent each of its tool calls belongs to, so a subagent started by another goes
    /// under it.
    call_owner: BTreeMap<String, String>,
    /// The CLI reports what it does with each message (`command_lifecycle`): only then can it be
    /// steered, since that is what says a message was taken.
    reports_commands: bool,
    /// The steered messages (their `uuid`s) written and not yet started.
    steering: Vec<String>,
    /// The result of a run that ended with a steered message still to start: the CLI takes it as
    /// a turn of its own in the same process, so the run goes on until that one's result.
    held: Option<AgentEvent>,
    /// The CLI answered with its commands: the init event's bare names add nothing.
    listed: bool,
}

/// A user message with an id, which the CLI's `command_lifecycle` reports name it by.
fn identified_message(id: &str, content: &str) -> String {
    json!({"type": "user", "uuid": id, "message": {"role": "user", "content": content}}).to_string()
}

/// The result of two turns of one process, as one: the later outcome, answer and cost (the CLI
/// reports the process's total), and both turns' tokens and steps.
fn joined_results(earlier: AgentEvent, later: AgentEvent) -> AgentEvent {
    let AgentEvent::Finished {
        usage: first_usage,
        turns: first_turns,
        cost_usd: first_cost,
        ..
    } = earlier
    else {
        return later;
    };
    let AgentEvent::Finished {
        outcome,
        result,
        cost_usd,
        turns,
        usage,
        last_call_usage,
        context_window,
    } = later
    else {
        return later;
    };
    AgentEvent::Finished {
        outcome,
        result,
        cost_usd: cost_usd.or(first_cost),
        turns: match (first_turns, turns) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, b) => a.or(b),
        },
        usage: match (first_usage, usage) {
            (Some(a), Some(b)) => Some(TokenUsage {
                input: a.input.saturating_add(b.input),
                output: a.output.saturating_add(b.output),
                cache_read: a.cache_read.saturating_add(b.cache_read),
                cache_creation: a.cache_creation.saturating_add(b.cache_creation),
            }),
            (a, b) => a.or(b),
        },
        last_call_usage,
        context_window,
    }
}

/// The summary Claude Code writes after `/compact`: the text after its `Summary:` line, or the
/// whole message when it has none.
fn compact_summary(text: &str) -> String {
    text.split_once("\nSummary:\n")
        .map_or(text, |(_, summary)| summary)
        .trim()
        .to_owned()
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

/// A tool result's content as text: each block's text, and for an MCP resource block (embedded or
/// linked) its URI, so a result that carries an MCP App's `ui://` resource still names it.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| {
                b.get("text")
                    .or_else(|| b.pointer("/resource/uri"))
                    .or_else(|| b.get("uri").filter(|_| b["type"] == "resource_link"))
                    .and_then(Value::as_str)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

/// The questions of an `AskUserQuestion` input (`{questions: [{question, header, options:
/// [{label, description}], multiSelect}]}`); `None` when it has none or another shape, or when two
/// share a text: answers are filed under the question's text, so those could not both be answered.
fn questions_of(input: &Value) -> Option<Vec<Question>> {
    let questions: Vec<Question> = serde_json::from_value(input.get("questions")?.clone()).ok()?;
    let mut texts = std::collections::BTreeSet::new();
    let distinct = questions.iter().all(|q| texts.insert(q.question.as_str()));
    (!questions.is_empty() && distinct).then_some(questions)
}

impl ClaudeDecoder {
    /// The window of the run's model, else the largest the result reports.
    fn context_window(&self, usage: &BTreeMap<String, ModelUsage>) -> Option<u64> {
        // The init model can carry a suffix the report's key lacks (`[1m]`), so match by prefix.
        let of_run = self.model.as_deref().and_then(|model| {
            usage
                .iter()
                .find(|(key, _)| model.starts_with(key.as_str()))
                .and_then(|(_, entry)| entry.context_window)
        });
        of_run.or_else(|| usage.values().filter_map(|m| m.context_window).max())
    }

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

    /// A subagent began (`task_started`, or its first message): the event that opens its thread.
    fn start_subagent(
        &mut self,
        call: String,
        title: String,
        prompt: Option<String>,
    ) -> Vec<AgentEvent> {
        if self.subagents.contains_key(&call) {
            return Vec::new();
        }
        self.subagents.insert(call.clone(), true);
        vec![AgentEvent::SubagentStarted {
            parent: self.call_owner.get(&call).cloned(),
            id: call.clone(),
            call_id: Some(call),
            title,
            prompt,
        }]
    }

    /// A message a subagent wrote (`parent_tool_use_id` names the `Agent` call that started it).
    /// Its blocks are its own steps, not the run's; its prompt (a `user` text block) is already
    /// the thread's first line.
    fn subagent_message(&mut self, event: MessageEvent) -> Vec<AgentEvent> {
        let Some(call) = event.parent_tool_use_id.clone() else {
            return Vec::new();
        };
        let mut out = if self.subagents.contains_key(&call) {
            Vec::new()
        } else {
            let title = event
                .task_description
                .clone()
                .unwrap_or_else(|| "Subagent".to_owned());
            self.start_subagent(call.clone(), title, None)
        };
        let from_user = event.message.role == "user";
        for step in Self::blocks(&event.message.content) {
            match &step {
                AgentEvent::Text(_) if from_user => continue,
                AgentEvent::ToolCall { id, .. } => {
                    self.call_owner.insert(id.clone(), call.clone());
                }
                _ => {}
            }
            out.push(AgentEvent::Subagent {
                id: call.clone(),
                event: Box::new(step),
            });
        }
        out
    }

    fn event(&mut self, event: StreamJson) -> Vec<AgentEvent> {
        match event {
            // Read by `decode` ([`Self::lifecycle`]), which alone holds results back.
            StreamJson::CommandLifecycle(_) => Vec::new(),
            StreamJson::System(Open::Known(System::Init(init))) => {
                self.model = Some(init.model.clone());
                let mut events = vec![AgentEvent::SessionStarted {
                    session_id: init.session_id,
                    model: Some(init.model),
                }];
                // A run that did not ask: names alone, no way to tell a built-in apart.
                if !self.listed
                    && let Some(names) = init.slash_commands.as_array()
                {
                    events.push(AgentEvent::Commands(
                        names
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|name| !HIDDEN_BUILTINS.contains(name))
                            .filter_map(|name| AgentCommand::reported(name, ""))
                            .collect(),
                    ));
                }
                events
            }
            StreamJson::System(Open::Known(System::PermissionDenied(denied))) => {
                vec![AgentEvent::PermissionDenied {
                    tool: denied.tool_name,
                    message: denied.message,
                }]
            }
            StreamJson::System(Open::Known(System::CompactBoundary(boundary))) => {
                let meta = boundary.compact_metadata;
                self.compacting = Some((meta.pre_tokens, meta.post_tokens));
                Vec::new()
            }
            StreamJson::User(event) if event.is_synthetic && self.compacting.is_some() => {
                let (pre_tokens, post_tokens) = self.compacting.take().unwrap_or_default();
                let text = match &event.message.content {
                    Content::Text(text) => text.clone(),
                    Content::Blocks(_) => text_of(
                        &serde_json::to_value(&event.message.content).unwrap_or(Value::Null),
                    ),
                };
                vec![AgentEvent::Compacted {
                    summary: Some(compact_summary(&text)).filter(|s| !s.is_empty()),
                    pre_tokens,
                    post_tokens,
                }]
            }
            StreamJson::System(Open::Known(System::TaskStarted(task))) => {
                // A background command is a task too; only an `Agent` call's subagent is shown.
                let (Some(call), true) = (
                    task.tool_use_id.clone(),
                    task.task_type.as_deref() == Some("local_agent")
                        || task.subagent_type.is_some(),
                ) else {
                    return vec![other("system", System::TaskStarted(task))];
                };
                let title = task
                    .description
                    .clone()
                    .unwrap_or_else(|| "Subagent".to_owned());
                self.start_subagent(call, title, task.prompt)
            }
            StreamJson::System(Open::Known(System::TaskNotification(task))) => {
                let ended = task
                    .tool_use_id
                    .as_ref()
                    .is_some_and(|call| self.subagents.get(call) == Some(&true));
                match (ended, task.tool_use_id.clone()) {
                    (true, Some(call)) => {
                        self.subagents.insert(call.clone(), false);
                        let outcome = match task.status.as_str() {
                            "completed" => SubagentOutcome::Completed,
                            "stopped" | "killed" | "cancelled" => SubagentOutcome::Stopped,
                            other => SubagentOutcome::Failed {
                                message: Some(
                                    task.summary
                                        .clone()
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| other.to_owned()),
                                ),
                            },
                        };
                        vec![AgentEvent::SubagentEnded { id: call, outcome }]
                    }
                    _ => vec![other("system", System::TaskNotification(task))],
                }
            }
            StreamJson::System(Open::Known(
                system @ (System::TaskProgress(_)
                | System::TaskUpdated(_)
                | System::BackgroundTasksChanged(_)),
            )) => vec![other("system", system)],
            StreamJson::System(Open::Known(
                system @ (System::Status(_)
                | System::ThinkingTokens(_)
                | System::TaskSummary(_)
                | System::PostTurnSummary(_)
                | System::PermissionCheckStatus(_)),
            )) => {
                vec![other("system", system)]
            }
            StreamJson::System(Open::Unknown(raw)) => {
                vec![unknown_or_malformed::<System>("unknown/system", &raw)]
            }
            StreamJson::Assistant(event) | StreamJson::User(event)
                if event.parent_tool_use_id.is_some() =>
            {
                self.subagent_message(event)
            }
            // A subagent's partial text is not the run's: its whole messages carry it.
            StreamJson::StreamEvent(StreamEventEnvelope {
                parent_tool_use_id: Some(_),
                ..
            }) => Vec::new(),
            StreamJson::Assistant(event) | StreamJson::User(event) => {
                // A subagent's calls have their own context; only the main thread counts.
                if event.parent_tool_use_id.is_none()
                    && let Some(usage) = &event.message.usage
                    && event.message.role == "assistant"
                {
                    self.last_call = Some(usage.into());
                }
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
            StreamJson::ControlRequest(ControlRequest {
                request_id,
                request: Open::Known(ControlRequestBody::CanUseTool(can_use)),
            }) if can_use.tool_name == QUESTION_TOOL => match questions_of(&can_use.input) {
                Some(questions) => vec![AgentEvent::QuestionAsked {
                    request_id,
                    questions,
                    input: can_use.input,
                    tool_use_id: can_use.tool_use_id,
                }],
                // A question the host cannot show is still something to answer: as a prompt.
                None => {
                    tracing::warn!("claude AskUserQuestion with an unexpected input shape");
                    vec![AgentEvent::PermissionRequested {
                        request_id,
                        tool: can_use.tool_name,
                        input: can_use.input,
                        tool_use_id: can_use.tool_use_id,
                        description: can_use.description,
                        blocked_path: can_use.blocked_path,
                    }]
                }
            },
            StreamJson::ControlRequest(ControlRequest {
                request_id,
                request: Open::Known(ControlRequestBody::CanUseTool(can_use)),
            }) => vec![AgentEvent::PermissionRequested {
                request_id,
                tool: can_use.tool_name,
                input: can_use.input,
                tool_use_id: can_use.tool_use_id,
                description: can_use.description,
                blocked_path: can_use.blocked_path,
            }],
            StreamJson::ControlRequest(ControlRequest {
                request: Open::Unknown(raw),
                ..
            }) => vec![unknown_or_malformed::<ControlRequestBody>(
                "unknown/control_request",
                &raw,
            )],
            StreamJson::Result(result) => {
                let outcome = if result.api_error_status == Some(429) {
                    Outcome::UsageLimited(self.rejected.take().unwrap_or(UsageLimit {
                        window: None,
                        resets_at: None,
                    }))
                } else if result.is_error
                    && result
                        .result
                        .as_deref()
                        .is_some_and(crate::driver::is_context_overflow)
                {
                    Outcome::ContextOverflow {
                        message: result.result.clone().unwrap_or_default(),
                    }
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
                // A compaction whose summary never came still happened.
                let mut events: Vec<AgentEvent> = self
                    .compacting
                    .take()
                    .map(|(pre_tokens, post_tokens)| AgentEvent::Compacted {
                        summary: None,
                        pre_tokens,
                        post_tokens,
                    })
                    .into_iter()
                    .collect();
                events.push(AgentEvent::Finished {
                    outcome,
                    result: result.result.map(|r| r.trim().to_owned()),
                    cost_usd: result.total_cost_usd,
                    turns: result.num_turns,
                    usage: result.usage.as_ref().map(TokenUsage::from),
                    last_call_usage: self.last_call.take(),
                    context_window: self.context_window(&result.model_usage),
                });
                events
            }
        }
    }
}

impl ClaudeDecoder {
    /// What the CLI says it did with the message `id`: `queued`, `started`, `completed`, or that
    /// it dropped it.
    fn lifecycle(&mut self, id: &str, state: &str) -> Vec<AgentEvent> {
        self.reports_commands = true;
        let Some(at) = self.steering.iter().position(|sent| sent == id) else {
            return Vec::new();
        };
        let taken = match state {
            "queued" => return Vec::new(),
            "started" | "completed" => true,
            _ => false,
        };
        let mut events = vec![AgentEvent::Steered {
            id: self.steering.remove(at),
            taken,
        }];
        // Nothing more is coming for a result held for a message the CLI dropped.
        if !taken && self.steering.is_empty() {
            events.extend(self.held.take());
        }
        events
    }

    /// Hold the result of `events` back while a steered message is still to start, and join it to
    /// the one held before.
    fn hold_result(&mut self, events: Vec<AgentEvent>) -> Vec<AgentEvent> {
        let mut out = Vec::with_capacity(events.len());
        for event in events {
            if !matches!(event, AgentEvent::Finished { .. }) {
                out.push(event);
                continue;
            }
            let event = match self.held.take() {
                Some(held) => joined_results(held, event),
                None => event,
            };
            if self.steering.is_empty() {
                out.push(event);
            } else {
                self.held = Some(event);
            }
        }
        out
    }
}

impl Decoder for ClaudeDecoder {
    fn steer(&mut self, steer: &Steer) -> Option<String> {
        if !self.reports_commands {
            return None;
        }
        self.steering.push(steer.id.clone());
        Some(identified_message(&steer.id, &steer.text))
    }

    fn at_end(&mut self) -> Vec<AgentEvent> {
        self.held.take().into_iter().collect()
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        match parse_line(line) {
            None => Vec::new(),
            Some(Line::Noise(text)) => vec![other("noise", text)],
            Some(Line::Event(event)) => match *event {
                Open::Unknown(raw) => {
                    if let Some(commands) = listed_commands(&raw) {
                        self.listed = true;
                        return vec![AgentEvent::Commands(commands)];
                    }
                    vec![unknown_or_malformed::<StreamJson>("unknown/event", &raw)]
                }
                Open::Known(StreamJson::CommandLifecycle(command)) => {
                    self.lifecycle(&command.command_uuid, &command.state)
                }
                Open::Known(event) => {
                    let events = self.event(event);
                    self.hold_result(events)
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

    fn args(request: &RunRequest) -> Vec<String> {
        ClaudeDriver::args(request)
    }

    fn outcome_of(result_line: &str) -> Outcome {
        match ClaudeDecoder::default().decode(result_line).pop() {
            Some(AgentEvent::Finished { outcome, .. }) => outcome,
            other => panic!("no finish: {other:?}"),
        }
    }

    #[test]
    fn a_recorded_model_id_maps_to_its_listed_family() {
        let driver = ClaudeDriver::default();
        for (native, listed) in [
            ("claude-opus-5-5", Some("opus")),
            ("claude-sonnet-5-5", Some("sonnet")),
            ("claude-sonnet-4-5-20250929", Some("sonnet")),
            ("claude-fable-5-2", Some("fable")),
            ("claude-haiku-5-5", None),
            ("claude-3-5-sonnet-20241022", None),
            ("claude-opus", None),
            ("claude-opus-", None),
            ("claude-opus-mine", None),
            ("gpt-5.6-terra", None),
            ("sonnet-5-5", None),
            ("<synthetic>", None),
            ("", None),
        ] {
            assert_eq!(driver.listed_model(native).as_deref(), listed, "{native:?}");
        }
    }

    /// Claude Code ends a turn whose conversation no longer fits as an error result whose text is
    /// "Prompt is too long" (its own wording); written by hand, no such run could be recorded.
    #[test]
    fn a_prompt_too_long_result_is_a_context_overflow() {
        let line = r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":null,"duration_ms":10,"num_turns":1,"result":"Prompt is too long","session_id":"s","total_cost_usd":0}"#;
        assert!(matches!(outcome_of(line), Outcome::ContextOverflow { .. }));
        for other in [
            "You've hit your limit · resets 5pm",
            "API Error: Claude's response exceeded the 32000 output token maximum.",
            "API Error: Unable to connect to API (ECONNREFUSED)",
        ] {
            let line = serde_json::json!({"type":"result","subtype":"success","is_error":true,"api_error_status":null,"duration_ms":10,"num_turns":1,"result":other,"session_id":"s"}).to_string();
            assert!(
                matches!(outcome_of(&line), Outcome::Error { .. }),
                "{other}"
            );
        }
    }

    fn pairs(args: &[String], flag: &str) -> Vec<String> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].clone())
            .collect()
    }

    fn prompting(permission: PermissionMode) -> Vec<String> {
        args(&RunRequest {
            permission,
            permission_prompts: true,
            ..RunRequest::new("hi", Uuid::nil())
        })
    }

    #[test]
    fn a_resource_in_a_tool_result_is_named_by_its_uri() {
        let content = json!([
            {"type": "text", "text": "Sunny"},
            {"type": "resource", "resource": {"uri": "ui://demo/forecast", "mimeType": "text/html", "text": "<p>"}},
            {"type": "resource_link", "uri": "ui://demo/link", "name": "l"},
            {"type": "image", "data": "AAAA", "mimeType": "image/png"},
        ]);
        assert_eq!(
            text_of(&content),
            "Sunny\nui://demo/forecast\nui://demo/link"
        );
    }

    #[test]
    fn a_prompting_turn_asks_over_stdin_and_has_no_prompt_argument() {
        let args = prompting(PermissionMode::Default);
        assert_eq!(pairs(&args, "--input-format"), ["stream-json"]);
        assert_eq!(pairs(&args, "--permission-prompts"), ["host"]);
        assert_eq!(pairs(&args, "--permission-prompt-tool"), ["stdio"]);
        assert_eq!(pairs(&args, "--permission-mode"), ["manual"]);
        assert!(!args.contains(&"--".to_owned()) && !args.contains(&"hi".to_owned()));
        // Each mode keeps its own flag. Full access prompts too: it approves every tool, but a
        // clarifying question (AskUserQuestion) still reaches the host.
        assert_eq!(
            pairs(&prompting(PermissionMode::AcceptEdits), "--permission-mode"),
            ["acceptEdits"]
        );
        let full = prompting(PermissionMode::Bypass);
        assert_eq!(pairs(&full, "--permission-mode"), ["bypassPermissions"]);
        assert_eq!(pairs(&full, "--permission-prompt-tool"), ["stdio"]);
    }

    #[test]
    fn without_prompts_the_argv_is_the_plain_one() {
        let args = args(&RunRequest::new("hi", Uuid::nil()));
        assert_eq!(args[args.len() - 2..], ["--", "hi"]);
        for flag in [
            "--input-format",
            "--permission-prompts",
            "--permission-prompt-tool",
            "--permission-mode",
        ] {
            assert!(!args.contains(&flag.to_owned()), "{flag}");
        }
    }

    #[test]
    fn the_stdin_frames_have_the_protocol_shape() {
        let user: Value =
            serde_json::from_str(&ClaudeDriver::user_message("do \"it\"")).expect("json");
        assert_eq!(
            user,
            json!({"type": "user", "message": {"role": "user", "content": "do \"it\""}})
        );
        let input = json!({"command": "echo hello > out.txt"});
        let allow: Value =
            serde_json::from_str(&ClaudeDriver::allow_response("r-1", &input)).expect("json");
        assert_eq!(
            allow,
            json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": "r-1",
                "response": {"behavior": "allow", "updatedInput": input},
            }})
        );
        let deny: Value =
            serde_json::from_str(&ClaudeDriver::deny_response("r-2", Some("no"))).expect("json");
        assert_eq!(deny["response"]["request_id"], "r-2");
        assert_eq!(
            deny["response"]["response"],
            json!({"behavior": "deny", "message": "no"})
        );
        let default: Value =
            serde_json::from_str(&ClaudeDriver::deny_response("r-3", None)).expect("json");
        assert_eq!(
            default["response"]["response"]["message"],
            DEFAULT_DENY_MESSAGE
        );
        assert!(
            !ClaudeDriver::user_message("a\nb").contains('\n'),
            "one line"
        );
    }

    fn mcp_set() -> McpResolution {
        use ot_api::domain::McpName;
        let name = |n: &str| n.parse::<McpName>().expect("slug");
        McpResolution {
            included: vec![
                McpServerSpec {
                    name: name("github"),
                    transport: McpResolvedTransport::Http {
                        url: "https://api.githubcopilot.com/mcp/".to_owned(),
                        headers: BTreeMap::from([(
                            "Authorization".to_owned(),
                            McpResolvedValue::Secret {
                                var: "OT_MCP_GITHUB_AUTHORIZATION".to_owned(),
                                prefix: Some("Bearer ".to_owned()),
                                secret_ref: "mcp/x/header:Authorization".to_owned(),
                            },
                        )]),
                    },
                    allowed_tools: vec!["*".to_owned()],
                },
                McpServerSpec {
                    name: name("pg"),
                    transport: McpResolvedTransport::Stdio {
                        command: "uvx".to_owned(),
                        args: vec!["postgres-mcp@0.3.0".to_owned()],
                        env: BTreeMap::from([
                            (
                                "DATABASE_URI".to_owned(),
                                McpResolvedValue::Secret {
                                    var: "OT_MCP_PG_DATABASE_URI".to_owned(),
                                    prefix: None,
                                    secret_ref: "mcp/y/env:DATABASE_URI".to_owned(),
                                },
                            ),
                            (
                                "MODE".to_owned(),
                                McpResolvedValue::Plain {
                                    value: "ro".to_owned(),
                                },
                            ),
                        ]),
                    },
                    allowed_tools: vec!["query".to_owned(), "list_schemas".to_owned()],
                },
            ],
            skipped: Vec::new(),
        }
    }

    #[test]
    fn hidden_skills_are_denied_skill_calls_one_value_each() {
        let args = args(&RunRequest {
            hidden_skills: vec!["deploy".to_owned(), "plugin:blog".to_owned()],
            ..RunRequest::new("hi", Uuid::nil())
        });
        let at = args
            .iter()
            .position(|a| a == "--disallowedTools")
            .expect("--disallowedTools");
        assert_eq!(
            args[at + 1..at + 3],
            ["Skill(deploy)", "Skill(plugin:blog)"]
        );
        assert_eq!(args[args.len() - 2..], ["--", "hi"]);
        let none = ClaudeDriver::args(&RunRequest::new("hi", Uuid::nil()));
        assert!(!none.contains(&"--disallowedTools".to_owned()));
    }

    #[test]
    fn a_run_without_tools_gets_no_servers_or_commands() {
        let args = args(&RunRequest {
            no_tools: true,
            mcp: Some(mcp_set()),
            allowed_commands: vec!["ls *".to_owned()],
            ..RunRequest::new("hi", Uuid::nil())
        });
        assert_eq!(pairs(&args, "--tools"), [""]);
        assert_eq!(pairs(&args, "--mcp-config"), [r#"{"mcpServers":{}}"#]);
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        assert!(!args.contains(&"--allowedTools".to_owned()));
    }

    #[test]
    fn an_mcp_set_is_strict_and_carries_only_references() {
        let args = args(&RunRequest {
            mcp: Some(mcp_set()),
            ..RunRequest::new("hi", Uuid::nil())
        });
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        let config: Value =
            serde_json::from_str(&pairs(&args, "--mcp-config")[0]).expect("json config");
        assert_eq!(
            config["mcpServers"]["github"],
            json!({
                "type": "http",
                "url": "https://api.githubcopilot.com/mcp/",
                "headers": {"Authorization": "Bearer ${OT_MCP_GITHUB_AUTHORIZATION}"},
            })
        );
        assert_eq!(
            config["mcpServers"]["pg"],
            json!({
                "type": "stdio",
                "command": "uvx",
                "args": ["postgres-mcp@0.3.0"],
                "env": {"DATABASE_URI": "${OT_MCP_PG_DATABASE_URI}", "MODE": "ro"},
            })
        );
        assert_eq!(
            pairs(&args, "--allowedTools"),
            ["mcp__github,mcp__pg__query,mcp__pg__list_schemas"]
        );
        // The prompt still comes last, after the separator.
        assert_eq!(args[args.len() - 2..], ["--", "hi"]);
    }

    #[test]
    fn no_secret_value_reaches_the_argv() {
        // The set carries only references; a value would have to be smuggled in by a caller, and
        // the argv is built from the set alone.
        let args = args(&RunRequest {
            mcp: Some(mcp_set()),
            ..RunRequest::new("hi", Uuid::nil())
        })
        .join(" ");
        for leaked in ["mcp/x/header", "mcp/y/env", "ghp_", "postgresql://"] {
            assert!(!args.contains(leaked), "{leaked}");
        }
    }

    #[test]
    fn an_empty_set_still_shuts_out_the_users_servers() {
        let args = args(&RunRequest {
            mcp: Some(McpResolution::default()),
            ..RunRequest::new("hi", Uuid::nil())
        });
        assert_eq!(pairs(&args, "--mcp-config"), [r#"{"mcpServers":{}}"#]);
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        assert!(!args.contains(&"--allowedTools".to_owned()));
        // Without a set, the CLI's own MCP configuration is left alone.
        let plain = ClaudeDriver::args(&RunRequest::new("hi", Uuid::nil()));
        assert!(!plain.contains(&"--strict-mcp-config".to_owned()));
    }

    #[test]
    fn no_add_dirs_no_flag() {
        assert!(!args(&RunRequest::new("hi", Uuid::nil())).contains(&"--add-dir".to_owned()));
    }

    #[test]
    fn each_add_dir_is_its_own_flag_before_the_prompt() {
        let request = RunRequest {
            add_dirs: vec![PathBuf::from("/a b"), PathBuf::from("/c")],
            ..RunRequest::new("--add-dir /x", Uuid::nil())
        };
        let args = args(&request);
        assert_eq!(pairs(&args, "--add-dir"), ["/a b", "/c"]);
        let sep = args.iter().position(|a| a == "--").expect("separator");
        assert!(args[..sep].iter().filter(|a| *a == "--add-dir").count() == 2);
        assert_eq!(args[sep + 1..], ["--add-dir /x"]);
    }

    #[test]
    fn a_fork_resumes_the_source_into_a_new_session_id() {
        let new = Uuid::from_u128(7);
        let request = RunRequest {
            session: Session::Fork {
                from: "src".to_owned(),
                new,
            },
            ..RunRequest::new("hi", Uuid::nil())
        };
        let args = args(&request);
        assert_eq!(pairs(&args, "--resume"), ["src"]);
        assert_eq!(pairs(&args, "--session-id"), [new.to_string()]);
        assert!(args.contains(&"--fork-session".to_owned()));
        // The three flags stay together, ahead of the prompt.
        let resume = args.iter().position(|a| a == "--resume").expect("resume");
        assert_eq!(
            args[resume..resume + 5],
            [
                "--resume",
                "src",
                "--fork-session",
                "--session-id",
                &new.to_string()
            ]
        );
    }

    #[test]
    fn every_access_mode_has_its_permission_flag() {
        let flag = |access: ChatAccess| {
            pairs(
                &args(&RunRequest {
                    permission: access.into(),
                    ..RunRequest::new("hi", Uuid::nil())
                }),
                "--permission-mode",
            )
        };
        assert!(flag(ChatAccess::Supervised).is_empty());
        assert_eq!(flag(ChatAccess::AutoAcceptEdits), ["acceptEdits"]);
        assert_eq!(flag(ChatAccess::Auto), ["auto"]);
        assert_eq!(flag(ChatAccess::FullAccess), ["bypassPermissions"]);
    }

    #[test]
    fn auto_falls_back_to_the_highest_offered_mode_below_it_never_above() {
        use crate::driver::AgentDriver as _;
        let claude = ClaudeDriver::default().capabilities();
        assert_eq!(claude.access_for(ChatAccess::Auto), Some(ChatAccess::Auto));
        let agy = crate::antigravity::AntigravityDriver::default().capabilities();
        assert_eq!(
            agy.access_for(ChatAccess::Auto),
            Some(ChatAccess::AutoAcceptEdits)
        );
        let goose = crate::goose::GooseDriver::default().capabilities();
        assert_eq!(goose.access_for(ChatAccess::Auto), None);
        assert_eq!(
            goose.access_for(ChatAccess::FullAccess),
            Some(ChatAccess::FullAccess)
        );
    }

    #[test]
    fn access_maps_onto_permission_modes() {
        assert_eq!(
            PermissionMode::from(ChatAccess::Supervised),
            PermissionMode::Default
        );
        assert_eq!(
            PermissionMode::from(ChatAccess::AutoAcceptEdits),
            PermissionMode::AcceptEdits
        );
        assert_eq!(
            PermissionMode::from(ChatAccess::FullAccess),
            PermissionMode::Bypass
        );
    }

    #[test]
    fn every_effort_is_accepted_and_emitted() {
        for effort in EFFORTS {
            let request = RunRequest {
                effort: Some((*effort).to_owned()),
                ..RunRequest::new("hi", Uuid::nil())
            };
            let spec = ClaudeDriver::default().command(&request).expect("accepted");
            let args: Vec<String> = spec
                .args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            assert_eq!(pairs(&args, "--effort"), [*effort]);
        }
    }

    #[test]
    fn capabilities_are_claudes_and_self_consistent() {
        let caps = ClaudeDriver::default().capabilities();
        assert_eq!(caps.id, "claude");
        assert_eq!(caps.efforts, EFFORTS);
        assert!(caps.efforts.contains(&caps.default_effort));
        assert_eq!(caps.default_effort, "medium");
        let defaults: Vec<_> = caps.models.iter().filter(|m| m.is_default).collect();
        assert_eq!(defaults.len(), 1);
        assert_eq!(defaults[0].id, "opus");
        let ids: Vec<_> = caps.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["opus", "sonnet", "fable"]);
        assert_eq!(caps.access_modes, ChatAccess::ALL);
        assert_eq!(caps.max_targets, 4);
        assert!(caps.target_required);
        assert!(caps.fork);
        assert!(caps.permission_prompts);
    }

    #[test]
    fn claude_takes_its_session_id_and_a_system_prompt_flag() {
        let driver = ClaudeDriver::default();
        assert_eq!(driver.binary(), Some(BINARY));
        assert_eq!(BINARY.name, "claude");
        assert_eq!(BINARY.override_env, "OT_CLAUDE_BIN");
        let traits = driver.traits();
        assert_eq!(traits, crate::DriverTraits::default());
        assert_eq!(traits.session_ids, crate::SessionIds::Requested);
        assert_eq!(traits.system_prompt, crate::SystemPrompt::Flag);
        assert!(!traits.cwd_as_add_dir && traits.close_stdin);
    }

    #[test]
    fn capabilities_serialize_in_camel_case() {
        let json = serde_json::to_value(ClaudeDriver::default().capabilities()).expect("json");
        assert_eq!(json["maxTargets"], 4);
        assert_eq!(json["targetRequired"], true);
        assert_eq!(json["permissionPrompts"], true);
        assert_eq!(json["defaultEffort"], "medium");
        assert_eq!(json["accessModes"][2], "auto");
        assert_eq!(json["accessModes"][3], "fullAccess");
        assert_eq!(json["models"][0]["isDefault"], true);
    }

    #[test]
    fn images_are_listed_in_a_preamble_and_their_folder_is_granted() {
        let request = RunRequest {
            images: vec![
                PathBuf::from("/att/.turn-1/a.png"),
                PathBuf::from("/att/.turn-1/b b.jpg"),
            ],
            add_dirs: vec![PathBuf::from("/repo2")],
            ..RunRequest::new("what is this?", Uuid::nil())
        };
        let argv = args(&request);
        assert_eq!(pairs(&argv, "--add-dir"), ["/repo2", "/att/.turn-1"]);
        let sep = argv.iter().position(|a| a == "--").expect("separator");
        assert_eq!(
            argv[sep + 1..],
            [
                "The user attached these images (absolute paths). View each one with your Read \
              tool before answering:\n- /att/.turn-1/a.png\n- /att/.turn-1/b b.jpg\n\n\
              what is this?"
            ]
        );

        // Without images the prompt is as given and nothing more is granted.
        let plain = args(&RunRequest::new("what is this?", Uuid::nil()));
        assert!(!plain.contains(&"--add-dir".to_owned()));
        assert_eq!(plain[plain.len() - 1], "what is this?");
    }

    #[test]
    fn a_prompting_turn_sends_the_preamble_over_stdin() {
        let request = RunRequest {
            images: vec![PathBuf::from("/att/.turn-1/a.png")],
            permission_prompts: true,
            ..RunRequest::new("hi", Uuid::nil())
        };
        let driver = ClaudeDriver::default();
        let prelude = driver.stdin_prelude(&request);
        assert_eq!(prelude.len(), 1);
        let line: Value = serde_json::from_str(&prelude[0]).expect("json");
        let content = line["message"]["content"].as_str().expect("text");
        assert!(
            content.contains("\n- /att/.turn-1/a.png\n\nhi"),
            "{content}"
        );
        assert_eq!(pairs(&args(&request), "--add-dir"), ["/att/.turn-1"]);
    }

    #[test]
    fn staging_links_the_images_into_a_turn_folder_removed_after_the_run() {
        let root = tempfile::tempdir().expect("tempdir");
        let one = root.path().join("one.png");
        let two = root.path().join("two.gif");
        std::fs::write(&one, b"png").expect("write");
        std::fs::write(&two, b"gif").expect("write");
        let mut request = RunRequest {
            images: vec![one.clone(), two, one],
            ..RunRequest::new("hi", Uuid::nil())
        };
        let staged = ClaudeDriver::default()
            .stage_images(&mut request)
            .expect("staged")
            .expect("a folder");
        let dir = staged.dir().to_owned();
        assert_eq!(dir.parent(), Some(root.path()));
        assert!(
            dir.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(".turn-"))
        );
        assert_eq!(request.images, [dir.join("one.png"), dir.join("two.gif")]);
        assert_eq!(std::fs::read(&request.images[1]).expect("read"), b"gif");
        assert_eq!(pairs(&args(&request), "--add-dir"), [dir.to_string_lossy()]);
        drop(staged);
        assert!(!dir.exists());

        // No images, nothing staged.
        let mut plain = RunRequest::new("hi", Uuid::nil());
        assert!(
            ClaudeDriver::default()
                .stage_images(&mut plain)
                .expect("ok")
                .is_none()
        );
        // A missing file fails the run, leaving nothing behind.
        let mut missing = RunRequest {
            images: vec![root.path().join("gone.png")],
            ..RunRequest::new("hi", Uuid::nil())
        };
        assert!(ClaudeDriver::default().stage_images(&mut missing).is_err());
        let left: Vec<_> = std::fs::read_dir(root.path())
            .expect("list")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".turn-"))
            .collect();
        assert!(left.is_empty());
    }

    #[test]
    fn claude_takes_images() {
        assert!(ClaudeDriver::default().capabilities().images);
    }

    #[test]
    fn lists_commands_with_descriptions_and_keeps_the_app_s_own_out() {
        let request = RunRequest {
            permission_prompts: true,
            list_commands: true,
            ..RunRequest::new("/probe", Uuid::nil())
        };
        let prelude = ClaudeDriver::default().stdin_prelude(&request);
        // The prompt stays the first line.
        assert_eq!(prelude[0], ClaudeDriver::user_message("/probe"));
        assert_eq!(prelude[1], ClaudeDriver::commands_request());

        let mut decoder = ClaudeDecoder::default();
        let answer = json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": "ot-commands", "response": {"commands": [
            {"name": "probe", "description": "Say the probe word (project)"},
            {"name": "compact", "description": "Free up context", "builtin": true},
            {"name": "model", "description": "My own", "argumentHint": ""},
            {"name": "review", "description": "Review", "builtin": true},
        ]}}});
        let events = decoder.decode(&answer.to_string());
        let [AgentEvent::Commands(commands)] = events.as_slice() else {
            panic!("{events:?}");
        };
        let names: Vec<_> = commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["probe", "model", "review"]);
        assert_eq!(commands[0].description, "Say the probe word (project)");
    }

    #[test]
    fn a_command_stays_ahead_of_the_image_preamble() {
        let mut request = RunRequest::new("/probe now", Uuid::nil());
        request.images = vec![PathBuf::from("/tmp/a.png")];
        let prompt = ClaudeDriver::prompt(&request);
        assert!(prompt.starts_with("/probe now\n\n"), "{prompt}");
        assert!(prompt.contains("/tmp/a.png"));
    }
}
