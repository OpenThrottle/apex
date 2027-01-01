//! `ot mcp install|uninstall|status|repair`: register `ot-mcp` with Claude Code and Codex as the
//! user-scope server `openthrottle-apex` (plan 9120e913, D10 and D11).
//!
//! Each registration carries its own outside-agent token in `OT_MCP_TOKEN` (OT plan 01a23a7f):
//! `install` asks otd to issue one at the chosen tier, `repair` keeps the one there, and
//! `uninstall` revokes it. A registration from before tiers has none and so has the whole agent
//! surface; `install` replaces it with a scoped one.
//!
//! The registration is always the canonical bundle path of `ot-mcp` (the sibling of the
//! canonicalized `ot`), never a symlink to it, so it survives the link being removed.
//!
//! The logic takes the bundle path, both PATHs and the per-CLI overrides as arguments and reads no
//! globals, so the tests run against fake `claude` and `codex` scripts. [`run`] supplies the real
//! ones. `ot` is often started by the macOS app, whose PATH is launchd's bare one, so the client
//! CLIs are looked up on the daemon's effective PATH first, then on this process's.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Args as ClapArgs, Subcommand, ValueEnum};
use serde::Serialize;

use ot_client::domain::{AgentClientId, AgentClientKind, AgentTier};
use ot_client::{AGENT_TOKEN_ENV, NewAgentClient, OtApiClient as _};

use crate::cli_tools::{effective_path, in_bundle};
use crate::daemon::{Where, call_timeout, connect};

/// The server name in both clients.
pub(crate) const SERVER: &str = "openthrottle-apex";

/// A registration is repaired only when its command ends like this (D11).
const BUNDLE_SUFFIX: &str = if cfg!(windows) {
    r"\OpenThrottle\ot-mcp.exe"
} else {
    "OpenThrottle.app/Contents/MacOS/ot-mcp"
};

/// `claude mcp get` health-checks the server, which may start it: allow for that.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, ClapArgs)]
pub(crate) struct Common {
    /// Only this client. Default: every client; one that is not installed is skipped.
    #[arg(long, value_enum)]
    client: Option<Client>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Register `ot-mcp` (the app's own copy) as `openthrottle-apex`, at user scope, with its own
    /// token. Does nothing, successfully, when it is already registered and its token works;
    /// renews a token that lapsed, and replaces an entry that has another command.
    Install {
        #[command(flatten)]
        common: Common,
        /// Register an `ot-mcp` that is not inside an OpenThrottle.app bundle.
        #[arg(long)]
        force: bool,
        /// What the agent may do: `read-only` (read plans, tasks, chats and notes), `launch` (also
        /// create and update them, and start or message chats) or `full` (also delete, and
        /// automations). Change it later in the app's Connected agents. otd must be running.
        #[arg(long, value_enum, default_value_t = Tier::Launch)]
        tier: Tier,
    },
    /// Remove the `openthrottle-apex` registration when it is ours: the bundle's `ot-mcp`, current
    /// or stale. A customised entry is left alone.
    Uninstall {
        #[command(flatten)]
        common: Common,
    },
    /// Show, per client, whether `openthrottle-apex` is `connected`, `stale` (an older or moved
    /// app), `customised`, `not connected`, or the client is missing.
    Status {
        #[command(flatten)]
        common: Common,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Point a stale registration at this app. Never creates one, never touches a customised one,
    /// and prints nothing when nothing changes. The app runs it at every launch.
    Repair {
        #[command(flatten)]
        common: Common,
    },
}

/// `--tier`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Tier {
    ReadOnly,
    Launch,
    Full,
}

impl From<Tier> for AgentTier {
    fn from(tier: Tier) -> Self {
        match tier {
            Tier::ReadOnly => Self::ReadOnly,
            Tier::Launch => Self::Launch,
            Tier::Full => Self::Full,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Client {
    Claude,
    Codex,
}

impl Client {
    const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    /// The per-CLI override the agent drivers honour too.
    fn override_env(self) -> &'static str {
        match self {
            Self::Claude => "OT_CLAUDE_BIN",
            Self::Codex => "OT_CODEX_BIN",
        }
    }

    /// The name the client's agent client is given in otd, and its kind.
    fn agent(self) -> (&'static str, AgentClientKind) {
        match self {
            Self::Claude => ("Claude Code", AgentClientKind::ClaudeCode),
            Self::Codex => ("Codex", AgentClientKind::Codex),
        }
    }

    fn add_args(self, ot_mcp: &Path, token: Option<&str>) -> Vec<String> {
        let command = ot_mcp.display().to_string();
        let env: Vec<String> = token
            .map(|token| vec!["--env".to_owned(), format!("{AGENT_TOKEN_ENV}={token}")])
            .unwrap_or_default();
        // The name comes first: `claude mcp add` takes `--env <env...>`, which would swallow a name
        // that followed it. The `--` before the command is what ends the list.
        let mut args: Vec<String> = ["mcp", "add", SERVER].map(str::to_owned).into();
        if self == Self::Claude {
            args.extend(["--scope", "user"].map(str::to_owned));
        }
        args.extend(env);
        args.extend(["--".to_owned(), command]);
        args
    }

    fn remove_args(self) -> Vec<String> {
        match self {
            Self::Claude => ["mcp", "remove", SERVER, "--scope", "user"]
                .map(str::to_owned)
                .into(),
            Self::Codex => ["mcp", "remove", SERVER].map(str::to_owned).into(),
        }
    }

    fn get_args(self) -> Vec<String> {
        match self {
            Self::Claude => ["mcp", "get", SERVER].map(str::to_owned).into(),
            Self::Codex => ["mcp", "get", SERVER, "--json"].map(str::to_owned).into(),
        }
    }
}

/// What `status` reports for one client. Serialized as `snake_case`
/// (`not_connected`, `client_missing`); [`State::label`] is the text form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    /// Registered with this app's `ot-mcp`.
    Connected,
    /// Registered with another OpenThrottle app's `ot-mcp` (moved, renamed, trashed).
    Stale,
    /// Registered with anything else, or with arguments or environment this tool does not manage.
    Customised,
    /// No `openthrottle-apex` at user scope.
    NotConnected,
    /// The client's CLI was not found.
    ClientMissing,
}

impl State {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Stale => "stale",
            Self::Customised => "customised",
            Self::NotConnected => "not connected",
            Self::ClientMissing => "client missing",
        }
    }
}

/// What a client holds under [`SERVER`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Registration {
    Absent,
    Present {
        command: String,
        /// Arguments, or environment other than [`AGENT_TOKEN_ENV`]: a hand-made entry.
        has_extras: bool,
        /// The outside-agent token in [`AGENT_TOKEN_ENV`], if it carries one.
        token: Option<String>,
    },
}

/// The agent client a token names: the part before its `.` (ADR-10's `<id>.<secret>`).
fn token_client(token: &str) -> Option<AgentClientId> {
    token.split_once('.').and_then(|(id, _)| id.parse().ok())
}

/// No tokens: for removing everything (`ot uninstall`), where otd and its data go too, so there is
/// nothing to revoke.
#[derive(Debug)]
pub(crate) struct NoTokens;

impl Tokens for NoTokens {
    fn issue(&mut self, _client: Client) -> anyhow::Result<String> {
        anyhow::bail!("no token can be issued here")
    }

    fn revoke(&mut self, _token: &str) {}

    fn renew(&mut self, _id: AgentClientId) -> anyhow::Result<String> {
        anyhow::bail!("no token can be renewed here")
    }
}

/// Who issues and revokes the tokens registrations carry: otd, or a fake in tests.
pub(crate) trait Tokens {
    /// A new token for `client`'s registration.
    fn issue(&mut self, client: Client) -> anyhow::Result<String>;
    /// Revoke the agent client `token` belongs to. Best effort: one already gone is fine.
    fn revoke(&mut self, token: &str);
    /// Whether a registered `token` still signs in. Best effort: when otd cannot tell, it is
    /// taken as working, so install never churns a registration it is unsure about.
    fn check(&mut self, token: &str) -> TokenCheck {
        let _ = token;
        TokenCheck::Valid
    }
    /// A new token for the agent client `id`, which keeps its tier; the old token stops working.
    fn renew(&mut self, id: AgentClientId) -> anyhow::Result<String>;
}

/// What a registered token is worth now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenCheck {
    /// It signs in.
    Valid,
    /// Its agent client is still connected, but the token no longer signs in: it lapsed after 30
    /// days unused, or was renewed in the app. Renewing keeps its tier.
    Lapsed(AgentClientId),
    /// Its agent client was revoked.
    Revoked,
}

/// Where the client CLIs are looked up.
#[derive(Debug)]
pub(crate) struct Lookup<'a> {
    /// The daemon's effective PATH; empty when it could not be asked. Searched first, and the
    /// PATH the client runs with.
    pub(crate) effective: &'a str,
    /// This process's PATH.
    pub(crate) process: &'a str,
    /// `OT_CLAUDE_BIN` and `OT_CODEX_BIN`: a path, or a name to look up.
    pub(crate) claude_override: Option<&'a str>,
    pub(crate) codex_override: Option<&'a str>,
}

impl Lookup<'_> {
    fn locate(&self, client: Client) -> Option<PathBuf> {
        let program = match client {
            Client::Claude => self.claude_override,
            Client::Codex => self.codex_override,
        }
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| client.name());
        let program = Path::new(program);
        if program.components().count() > 1 {
            return ot_platform::program::find_in(Path::new(""), program);
        }
        [self.effective, self.process]
            .into_iter()
            .find_map(|path| ot_platform::program::find(program, path.as_ref()))
    }

    /// The PATH a client runs with.
    fn env_path(&self) -> &str {
        if self.effective.is_empty() {
            self.process
        } else {
            self.effective
        }
    }
}

// ---- running a client ------------------------------------------------------------------------

struct Output {
    ok: bool,
    text: String,
}

/// Run `program args` from a typed argv (no shell), stdin closed, with `path` as PATH.
fn exec(program: &Path, args: &[String], path: &str) -> anyhow::Result<Output> {
    let mut child = ot_platform::program::command(program, Some(path.as_ref()))
        .args(args)
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", program.display()))?;
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            text
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > CLIENT_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("{} timed out", program.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut text = stdout.join().unwrap_or_default();
    text.push_str(&stderr.join().unwrap_or_default());
    Ok(Output {
        ok: status.success(),
        text,
    })
}

fn run_checked(program: &Path, args: &[String], path: &str) -> anyhow::Result<()> {
    let out = exec(program, args, path)?;
    if out.ok {
        return Ok(());
    }
    // The token never reaches an error message.
    let shown: Vec<&str> = args
        .iter()
        .map(|arg| {
            if arg.starts_with(&format!("{AGENT_TOKEN_ENV}=")) {
                "OT_MCP_TOKEN=<redacted>"
            } else {
                arg.as_str()
            }
        })
        .collect();
    anyhow::bail!(
        "`{} {}` failed: {}",
        program.display(),
        shown.join(" "),
        out.text.trim()
    )
}

// ---- reading a registration ------------------------------------------------------------------

/// Read the client's `openthrottle-apex` entry. A missing entry is `Absent`; a failure to ask is
/// an error.
fn read_registration(client: Client, program: &Path, path: &str) -> anyhow::Result<Registration> {
    let out = exec(program, &client.get_args(), path)?;
    if !out.ok {
        let lower = out.text.to_lowercase();
        if lower.contains("no mcp server") || lower.contains("not found") {
            return Ok(Registration::Absent);
        }
        anyhow::bail!("`{} mcp get` failed: {}", client.name(), out.text.trim());
    }
    Ok(match client {
        Client::Claude => parse_claude(&out.text),
        Client::Codex => parse_codex(&out.text)?,
    })
}

/// `claude mcp get` prints text, with no JSON mode:
///
/// ```text
/// openthrottle-apex:
///   Scope: User config (available in all your projects)
///   Status: ✔ Connected
///   Type: stdio
///   Command: /path/to/ot-mcp
///   Args:
///   Environment:
/// ```
///
/// An entry at another scope is not ours to manage and reads as `Absent`.
pub(crate) fn parse_claude(text: &str) -> Registration {
    let mut scope_user = false;
    let mut command = None;
    let mut has_extras = false;
    let mut token = None;
    let mut in_env = false;
    let token_prefix = format!("{AGENT_TOKEN_ENV}=");
    for line in text.lines() {
        let trimmed = line.trim();
        if in_env {
            if trimmed.is_empty() {
                in_env = false;
            } else if line.starts_with(char::is_whitespace) {
                match trimmed.strip_prefix(&token_prefix) {
                    Some(value) => token = Some(value.to_owned()),
                    None => has_extras = true,
                }
                continue;
            } else {
                in_env = false;
            }
        }
        if let Some(rest) = trimmed.strip_prefix("Scope:") {
            scope_user = rest.trim().starts_with("User");
        } else if let Some(rest) = trimmed.strip_prefix("Command:") {
            command = Some(rest.trim().to_owned());
        } else if let Some(rest) = trimmed.strip_prefix("Args:") {
            has_extras |= !rest.trim().is_empty();
        } else if let Some(rest) = trimmed.strip_prefix("Environment:") {
            match rest.trim() {
                "" => {}
                inline => match inline.strip_prefix(&token_prefix) {
                    Some(value) => token = Some(value.to_owned()),
                    None => has_extras = true,
                },
            }
            in_env = true;
        }
    }
    if !scope_user {
        return Registration::Absent;
    }
    Registration::Present {
        command: command.unwrap_or_default(),
        has_extras,
        token,
    }
}

/// `codex mcp get --json` prints the entry as `{"name", "transport": {"type": "stdio",
/// "command", "args", "env", ...}, ...}`.
pub(crate) fn parse_codex(text: &str) -> anyhow::Result<Registration> {
    let value: serde_json::Value =
        serde_json::from_str(text).context("`codex mcp get --json` printed no JSON")?;
    let transport = value.get("transport").unwrap_or(&value);
    let command = transport
        .get("command")
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_owned();
    let nonempty = |key: &str| match transport.get(key) {
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        Some(serde_json::Value::Object(o)) => !o.is_empty(),
        _ => false,
    };
    let env = transport.get("env").and_then(serde_json::Value::as_object);
    let token = env
        .and_then(|env| env.get(AGENT_TOKEN_ENV))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let other_env = env.is_some_and(|env| env.keys().any(|key| key != AGENT_TOKEN_ENV));
    Ok(Registration::Present {
        command,
        has_extras: nonempty("args") || other_env || nonempty("env_vars"),
        token,
    })
}

/// Where a registration stands against the `ot-mcp` of this app.
pub(crate) fn classify(registration: &Registration, expected: &Path) -> State {
    match registration {
        Registration::Absent => State::NotConnected,
        Registration::Present { command, .. } if Path::new(command) == expected => State::Connected,
        Registration::Present {
            command,
            has_extras: false,
            ..
        } if command.ends_with(BUNDLE_SUFFIX) => State::Stale,
        Registration::Present { .. } => State::Customised,
    }
}

// ---- the operations --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Registered,
    Replaced,
    /// A lapsed token was renewed and registered again.
    Renewed,
    Unchanged,
    Removed,
    /// Customised: not ours to touch.
    LeftAlone,
    /// Nothing there to remove or repair.
    NothingToDo,
    /// The client's CLI is not installed.
    Skipped,
}

pub(crate) type Results = Vec<(Client, anyhow::Result<Outcome>)>;

fn clients(only: Option<Client>) -> Vec<Client> {
    only.map_or_else(|| Client::ALL.to_vec(), |c| vec![c])
}

fn current(
    lookup: &Lookup,
    client: Client,
    expected: &Path,
) -> anyhow::Result<Option<(PathBuf, Registration, State)>> {
    let Some(program) = lookup.locate(client) else {
        return Ok(None);
    };
    let registration = read_registration(client, &program, lookup.env_path())?;
    let state = classify(&registration, expected);
    Ok(Some((program, registration, state)))
}

fn register(
    lookup: &Lookup,
    client: Client,
    program: &Path,
    expected: &Path,
    replace: bool,
    token: Option<&str>,
) -> anyhow::Result<Outcome> {
    let path = lookup.env_path();
    if replace {
        run_checked(program, &client.remove_args(), path)?;
    }
    run_checked(program, &client.add_args(expected, token), path)?;
    Ok(if replace {
        Outcome::Replaced
    } else {
        Outcome::Registered
    })
}

/// The token a registration carries.
fn token_of(registration: &Registration) -> Option<&str> {
    match registration {
        Registration::Present { token, .. } => token.as_deref(),
        Registration::Absent => None,
    }
}

/// Register `ot-mcp` with a fresh token from `tokens`. The token is revoked again if the client
/// refuses the registration; the one it replaces is revoked once it is replaced.
fn register_scoped(
    lookup: &Lookup,
    client: Client,
    program: &Path,
    expected: &Path,
    replaced: Option<&str>,
    tokens: &mut dyn Tokens,
) -> anyhow::Result<Outcome> {
    let token = tokens.issue(client)?;
    let replace = replaced.is_some();
    match register(lookup, client, program, expected, replace, Some(&token)) {
        Ok(outcome) => {
            if let Some(old) = replaced.filter(|old| !old.is_empty()) {
                tokens.revoke(old);
            }
            Ok(outcome)
        }
        Err(err) => {
            tokens.revoke(&token);
            Err(err)
        }
    }
}

/// Register a scoped `ot-mcp` wherever it is missing, stale, someone else's, or from before tiers
/// (no token). A current registration whose token still signs in is left as it is (its tier is
/// changed in the app); a lapsed token is renewed, and one whose client was revoked is replaced.
pub(crate) fn install(
    lookup: &Lookup,
    expected: &Path,
    only: Option<Client>,
    tokens: &mut dyn Tokens,
) -> Results {
    clients(only)
        .into_iter()
        .map(|client| {
            let outcome = (|| {
                let Some((program, registration, state)) = current(lookup, client, expected)?
                else {
                    return Ok(Outcome::Skipped);
                };
                let old = token_of(&registration);
                let check = match (state, old) {
                    (State::Connected, Some(token)) => tokens.check(token),
                    _ => TokenCheck::Valid,
                };
                match state {
                    State::Connected if old.is_some() => match check {
                        TokenCheck::Valid => Ok(Outcome::Unchanged),
                        TokenCheck::Lapsed(id) => {
                            let token = tokens.renew(id)?;
                            register(lookup, client, &program, expected, true, Some(&token))?;
                            Ok(Outcome::Renewed)
                        }
                        // Nothing to revoke: it is gone already.
                        TokenCheck::Revoked => {
                            register_scoped(lookup, client, &program, expected, Some(""), tokens)
                        }
                    },
                    State::NotConnected => {
                        register_scoped(lookup, client, &program, expected, None, tokens)
                    }
                    // Replaced: a legacy entry passes "" so the removal happens but nothing is
                    // revoked.
                    State::Connected | State::Stale | State::Customised => register_scoped(
                        lookup,
                        client,
                        &program,
                        expected,
                        Some(old.unwrap_or("")),
                        tokens,
                    ),
                    State::ClientMissing => Ok(Outcome::Skipped),
                }
            })();
            (client, outcome)
        })
        .collect()
}

/// Remove our registrations, revoking each one's token.
pub(crate) fn uninstall(
    lookup: &Lookup,
    expected: &Path,
    only: Option<Client>,
    tokens: &mut dyn Tokens,
) -> Results {
    clients(only)
        .into_iter()
        .map(|client| {
            let outcome = (|| {
                let Some((program, registration, state)) = current(lookup, client, expected)?
                else {
                    return Ok(Outcome::Skipped);
                };
                match state {
                    State::Connected | State::Stale => {
                        run_checked(&program, &client.remove_args(), lookup.env_path())?;
                        if let Some(token) = token_of(&registration) {
                            tokens.revoke(token);
                        }
                        Ok(Outcome::Removed)
                    }
                    State::Customised => Ok(Outcome::LeftAlone),
                    State::NotConnected | State::ClientMissing => Ok(Outcome::NothingToDo),
                }
            })();
            (client, outcome)
        })
        .collect()
}

/// Re-register only a stale entry, keeping its token. `Unchanged` covers every case where nothing
/// was done. Needs no otd.
pub(crate) fn repair(lookup: &Lookup, expected: &Path, only: Option<Client>) -> Results {
    clients(only)
        .into_iter()
        .map(|client| {
            let outcome = (|| {
                let Some((program, registration, state)) = current(lookup, client, expected)?
                else {
                    return Ok(Outcome::Skipped);
                };
                if state == State::Stale {
                    let token = token_of(&registration);
                    register(lookup, client, &program, expected, true, token)
                } else {
                    Ok(Outcome::Unchanged)
                }
            })();
            (client, outcome)
        })
        .collect()
}

/// `ot mcp status --json`. Field names are camelCase and stable: the app and `ot doctor` read it.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpStatus {
    /// The `ot-mcp` a registration should name: the canonical one beside the running `ot`.
    pub(crate) expected: String,
    /// Whether that is inside an `*.app/Contents/MacOS/`.
    pub(crate) in_bundle: bool,
    /// One entry per client, `claude` then `codex`.
    pub(crate) clients: Vec<ClientStatus>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClientStatus {
    /// `claude` or `codex`.
    pub(crate) client: Client,
    /// `connected`, `stale`, `customised`, `not_connected` or `client_missing`.
    pub(crate) state: State,
    /// The client's CLI that was used.
    pub(crate) cli: Option<String>,
    /// The registered command, when there is a registration.
    pub(crate) command: Option<String>,
    /// The otd agent client whose token the registration carries (its tier and last use are in
    /// `agentClient.list`); `None` for a registration from before tiers, which has full access.
    pub(crate) agent_client_id: Option<String>,
    /// Why the registration could not be read; the state is then `not_connected`.
    pub(crate) error: Option<String>,
}

pub(crate) fn status(lookup: &Lookup, expected: &Path, only: Option<Client>) -> McpStatus {
    let clients = clients(only)
        .into_iter()
        .map(|client| {
            let cli = lookup.locate(client);
            let (state, command, agent, error) = match &cli {
                None => (State::ClientMissing, None, None, None),
                Some(program) => match read_registration(client, program, lookup.env_path()) {
                    Ok(registration) => {
                        let command = match &registration {
                            Registration::Present { command, .. } => Some(command.clone()),
                            Registration::Absent => None,
                        };
                        let agent = token_of(&registration)
                            .and_then(token_client)
                            .map(|id| id.to_string());
                        (classify(&registration, expected), command, agent, None)
                    }
                    Err(err) => (State::NotConnected, None, None, Some(format!("{err:#}"))),
                },
            };
            ClientStatus {
                client,
                state,
                cli: cli.map(|p| p.display().to_string()),
                command,
                agent_client_id: agent,
                error,
            }
        })
        .collect();
    McpStatus {
        expected: expected.display().to_string(),
        in_bundle: in_bundle(expected),
        clients,
    }
}

/// The first-run next step, said once rather than per client.
pub(crate) const FIRST_RUN_HINT: &str = "no agent can reach OpenThrottle yet: run `ot mcp install`";

/// Why a dev build's registrations are shown but not judged.
pub(crate) const NOT_JUDGED: &str = "registrations are not judged: this ot-mcp is not inside an \
     OpenThrottle.app, so there is no installed copy to compare them with";

/// A first run: at least one client's CLI is installed and none of them has any
/// `openthrottle-apex` registration yet. A stale or customised one is not a first run.
pub(crate) fn is_first_run(status: &McpStatus) -> bool {
    let mut installed = status
        .clients
        .iter()
        .filter(|c| c.state != State::ClientMissing)
        .peekable();
    installed.peek().is_some() && installed.all(|c| c.state == State::NotConnected)
}

// ---- the shell -------------------------------------------------------------------------------

fn report(verb: &str, results: &Results, quiet_unchanged: bool) -> (String, bool) {
    let mut out = String::new();
    let mut failed = false;
    for (client, outcome) in results {
        let name = client.name();
        let line = match outcome {
            Ok(Outcome::Registered) => format!("{name}: registered {SERVER}"),
            Ok(Outcome::Replaced) => format!("{name}: re-registered {SERVER}"),
            Ok(Outcome::Renewed) => format!("{name}: renewed its lapsed token"),
            Ok(Outcome::Unchanged) if quiet_unchanged => continue,
            Ok(Outcome::Unchanged) => format!("{name}: {SERVER} already registered"),
            Ok(Outcome::Removed) => format!("{name}: removed {SERVER}"),
            Ok(Outcome::LeftAlone) => {
                format!("{name}: {SERVER} is customised, left alone")
            }
            Ok(Outcome::NothingToDo) => format!("{name}: nothing to {verb}"),
            Ok(Outcome::Skipped) if quiet_unchanged => continue,
            Ok(Outcome::Skipped) => format!("{name}: skipped, the {name} CLI was not found"),
            Err(err) => {
                failed = true;
                format!("{name}: failed: {err:#}")
            }
        };
        let _ = writeln!(out, "{line}");
    }
    (out, failed)
}

fn report_status(status: &McpStatus) -> String {
    let mut out = format!("ot-mcp: {}\n", status.expected);
    if !status.in_bundle {
        out.push_str("(not inside an OpenThrottle.app bundle)\n");
    }
    for c in &status.clients {
        let _ = write!(out, "{}: {}", c.client.name(), c.state.label());
        if let Some(command) = &c.command {
            let _ = write!(out, " ({command})");
        }
        if c.command.is_some() && c.agent_client_id.is_none() {
            out.push_str(" [no token: full access; run `ot mcp install` to scope it]");
        }
        if let Some(error) = &c.error {
            let _ = write!(out, " [{error}]");
        }
        out.push('\n');
    }
    if !status.in_bundle {
        let _ = writeln!(out, "{NOT_JUDGED}");
    }
    if is_first_run(status) {
        let _ = writeln!(out, "next: {FIRST_RUN_HINT}");
    }
    out
}

/// Tokens from the running otd.
struct Otd<'a> {
    runtime: &'a tokio::runtime::Runtime,
    socket: PathBuf,
    tier: AgentTier,
    client: Option<ot_client::Client>,
}

impl<'a> Otd<'a> {
    fn new(
        runtime: &'a tokio::runtime::Runtime,
        at: &Where,
        tier: AgentTier,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            runtime,
            socket: at.socket()?,
            tier,
            client: None,
        })
    }

    fn client(&mut self) -> anyhow::Result<&ot_client::Client> {
        if self.client.is_none() {
            let client = self
                .runtime
                .block_on(connect(&self.socket))
                .context("otd issues each agent its token: start it (`ot daemon start`)")?;
            self.client = Some(client);
        }
        self.client.as_ref().context("no connection")
    }
}

impl Otd<'_> {
    /// Sign in as `token` and ask who it is: `true` when it works.
    fn signs_in(&self, token: &str) -> anyhow::Result<bool> {
        self.runtime.block_on(async {
            let connected = tokio::time::timeout(
                call_timeout(),
                ot_client::connect_unix_as_agent(&self.socket, Some(token)),
            )
            .await
            .context("timed out connecting")?;
            // otd answers a refused token by refusing the connection itself.
            let Ok(agent) = connected else {
                return Ok(false);
            };
            let current = tokio::time::timeout(call_timeout(), agent.agent_client_current())
                .await
                .context("timed out")?;
            Ok(matches!(current, Ok(Some(_))))
        })
    }
}

impl Tokens for Otd<'_> {
    fn check(&mut self, token: &str) -> TokenCheck {
        let Some(id) = token_client(token) else {
            return TokenCheck::Revoked;
        };
        match self.signs_in(token) {
            Ok(true) | Err(_) => TokenCheck::Valid,
            Ok(false) => {
                let runtime = self.runtime;
                let Ok(otd) = self.client() else {
                    return TokenCheck::Valid;
                };
                let listed = runtime.block_on(async {
                    tokio::time::timeout(call_timeout(), otd.agent_client_list()).await
                });
                match listed {
                    Ok(Ok(clients)) if clients.iter().any(|c| c.id == id) => TokenCheck::Lapsed(id),
                    Ok(Ok(_)) => TokenCheck::Revoked,
                    _ => TokenCheck::Valid,
                }
            }
        }
    }

    fn renew(&mut self, id: AgentClientId) -> anyhow::Result<String> {
        let runtime = self.runtime;
        let otd = self.client()?;
        let renewed = runtime.block_on(async {
            tokio::time::timeout(call_timeout(), otd.agent_client_renew(id)).await
        });
        Ok(renewed
            .context("timed out asking otd to renew a token")?
            .context("otd could not renew the token")?
            .token)
    }

    fn issue(&mut self, client: Client) -> anyhow::Result<String> {
        let (name, kind) = client.agent();
        let tier = self.tier;
        let runtime = self.runtime;
        let otd = self.client()?;
        let issued = runtime.block_on(async {
            tokio::time::timeout(
                call_timeout(),
                otd.agent_client_issue(NewAgentClient {
                    name: name.to_owned(),
                    kind,
                    tier,
                }),
            )
            .await
        });
        Ok(issued
            .context("timed out asking otd for a token")?
            .context("otd could not issue a token")?
            .token)
    }

    fn revoke(&mut self, token: &str) {
        let Some(id) = token_client(token) else {
            return;
        };
        let runtime = self.runtime;
        let Ok(otd) = self.client() else {
            return;
        };
        let _ = runtime.block_on(async {
            tokio::time::timeout(call_timeout(), otd.agent_client_revoke(id)).await
        });
    }
}

pub(crate) fn run(action: Action, at: &Where) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let exe = std::env::current_exe()
        .and_then(ot_platform::files::canonicalize)
        .context("locating the running ot")?;
    let expected = exe
        .parent()
        .context("the running ot has no directory")?
        .join(format!("ot-mcp{}", std::env::consts::EXE_SUFFIX));
    let process = std::env::var("PATH").unwrap_or_default();
    // The daemon's PATH only; `effective_path` falls back to the process PATH, which is searched anyway.
    let effective = runtime.block_on(effective_path(at));
    let claude_override = std::env::var(Client::Claude.override_env()).ok();
    let codex_override = std::env::var(Client::Codex.override_env()).ok();
    let lookup = Lookup {
        effective: &effective,
        process: &process,
        claude_override: claude_override.as_deref(),
        codex_override: codex_override.as_deref(),
    };

    let (text, failed) = match action {
        Action::Status { common, json } => {
            let status = status(&lookup, &expected, common.client);
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print!("{}", report_status(&status));
            }
            return Ok(());
        }
        Action::Install {
            common,
            force,
            tier,
        } => {
            if !expected.is_file() {
                anyhow::bail!("{} does not exist", expected.display());
            }
            if !in_bundle(&expected) && !force {
                anyhow::bail!(
                    "ot is running from {}, not from inside an OpenThrottle.app bundle, so there is no stable ot-mcp to register. Run the ot in the app, or pass --force to register this one anyway",
                    expected.parent().unwrap_or(&expected).display()
                );
            }
            let mut tokens = Otd::new(&runtime, at, tier.into())?;
            report(
                "install",
                &install(&lookup, &expected, common.client, &mut tokens),
                false,
            )
        }
        Action::Uninstall { common } => {
            let mut tokens = Otd::new(&runtime, at, AgentTier::ReadOnly)?;
            report(
                "remove",
                &uninstall(&lookup, &expected, common.client, &mut tokens),
                false,
            )
        }
        Action::Repair { common } => {
            // Outside a bundle there is no current bundle path to repair towards.
            if !in_bundle(&expected) {
                return Ok(());
            }
            report("repair", &repair(&lookup, &expected, common.client), true)
        }
    };
    print!("{text}");
    if failed {
        anyhow::bail!("not every client could be updated");
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        bin: PathBuf,
        expected: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = ot_platform::files::canonicalize(tmp.path()).expect("canonical");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let expected = root.join("New").join(INSTALLED);
        Fixture {
            _tmp: tmp,
            root,
            bin,
            expected,
        }
    }

    fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}")).expect("script");
        ot_platform::files::set_mode(path, 0o755).expect("chmod");
    }

    impl Fixture {
        fn state(&self, client: &str) -> PathBuf {
            self.root.join(format!("{client}.state"))
        }
        fn log(&self, client: &str) -> String {
            std::fs::read_to_string(self.root.join(format!("{client}.log"))).unwrap_or_default()
        }
        fn seed(&self, client: &str, command: &str) {
            std::fs::write(self.state(client), command).expect("seed");
        }
        fn seed_with_token(&self, client: &str, command: &str, token: &str) {
            std::fs::write(self.state(client), format!("{command}\n{token}")).expect("seed");
        }
        /// The registered command (the state file's first line).
        fn registered(&self, client: &str) -> Option<String> {
            std::fs::read_to_string(self.state(client))
                .ok()
                .map(|text| text.lines().next().unwrap_or_default().to_owned())
        }
        /// The registered token (its second line), if any.
        fn token(&self, client: &str) -> Option<String> {
            std::fs::read_to_string(self.state(client))
                .ok()
                .and_then(|text| text.lines().nth(1).map(str::to_owned))
                .filter(|token| !token.is_empty())
        }

        /// A fake `claude` that keeps its one registration in a file and prints what the real
        /// `claude mcp get` prints.
        fn fake_claude(&self) {
            let (state, log) = (self.state("claude"), self.root.join("claude.log"));
            script(
                &self.bin.join("claude"),
                &format!(
                    r#"echo "$@ PATH=$PATH" >> '{log}'
case "$2" in
  add) cmd=""; tok=""; prev=""
    for a in "$@"; do [ "$prev" = "--env" ] && tok="${{a#OT_MCP_TOKEN=}}"; prev="$a"; cmd="$a"; done
    printf '%s\n%s' "$cmd" "$tok" > '{state}' ;;
  remove) rm -f '{state}' ;;
  get) [ -f '{state}' ] || {{ echo "No MCP server named \"$3\" found"; exit 1; }}
    tok="$(sed -n 2p '{state}')"
    printf '%s:\n  Scope: User config (available in all your projects)\n  Status: ok Connected\n  Type: stdio\n  Command: %s\n  Args:\n  Environment:\n' "$3" "$(sed -n 1p '{state}')"
    [ -n "$tok" ] && printf '    OT_MCP_TOKEN=%s\n' "$tok"
    printf '\nTo remove this server, run: claude mcp remove\n' ;;
esac
"#,
                    log = log.display(),
                    state = state.display()
                ),
            );
        }

        fn fake_codex(&self) {
            let (state, log) = (self.state("codex"), self.root.join("codex.log"));
            script(
                &self.bin.join("codex"),
                &format!(
                    r#"echo "$@ PATH=$PATH" >> '{log}'
case "$2" in
  add) cmd=""; tok=""; prev=""
    for a in "$@"; do [ "$prev" = "--env" ] && tok="${{a#OT_MCP_TOKEN=}}"; prev="$a"; cmd="$a"; done
    printf '%s\n%s' "$cmd" "$tok" > '{state}' ;;
  remove) rm -f '{state}' ;;
  get) [ -f '{state}' ] || {{ echo "Error: No MCP server named '$3' found."; exit 1; }}
    tok="$(sed -n 2p '{state}')"; env=null
    [ -n "$tok" ] && env="{{\"OT_MCP_TOKEN\":\"$tok\"}}"
    printf '{{"name":"%s","enabled":true,"transport":{{"type":"stdio","command":"%s","args":[],"env":%s}}}}\n' "$3" "$(sed -n '1s/\\/&&/g;1p' '{state}')" "$env" ;;
esac
"#,
                    log = log.display(),
                    state = state.display()
                ),
            );
        }

        fn lookup<'a>(&'a self, effective: &'a str) -> Lookup<'a> {
            Lookup {
                effective,
                process: "/nonexistent",
                claude_override: None,
                codex_override: None,
            }
        }
    }

    /// Hands out `t<n>` tokens shaped like otd's and remembers what it revoked.
    #[derive(Default)]
    struct FakeTokens {
        issued: Vec<(Client, String)>,
        revoked: Vec<String>,
        /// Tokens that no longer sign in although their client is connected.
        lapsed: Vec<String>,
        /// Tokens whose client was revoked.
        gone: Vec<String>,
        renewed: Vec<(AgentClientId, String)>,
    }

    impl Tokens for FakeTokens {
        fn issue(&mut self, client: Client) -> anyhow::Result<String> {
            let id = AgentClientId::new_v7();
            let token = format!("{id}.{:064x}", self.issued.len());
            self.issued.push((client, token.clone()));
            Ok(token)
        }

        fn revoke(&mut self, token: &str) {
            self.revoked.push(token.to_owned());
        }

        fn check(&mut self, token: &str) -> TokenCheck {
            if self.gone.iter().any(|t| t == token) {
                TokenCheck::Revoked
            } else if self.lapsed.iter().any(|t| t == token) {
                token_client(token).map_or(TokenCheck::Revoked, TokenCheck::Lapsed)
            } else {
                TokenCheck::Valid
            }
        }

        fn renew(&mut self, id: AgentClientId) -> anyhow::Result<String> {
            let token = format!("{id}.{}", "f".repeat(64));
            self.renewed.push((id, token.clone()));
            Ok(token)
        }
    }

    fn outcomes(results: &Results) -> Vec<(Client, Outcome)> {
        results
            .iter()
            .map(|(c, r)| (*c, *r.as_ref().expect("ok")))
            .collect()
    }

    /// A PATH with the fake clients' folder first.
    fn path_with(bin: &Path) -> String {
        let dirs = [bin, Path::new("/usr/bin"), Path::new("/bin")];
        let path = std::env::join_paths(dirs).expect("a PATH");
        path.into_string().expect("text")
    }

    const INSTALLED: &str = if cfg!(windows) {
        r"OpenThrottle\ot-mcp.exe"
    } else {
        "OpenThrottle.app/Contents/MacOS/ot-mcp"
    };
    const OLD: &str = if cfg!(windows) {
        r"C:\Old\OpenThrottle\ot-mcp.exe"
    } else {
        "/Applications/OpenThrottle.app/Contents/MacOS/ot-mcp"
    };

    #[test]
    fn fresh_install_registers_the_canonical_path_in_both_clients() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_claude();
        f.fake_codex();
        let effective = path_with(&f.bin);
        let results = install(&f.lookup(&effective), &f.expected, None, &mut tokens);
        assert_eq!(
            outcomes(&results),
            [
                (Client::Claude, Outcome::Registered),
                (Client::Codex, Outcome::Registered)
            ]
        );
        let expected = f.expected.display().to_string();
        assert_eq!(f.registered("claude").as_deref(), Some(expected.as_str()));
        assert_eq!(f.registered("codex").as_deref(), Some(expected.as_str()));
        // A typed argv, and the clients run with the daemon's PATH.
        let (claude_token, codex_token) = (&tokens.issued[0].1, &tokens.issued[1].1);
        assert!(
            f.log("claude").contains(&format!(
                "mcp add openthrottle-apex --scope user --env OT_MCP_TOKEN={claude_token} -- \
                 {expected}{}",
                // Git's `sh` rewrites the PATH it gets on Windows.
                if cfg!(windows) {
                    String::new()
                } else {
                    format!(" PATH={effective}")
                }
            )),
            "{}",
            f.log("claude")
        );
        assert!(f.log("codex").contains(&format!(
            "mcp add openthrottle-apex --env OT_MCP_TOKEN={codex_token} -- {expected}"
        )));
        // Each client got its own token, and it is what the registration holds.
        assert_eq!(f.token("claude").as_ref(), Some(claude_token));
        assert_eq!(f.token("codex").as_ref(), Some(codex_token));
        assert_eq!(
            tokens.issued.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [Client::Claude, Client::Codex]
        );
    }

    #[test]
    fn a_matching_repeat_changes_nothing() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_claude();
        let token = format!("{}.{}", AgentClientId::new_v7(), "a".repeat(64));
        f.seed_with_token("claude", &f.expected.display().to_string(), &token);
        let effective = path_with(&f.bin);
        let results = install(
            &f.lookup(&effective),
            &f.expected,
            Some(Client::Claude),
            &mut tokens,
        );
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Unchanged)]);
        assert!(tokens.issued.is_empty());
        assert!(!f.log("claude").contains("add"), "{}", f.log("claude"));
        assert!(!f.log("claude").contains("remove"));
    }

    #[test]
    fn a_stale_path_is_removed_and_added_again() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_codex();
        f.seed("codex", OLD);
        let effective = path_with(&f.bin);
        let results = install(
            &f.lookup(&effective),
            &f.expected,
            Some(Client::Codex),
            &mut tokens,
        );
        assert_eq!(outcomes(&results), [(Client::Codex, Outcome::Replaced)]);
        assert_eq!(
            f.registered("codex").as_deref(),
            Some(f.expected.display().to_string().as_str())
        );
        let log = f.log("codex");
        assert!(log.find("mcp remove").expect("remove") < log.find("mcp add").expect("add"));
    }

    #[test]
    fn install_replaces_a_customised_entry_but_repair_and_uninstall_leave_it() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_claude();
        f.seed("claude", "/opt/my/own-mcp");
        let effective = path_with(&f.bin);
        let lookup = f.lookup(&effective);

        let results = repair(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Unchanged)]);
        let results = uninstall(&lookup, &f.expected, Some(Client::Claude), &mut tokens);
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::LeftAlone)]);
        assert_eq!(f.registered("claude").as_deref(), Some("/opt/my/own-mcp"));

        let results = install(&lookup, &f.expected, Some(Client::Claude), &mut tokens);
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Replaced)]);
    }

    #[test]
    fn repair_fixes_only_a_stale_bundle_path() {
        let f = fixture();
        f.fake_claude();
        f.fake_codex();
        let effective = path_with(&f.bin);
        let lookup = f.lookup(&effective);

        // Stale: re-registered.
        f.seed("claude", OLD);
        let results = repair(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Replaced)]);
        assert_eq!(
            f.registered("claude").as_deref(),
            Some(f.expected.display().to_string().as_str())
        );

        // Current: silent no-op.
        let results = repair(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Unchanged)]);
        assert_eq!(report("repair", &results, true).0, "");

        // Absent: never created.
        let results = repair(&lookup, &f.expected, Some(Client::Codex));
        assert_eq!(outcomes(&results), [(Client::Codex, Outcome::Unchanged)]);
        assert_eq!(f.registered("codex"), None);
        assert!(!f.log("codex").contains("add"));
    }

    #[test]
    fn a_missing_client_is_skipped_not_an_error() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_claude();
        let effective = path_with(&f.bin);
        let lookup = f.lookup(&effective);
        let results = install(&lookup, &f.expected, None, &mut tokens);
        assert_eq!(
            outcomes(&results),
            [
                (Client::Claude, Outcome::Registered),
                (Client::Codex, Outcome::Skipped)
            ]
        );
        let status = status(&lookup, &f.expected, None);
        assert_eq!(status.clients[1].state, State::ClientMissing);
        assert_eq!(status.clients[1].cli, None);
        let (text, failed) = report("install", &results, false);
        assert!(!failed);
        assert!(text.contains("codex: skipped"), "{text}");
    }

    #[test]
    fn uninstall_removes_a_current_or_stale_entry() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_claude();
        f.fake_codex();
        f.seed("claude", &f.expected.display().to_string());
        f.seed("codex", OLD);
        let effective = path_with(&f.bin);
        let results = uninstall(&f.lookup(&effective), &f.expected, None, &mut tokens);
        assert_eq!(
            outcomes(&results),
            [
                (Client::Claude, Outcome::Removed),
                (Client::Codex, Outcome::Removed)
            ]
        );
        assert_eq!(f.registered("claude"), None);
        assert_eq!(f.registered("codex"), None);
        let results = uninstall(&f.lookup(&effective), &f.expected, None, &mut tokens);
        assert_eq!(
            outcomes(&results),
            [
                (Client::Claude, Outcome::NothingToDo),
                (Client::Codex, Outcome::NothingToDo)
            ]
        );
    }

    #[test]
    fn status_reports_each_state_and_serializes_stably() {
        let f = fixture();
        f.fake_claude();
        f.fake_codex();
        f.seed("claude", &f.expected.display().to_string());
        f.seed("codex", OLD);
        let effective = path_with(&f.bin);
        let s = status(&f.lookup(&effective), &f.expected, None);
        assert_eq!(s.clients[0].state, State::Connected);
        assert_eq!(s.clients[1].state, State::Stale);
        assert_eq!(s.clients[1].command.as_deref(), Some(OLD));
        let json = serde_json::to_value(&s).expect("json");
        assert_eq!(json["clients"][0]["client"], "claude");
        assert_eq!(json["clients"][0]["state"], "connected");
        assert_eq!(json["clients"][1]["state"], "stale");
        assert_eq!(json["inBundle"], true);
        assert_eq!(json["expected"], f.expected.display().to_string());

        std::fs::remove_file(f.state("codex")).expect("rm");
        let s = status(&f.lookup(&effective), &f.expected, Some(Client::Codex));
        assert_eq!(s.clients.len(), 1);
        assert_eq!(
            serde_json::to_value(&s).expect("json")["clients"][0]["state"],
            "not_connected"
        );
    }

    #[test]
    fn clients_are_found_on_the_daemon_path_then_the_process_path_and_overrides_win() {
        let f = fixture();
        f.fake_claude();
        let daemon = f.bin.display().to_string();
        let mut lookup = Lookup {
            effective: "",
            process: &daemon,
            claude_override: None,
            codex_override: None,
        };
        assert_eq!(lookup.locate(Client::Claude), Some(f.bin.join("claude")));
        assert_eq!(lookup.locate(Client::Codex), None);

        let elsewhere = f.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("dir");
        script(&elsewhere.join("claude"), "");
        let elsewhere_str = elsewhere.display().to_string();
        lookup.effective = &elsewhere_str;
        assert_eq!(
            lookup.locate(Client::Claude),
            Some(elsewhere.join("claude"))
        );

        let own = f.root.join("my-codex");
        script(&own, "");
        let own_str = own.display().to_string();
        lookup.codex_override = Some(&own_str);
        assert_eq!(lookup.locate(Client::Codex), Some(own));
        lookup.codex_override = Some("/no/such/codex");
        assert_eq!(lookup.locate(Client::Codex), None);
    }

    #[test]
    fn status_names_the_first_run_step_under_its_table() {
        let row = |client, state, command: Option<&str>| ClientStatus {
            client,
            state,
            cli: Some("/bin/x".to_owned()),
            command: command.map(str::to_owned),
            agent_client_id: Some("a".to_owned()),
            error: None,
        };
        let first = McpStatus {
            expected: "/Applications/OpenThrottle.app/Contents/MacOS/ot-mcp".to_owned(),
            in_bundle: true,
            clients: vec![
                row(Client::Claude, State::NotConnected, None),
                row(Client::Codex, State::ClientMissing, None),
            ],
        };
        let text = report_status(&first);
        assert!(
            text.ends_with("next: no agent can reach OpenThrottle yet: run `ot mcp install`\n"),
            "{text}"
        );
        assert!(!text.contains("not judged"), "{text}");

        let dev = McpStatus {
            expected: "/src/target/debug/ot-mcp".to_owned(),
            in_bundle: false,
            clients: vec![row(Client::Claude, State::Stale, Some("/old/ot-mcp"))],
        };
        let text = report_status(&dev);
        assert!(text.contains("registrations are not judged"), "{text}");
        assert!(
            !text.contains("next:"),
            "a stale registration is not a first run: {text}"
        );
    }

    #[test]
    fn install_scopes_a_registration_from_before_tiers() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_claude();
        // Current path, but no token: full access, so install replaces it.
        f.seed("claude", &f.expected.display().to_string());
        let effective = path_with(&f.bin);
        let lookup = f.lookup(&effective);
        let s = status(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(s.clients[0].agent_client_id, None);
        assert!(
            report_status(&s).contains("no token"),
            "{}",
            report_status(&s)
        );

        let results = install(&lookup, &f.expected, Some(Client::Claude), &mut tokens);
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Replaced)]);
        let token = f.token("claude").expect("a token");
        assert_eq!(tokens.issued[0].1, token);
        // Nothing to revoke: the old entry had no token.
        assert!(tokens.revoked.is_empty());
        let s = status(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(s.clients[0].state, State::Connected);
        assert_eq!(
            s.clients[0].agent_client_id.as_deref(),
            token.split('.').next()
        );
    }

    #[test]
    fn repair_keeps_the_token_and_uninstall_revokes_it() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_codex();
        let token = format!("{}.{}", AgentClientId::new_v7(), "b".repeat(64));
        f.seed_with_token("codex", OLD, &token);
        let effective = path_with(&f.bin);
        let lookup = f.lookup(&effective);

        // A token is ours to manage, so the entry still reads as stale, not customised.
        let results = repair(&lookup, &f.expected, Some(Client::Codex));
        assert_eq!(outcomes(&results), [(Client::Codex, Outcome::Replaced)]);
        assert_eq!(f.token("codex").as_deref(), Some(token.as_str()));
        assert_eq!(
            f.registered("codex").as_deref(),
            Some(f.expected.display().to_string().as_str())
        );

        let results = uninstall(&lookup, &f.expected, Some(Client::Codex), &mut tokens);
        assert_eq!(outcomes(&results), [(Client::Codex, Outcome::Removed)]);
        assert_eq!(tokens.revoked, [token]);
    }

    #[test]
    fn replacing_a_stale_scoped_entry_revokes_the_old_token() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        f.fake_claude();
        let old = format!("{}.{}", AgentClientId::new_v7(), "c".repeat(64));
        f.seed_with_token("claude", OLD, &old);
        let effective = path_with(&f.bin);
        let results = install(
            &f.lookup(&effective),
            &f.expected,
            Some(Client::Claude),
            &mut tokens,
        );
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Replaced)]);
        assert_eq!(tokens.revoked, [old]);
        assert_eq!(f.token("claude"), Some(tokens.issued[0].1.clone()));
    }

    #[test]
    fn install_renews_a_lapsed_token_and_replaces_a_revoked_one() {
        let f = fixture();
        f.fake_claude();
        let id = AgentClientId::new_v7();
        let old = format!("{id}.{}", "d".repeat(64));
        f.seed_with_token("claude", &f.expected.display().to_string(), &old);
        let effective = path_with(&f.bin);
        let lookup = f.lookup(&effective);

        // Lapsed: the same client gets a new token, so its tier stays.
        let mut tokens = FakeTokens {
            lapsed: vec![old.clone()],
            ..FakeTokens::default()
        };
        let results = install(&lookup, &f.expected, Some(Client::Claude), &mut tokens);
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Renewed)]);
        assert_eq!(tokens.renewed.len(), 1);
        assert_eq!(tokens.renewed[0].0, id);
        assert_eq!(f.token("claude"), Some(tokens.renewed[0].1.clone()));
        assert!(tokens.issued.is_empty() && tokens.revoked.is_empty());

        // Revoked in the app: a new client, and nothing to revoke.
        let current = f.token("claude").expect("a token");
        let mut tokens = FakeTokens {
            gone: vec![current],
            ..FakeTokens::default()
        };
        let results = install(&lookup, &f.expected, Some(Client::Claude), &mut tokens);
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Replaced)]);
        assert_eq!(f.token("claude"), Some(tokens.issued[0].1.clone()));
        assert!(tokens.revoked.is_empty());
    }

    #[test]
    fn a_refused_registration_revokes_its_token_and_never_shows_it() {
        let f = fixture();
        let mut tokens = FakeTokens::default();
        // A claude that reads fine but refuses every add.
        script(
            &f.bin.join("claude"),
            r#"case "$2" in get) echo "No MCP server named x found"; exit 1 ;; add) echo nope; exit 1 ;; esac"#,
        );
        let effective = path_with(&f.bin);
        let results = install(
            &f.lookup(&effective),
            &f.expected,
            Some(Client::Claude),
            &mut tokens,
        );
        let err = results[0].1.as_ref().expect_err("refused");
        let issued = &tokens.issued[0].1;
        assert_eq!(tokens.revoked, std::slice::from_ref(issued));
        let message = format!("{err:#}");
        assert!(!message.contains(issued), "{message}");
        assert!(message.contains("<redacted>"), "{message}");
    }

    #[test]
    fn parses_the_real_claude_and_codex_output() {
        let claude = "openthrottle-apex:\n  Scope: User config (available in all your projects)\n  Status: ✔ Connected\n  Type: stdio\n  Command: /Users/m/.cargo/bin/ot-mcp\n  Args:\n  Environment:\n\nTo remove this server, run: claude mcp remove openthrottle-apex -s user\n";
        assert_eq!(
            parse_claude(claude),
            Registration::Present {
                command: "/Users/m/.cargo/bin/ot-mcp".into(),
                has_extras: false,
                token: None,
            }
        );
        let scoped = claude.replace("Environment:\n", "Environment:\n    OT_MCP_TOKEN=abc.def\n");
        assert_eq!(
            parse_claude(&scoped),
            Registration::Present {
                command: "/Users/m/.cargo/bin/ot-mcp".into(),
                has_extras: false,
                token: Some("abc.def".into()),
            }
        );
        let with_env = claude.replace("Environment:\n", "Environment:\n    OTD_SOCKET=/x\n");
        assert!(matches!(
            parse_claude(&with_env),
            Registration::Present {
                has_extras: true,
                ..
            }
        ));
        assert_eq!(
            parse_claude(&claude.replace("User config", "Project config")),
            Registration::Absent
        );
        assert_eq!(
            parse_codex(r#"{"name":"x","transport":{"type":"stdio","command":"/a/ot-mcp","args":["--x"],"env":null}}"#)
                .expect("json"),
            Registration::Present {
                command: "/a/ot-mcp".into(),
                has_extras: true,
                token: None,
            }
        );
        assert_eq!(
            parse_codex(r#"{"name":"x","transport":{"type":"stdio","command":"/a/ot-mcp","args":[],"env":{"OT_MCP_TOKEN":"t.s"}}}"#)
                .expect("json"),
            Registration::Present {
                command: "/a/ot-mcp".into(),
                has_extras: false,
                token: Some("t.s".into()),
            }
        );
    }
}
