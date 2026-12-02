//! `ot mcp install|uninstall|status|repair`: register `ot-mcp` with Claude Code and Codex as the
//! user-scope server `openthrottle-apex` (plan 9120e913, D10 and D11).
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
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Args as ClapArgs, Subcommand, ValueEnum};
use serde::Serialize;

use crate::cli_tools::{effective_path, in_bundle};
use crate::daemon::Where;

/// The server name in both clients.
pub(crate) const SERVER: &str = "openthrottle-apex";

/// A registration is repaired only when its command ends like this (D11).
const BUNDLE_SUFFIX: &str = "OpenThrottle.app/Contents/MacOS/ot-mcp";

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
    /// Register `ot-mcp` (the app's own copy) as `openthrottle-apex`, at user scope. Does nothing,
    /// successfully, when it is already registered; replaces an entry that has another command.
    Install {
        #[command(flatten)]
        common: Common,
        /// Register an `ot-mcp` that is not inside an OpenThrottle.app bundle.
        #[arg(long)]
        force: bool,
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

    fn add_args(self, ot_mcp: &Path) -> Vec<String> {
        let command = ot_mcp.display().to_string();
        let mut args: Vec<String> = match self {
            Self::Claude => ["mcp", "add", "--scope", "user", SERVER]
                .map(str::to_owned)
                .into(),
            Self::Codex => ["mcp", "add", SERVER].map(str::to_owned).into(),
        };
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
    Present { command: String, has_extras: bool },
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
            return is_executable(program).then(|| program.to_owned());
        }
        self.effective
            .split(':')
            .chain(self.process.split(':'))
            .filter(|dir| !dir.is_empty())
            .map(|dir| Path::new(dir).join(program))
            .find(|candidate| is_executable(candidate))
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

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

// ---- running a client ------------------------------------------------------------------------

struct Output {
    ok: bool,
    text: String,
}

/// Run `program args` from a typed argv (no shell), stdin closed, with `path` as PATH.
fn exec(program: &Path, args: &[String], path: &str) -> anyhow::Result<Output> {
    let mut child = Command::new(program)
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
    anyhow::bail!(
        "`{} {}` failed: {}",
        program.display(),
        args.join(" "),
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
    let mut in_env = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if in_env {
            if trimmed.is_empty() {
                in_env = false;
            } else if line.starts_with(char::is_whitespace) {
                has_extras = true;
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
            has_extras |= !rest.trim().is_empty();
            in_env = true;
        }
    }
    if !scope_user {
        return Registration::Absent;
    }
    Registration::Present {
        command: command.unwrap_or_default(),
        has_extras,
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
    Ok(Registration::Present {
        command,
        has_extras: nonempty("args") || nonempty("env") || nonempty("env_vars"),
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
        } if command.ends_with(BUNDLE_SUFFIX) => State::Stale,
        Registration::Present { .. } => State::Customised,
    }
}

// ---- the operations --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Registered,
    Replaced,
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
) -> anyhow::Result<Outcome> {
    let path = lookup.env_path();
    if replace {
        run_checked(program, &client.remove_args(), path)?;
    }
    run_checked(program, &client.add_args(expected), path)?;
    Ok(if replace {
        Outcome::Replaced
    } else {
        Outcome::Registered
    })
}

pub(crate) fn install(lookup: &Lookup, expected: &Path, only: Option<Client>) -> Results {
    clients(only)
        .into_iter()
        .map(|client| {
            let outcome = (|| {
                let Some((program, _, state)) = current(lookup, client, expected)? else {
                    return Ok(Outcome::Skipped);
                };
                match state {
                    State::Connected => Ok(Outcome::Unchanged),
                    State::NotConnected => register(lookup, client, &program, expected, false),
                    State::Stale | State::Customised => {
                        register(lookup, client, &program, expected, true)
                    }
                    State::ClientMissing => Ok(Outcome::Skipped),
                }
            })();
            (client, outcome)
        })
        .collect()
}

pub(crate) fn uninstall(lookup: &Lookup, expected: &Path, only: Option<Client>) -> Results {
    clients(only)
        .into_iter()
        .map(|client| {
            let outcome = (|| {
                let Some((program, _, state)) = current(lookup, client, expected)? else {
                    return Ok(Outcome::Skipped);
                };
                match state {
                    State::Connected | State::Stale => {
                        run_checked(&program, &client.remove_args(), lookup.env_path())?;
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

/// Re-register only a stale entry. `Unchanged` covers every case where nothing was done.
pub(crate) fn repair(lookup: &Lookup, expected: &Path, only: Option<Client>) -> Results {
    clients(only)
        .into_iter()
        .map(|client| {
            let outcome = (|| {
                let Some((program, _, state)) = current(lookup, client, expected)? else {
                    return Ok(Outcome::Skipped);
                };
                if state == State::Stale {
                    register(lookup, client, &program, expected, true)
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
    /// Why the registration could not be read; the state is then `not_connected`.
    pub(crate) error: Option<String>,
}

pub(crate) fn status(lookup: &Lookup, expected: &Path, only: Option<Client>) -> McpStatus {
    let clients = clients(only)
        .into_iter()
        .map(|client| {
            let cli = lookup.locate(client);
            let (state, command, error) = match &cli {
                None => (State::ClientMissing, None, None),
                Some(program) => match read_registration(client, program, lookup.env_path()) {
                    Ok(registration) => {
                        let command = match &registration {
                            Registration::Present { command, .. } => Some(command.clone()),
                            Registration::Absent => None,
                        };
                        (classify(&registration, expected), command, None)
                    }
                    Err(err) => (State::NotConnected, None, Some(format!("{err:#}"))),
                },
            };
            ClientStatus {
                client,
                state,
                cli: cli.map(|p| p.display().to_string()),
                command,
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

// ---- the shell -------------------------------------------------------------------------------

fn report(verb: &str, results: &Results, quiet_unchanged: bool) -> (String, bool) {
    let mut out = String::new();
    let mut failed = false;
    for (client, outcome) in results {
        let name = client.name();
        let line = match outcome {
            Ok(Outcome::Registered) => format!("{name}: registered {SERVER}"),
            Ok(Outcome::Replaced) => format!("{name}: re-registered {SERVER}"),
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
        if let Some(error) = &c.error {
            let _ = write!(out, " [{error}]");
        }
        out.push('\n');
    }
    out
}

pub(crate) fn run(action: Action, at: &Where) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .context("locating the running ot")?;
    let expected = exe
        .parent()
        .context("the running ot has no directory")?
        .join("ot-mcp");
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
        Action::Install { common, force } => {
            if !expected.is_file() {
                anyhow::bail!("{} does not exist", expected.display());
            }
            if !in_bundle(&expected) && !force {
                anyhow::bail!(
                    "ot is running from {}, not from inside an OpenThrottle.app bundle, so there is no stable ot-mcp to register. Run the ot in the app, or pass --force to register this one anyway",
                    expected.parent().unwrap_or(&expected).display()
                );
            }
            report(
                "install",
                &install(&lookup, &expected, common.client),
                false,
            )
        }
        Action::Uninstall { common } => report(
            "remove",
            &uninstall(&lookup, &expected, common.client),
            false,
        ),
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
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        bin: PathBuf,
        expected: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = std::fs::canonicalize(tmp.path()).expect("canonical");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        let expected = root.join("New/OpenThrottle.app/Contents/MacOS/ot-mcp");
        Fixture {
            _tmp: tmp,
            root,
            bin,
            expected,
        }
    }

    fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}")).expect("script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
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
        fn registered(&self, client: &str) -> Option<String> {
            std::fs::read_to_string(self.state(client)).ok()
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
  add) printf '%s' "$7" > '{state}' ;;
  remove) rm -f '{state}' ;;
  get) [ -f '{state}' ] || {{ echo "No MCP server named \"$3\" found"; exit 1; }}
    printf '%s:\n  Scope: User config (available in all your projects)\n  Status: ok Connected\n  Type: stdio\n  Command: %s\n  Args:\n  Environment:\n\nTo remove this server, run: claude mcp remove\n' "$3" "$(cat '{state}')" ;;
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
  add) printf '%s' "$5" > '{state}' ;;
  remove) rm -f '{state}' ;;
  get) [ -f '{state}' ] || {{ echo "Error: No MCP server named '$3' found."; exit 1; }}
    printf '{{"name":"%s","enabled":true,"transport":{{"type":"stdio","command":"%s","args":[],"env":null}}}}\n' "$3" "$(cat '{state}')" ;;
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

    fn outcomes(results: &Results) -> Vec<(Client, Outcome)> {
        results
            .iter()
            .map(|(c, r)| (*c, *r.as_ref().expect("ok")))
            .collect()
    }

    const OLD: &str = "/Applications/OpenThrottle.app/Contents/MacOS/ot-mcp";

    #[test]
    fn fresh_install_registers_the_canonical_path_in_both_clients() {
        let f = fixture();
        f.fake_claude();
        f.fake_codex();
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
        let results = install(&f.lookup(&effective), &f.expected, None);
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
        assert!(
            f.log("claude").contains(&format!(
                "mcp add --scope user openthrottle-apex -- {expected} PATH={effective}"
            )),
            "{}",
            f.log("claude")
        );
        assert!(
            f.log("codex")
                .contains(&format!("mcp add openthrottle-apex -- {expected}"))
        );
    }

    #[test]
    fn a_matching_repeat_changes_nothing() {
        let f = fixture();
        f.fake_claude();
        f.seed("claude", &f.expected.display().to_string());
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
        let results = install(&f.lookup(&effective), &f.expected, Some(Client::Claude));
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Unchanged)]);
        assert!(!f.log("claude").contains("add"), "{}", f.log("claude"));
        assert!(!f.log("claude").contains("remove"));
    }

    #[test]
    fn a_stale_path_is_removed_and_added_again() {
        let f = fixture();
        f.fake_codex();
        f.seed("codex", OLD);
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
        let results = install(&f.lookup(&effective), &f.expected, Some(Client::Codex));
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
        f.fake_claude();
        f.seed("claude", "/opt/my/own-mcp");
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
        let lookup = f.lookup(&effective);

        let results = repair(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Unchanged)]);
        let results = uninstall(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::LeftAlone)]);
        assert_eq!(f.registered("claude").as_deref(), Some("/opt/my/own-mcp"));

        let results = install(&lookup, &f.expected, Some(Client::Claude));
        assert_eq!(outcomes(&results), [(Client::Claude, Outcome::Replaced)]);
    }

    #[test]
    fn repair_fixes_only_a_stale_bundle_path() {
        let f = fixture();
        f.fake_claude();
        f.fake_codex();
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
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
        f.fake_claude();
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
        let lookup = f.lookup(&effective);
        let results = install(&lookup, &f.expected, None);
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
        f.fake_claude();
        f.fake_codex();
        f.seed("claude", &f.expected.display().to_string());
        f.seed("codex", OLD);
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
        let results = uninstall(&f.lookup(&effective), &f.expected, None);
        assert_eq!(
            outcomes(&results),
            [
                (Client::Claude, Outcome::Removed),
                (Client::Codex, Outcome::Removed)
            ]
        );
        assert_eq!(f.registered("claude"), None);
        assert_eq!(f.registered("codex"), None);
        let results = uninstall(&f.lookup(&effective), &f.expected, None);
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
        let effective = format!("{}:/usr/bin:/bin", f.bin.display());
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
    fn parses_the_real_claude_and_codex_output() {
        let claude = "openthrottle-apex:\n  Scope: User config (available in all your projects)\n  Status: ✔ Connected\n  Type: stdio\n  Command: /Users/m/.cargo/bin/ot-mcp\n  Args:\n  Environment:\n\nTo remove this server, run: claude mcp remove openthrottle-apex -s user\n";
        assert_eq!(
            parse_claude(claude),
            Registration::Present {
                command: "/Users/m/.cargo/bin/ot-mcp".into(),
                has_extras: false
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
                has_extras: true
            }
        );
    }
}
