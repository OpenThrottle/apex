//! Which agent CLIs are installed and which account a run of each would bill: `agents.list`.
//!
//! Bring your own subscription: OT never stores, reads or logs a credential value. An API key
//! reaches a child only through its driver's [`HostEnv`] or the operator passthrough, and its
//! PRESENCE alone decides the credential kind (a key beats a login). The account identity comes
//! only from non-secret sources: `claude auth status --json`, Codex's `auth_mode` and
//! `tokens.account_id`, Antigravity's `active` Google account, `cursor-agent status --format json`,
//! the user and team ids beside Grok's tokens in `auth.json`, Copilot's `lastLoggedInUser` ([`parse`]).
//!
//! Probes run with the allowlisted environment a run would get ([`child_env`]), so they report the
//! account a run would bill (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `HOME` as the child sees them). All
//! IO goes through [`Host`], so tests use a stub. A probe that fails is an
//! `unattributed` account, never an error, and a status is cached for [`TTL`].

pub mod parse;

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ot_api::domain::{AgentAccount, AgentInstall, AgentStatus, UnattributedReason};

use crate::{AgentDriver, child_env, install_method};

/// How long a status is reused.
pub const TTL: Duration = Duration::from_secs(60);
/// How long `--version` may take.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a login probe (`claude auth status`) may take.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// The version line is cut here, so a CLI that prints a banner cannot fill the wire.
const VERSION_MAX: usize = 120;

/// Where a driver's account identity comes from. A driver with nothing to read is
/// [`AccountSource::Unsupported`] (the default of [`AgentDriver::account_source`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccountSource {
    #[default]
    Unsupported,
    /// `claude auth status --json`.
    ClaudeAuthStatus,
    /// `$CODEX_HOME/auth.json` (default `~/.codex`).
    CodexAuthFile,
    /// `~/.gemini/google_accounts.json`.
    GoogleAccounts,
    /// `cursor-agent status --format json`.
    CursorStatus,
    /// `$GROK_HOME/auth.json` (default `~/.grok`).
    GrokAuthFile,
    /// `$COPILOT_HOME/config.json` (default `~/.copilot`): its `lastLoggedInUser`.
    CopilotConfig,
}

impl AccountSource {
    /// The variables whose PRESENCE means an API key is what a run bills.
    const fn api_key_vars(self) -> &'static [&'static str] {
        match self {
            Self::Unsupported => &[],
            Self::ClaudeAuthStatus => &["ANTHROPIC_API_KEY"],
            Self::CodexAuthFile => &["OPENAI_API_KEY"],
            Self::GoogleAccounts => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            Self::CursorStatus => &["CURSOR_API_KEY"],
            Self::GrokAuthFile => &["XAI_API_KEY", "GROK_CODE_XAI_API_KEY"],
            // A Copilot-specific token beats the stored login; `GH_TOKEN` and `GITHUB_TOKEN` never
            // reach the CLI (its `host_env` leaves them out).
            Self::CopilotConfig => &["COPILOT_GITHUB_TOKEN"],
        }
    }
}

/// What a finished command printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
}

/// The IO a probe needs.
pub trait Host: Send + Sync {
    /// The daemon's own environment, before the allowlist.
    fn env(&self) -> Vec<(OsString, OsString)>;

    /// A file's text; `None` when it is missing or unreadable.
    fn read_to_string(&self, path: &Path) -> Option<String>;

    /// `path` with its symlinks resolved, for telling how a CLI was installed; `path` itself when
    /// that cannot be read.
    fn real_path(&self, path: &Path) -> PathBuf {
        ot_platform::files::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    /// Run `program` with exactly `env` and stdin closed. `None` when it cannot start or outlives
    /// `timeout` (it is killed). A non-zero exit still returns its output: `claude auth status`
    /// exits non-zero when logged out.
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(OsString, OsString)],
        timeout: Duration,
    ) -> impl Future<Output = Option<CommandOutput>> + Send;

    /// Run `program` with exactly `env`, write `input` to its stdin and keep stdin open (a JSON-RPC
    /// server exits on EOF before it answers), and return the first stdout line that contains
    /// `until`; the process is then stopped. `None` when it cannot start, ends first, or outlives
    /// `timeout`.
    fn converse(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(OsString, OsString)],
        input: &str,
        until: &str,
        timeout: Duration,
    ) -> impl Future<Output = Option<String>> + Send;
}

/// The real machine.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemHost;

impl Host for SystemHost {
    fn env(&self) -> Vec<(OsString, OsString)> {
        crate::search_path::host_env()
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    async fn run(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(OsString, OsString)],
        timeout: Duration,
    ) -> Option<CommandOutput> {
        let mut command = command(program, env);
        command
            .args(args)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .ok()?
            .ok()?;
        Some(CommandOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    async fn converse(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(OsString, OsString)],
        input: &str,
        until: &str,
        timeout: Duration,
    ) -> Option<String> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let mut command = command(program, env);
        command
            .args(args)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let talk = async move {
            stdin.write_all(input.as_bytes()).await.ok()?;
            stdin.flush().await.ok()?;
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            while let Some(line) = lines.next_line().await.ok()? {
                if line.contains(until) {
                    return Some(line);
                }
            }
            // Keep stdin open until here: it is dropped with this future.
            drop(stdin);
            None
        };
        let reply = tokio::time::timeout(timeout, talk).await.ok().flatten();
        let _ = child.start_kill();
        reply
    }
}

/// A command that starts `program` with `env`'s PATH.
fn command(program: &Path, env: &[(OsString, OsString)]) -> tokio::process::Command {
    ot_platform::program::command(program.as_os_str(), var(env, "PATH")).into()
}

fn var<'a>(env: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsStr> {
    env.iter()
        .find(|(key, value)| key == name && !value.is_empty())
        .map(|(_, value)| value.as_os_str())
}

/// The home folder in `env`.
fn home_of(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    ot_platform::home_from(|name| var(env, name).map(OsStr::to_owned))
}

/// The first non-empty line, cut to [`VERSION_MAX`].
fn version_line(output: &CommandOutput) -> Option<String> {
    [&output.stdout, &output.stderr]
        .into_iter()
        .filter_map(|text| text.lines().map(str::trim).find(|line| !line.is_empty()))
        .next()
        .map(|line| line.chars().take(VERSION_MAX).collect())
}

/// Why `driver` cannot run now: what [`AgentDriver::unavailable`] says, else, when its CLI was
/// `found`, what its `version` rules out ([`version_refusal`]).
#[must_use]
pub fn unavailable(driver: &dyn AgentDriver, found: bool, version: Option<&str>) -> Option<String> {
    driver
        .unavailable()
        .or_else(|| found.then(|| version_refusal(driver, version)).flatten())
}

/// Why `driver`'s installed CLI, whose `--version` printed `version` (`None` when it could not be
/// read), must not run: [`AgentDriver::unsupported_version`], else
/// [`AgentDriver::unreadable_version`]. `None` lets the run start.
#[must_use]
pub fn version_refusal(driver: &dyn AgentDriver, version: Option<&str>) -> Option<String> {
    match version {
        Some(version) => driver.unsupported_version(version),
        None => driver.unreadable_version(),
    }
}

/// What the CLI at `path` prints for its version (its first line), run with the environment a run
/// would get; `None` for a driver that runs no CLI, or when it cannot be read.
pub async fn version<H: Host>(host: &H, driver: &dyn AgentDriver, path: &Path) -> Option<String> {
    let binary = driver.binary()?;
    let env = run_env(host, driver);
    host.run(path, binary.version_args, &env, VERSION_TIMEOUT)
        .await
        .and_then(|output| version_line(&output))
}

/// Why a run on `driver`, whose CLI is at `path`, must not start, by that CLI's version
/// ([`version_refusal`]); `None` when it may, when the driver is not
/// [`AgentDriver::version_gated`] (nothing is spawned), or when the CLI is not installed (the run
/// fails to start on its own).
pub async fn refused_version<H: Host>(
    host: &H,
    driver: &dyn AgentDriver,
    path: Option<&Path>,
) -> Option<String> {
    if !driver.version_gated() {
        return None;
    }
    let version = version(host, driver, path?).await;
    version_refusal(driver, version.as_deref())
}

/// Where Codex keeps `auth.json`: `$CODEX_HOME`, else `~/.codex`, as the child would see them.
fn codex_dir(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    var(env, "CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home_of(env).map(|home| home.join(".codex")))
}

/// The environment `driver`'s run would get, as [`inspect`] and the cache key see it.
fn run_env<H: Host>(host: &H, driver: &dyn AgentDriver) -> Vec<(OsString, OsString)> {
    child_env::build(&host.env(), driver.host_env(), &[]).vars
}

/// Probe one driver: installed, version, login, account. Never fails: whatever cannot be found out
/// is `unknown`/`unattributed`. `path` is where its CLI is, `None` when it is not installed.
pub async fn inspect<H: Host>(
    host: &H,
    driver: &dyn AgentDriver,
    path: Option<PathBuf>,
) -> AgentStatus {
    let capabilities = driver.capabilities();
    let binary = driver.binary();
    let installed = path.is_some() || binary.is_none();
    let env = run_env(host, driver);

    let version = match &path {
        Some(path) => version(host, driver, path).await,
        None => None,
    };
    if let Some(path) = &path
        && !driver.models_command().is_empty()
        && let Some(output) = host
            .run(path, driver.models_command(), &env, PROBE_TIMEOUT)
            .await
    {
        driver.models_listed(&output.stdout);
    }
    let account = if installed {
        account(host, driver, path.as_deref(), &env).await
    } else {
        AgentAccount::unattributed(UnattributedReason::ProbeFailed)
    };
    let path_found = path.is_some() && binary.is_some();
    let (install_method, update_command) = match (&path, binary) {
        (Some(path), Some(binary)) => {
            let real = host.real_path(path);
            let home = home_of(&env);
            let method =
                install_method::detect(&real, home.as_deref(), &capabilities.id, binary.name);
            let command = install_method::update_plan(&method, &capabilities.id, binary.name, path)
                .map(|plan| plan.display);
            (Some(method), command)
        }
        _ => (None, None),
    };
    AgentStatus {
        id: capabilities.id,
        name: capabilities.name,
        installed,
        path: path.map(|path| path.display().to_string()),
        login: account.login(),
        account,
        override_env: binary.map(|binary| binary.override_env.to_owned()),
        install: binary
            .filter(|binary| !binary.install.url.is_empty())
            .map(|binary| AgentInstall {
                url: binary.install.url.to_owned(),
                commands: binary
                    .install
                    .commands
                    .iter()
                    .map(|c| (*c).to_owned())
                    .collect(),
            }),
        unavailable: unavailable(driver, path_found, version.as_deref()),
        version,
        install_method,
        update_command,
        latest_version: None,
    }
}

async fn account<H: Host>(
    host: &H,
    driver: &dyn AgentDriver,
    path: Option<&Path>,
    env: &[(OsString, OsString)],
) -> AgentAccount {
    let source = driver.account_source();
    let has_api_key = source
        .api_key_vars()
        .iter()
        .any(|name| var(env, name).is_some());
    let home = home_of(env);
    // The key's VALUE never reaches a probe: only its presence decides.
    let probe_env: Vec<_> = env
        .iter()
        .filter(|(name, _)| !source.api_key_vars().iter().any(|key| name == key))
        .cloned()
        .collect();
    match source {
        AccountSource::Unsupported => AgentAccount::unattributed(UnattributedReason::Unsupported),
        AccountSource::ClaudeAuthStatus => {
            let status = match path {
                Some(path) => {
                    host.run(
                        path,
                        &["auth", "status", "--json"],
                        &probe_env,
                        PROBE_TIMEOUT,
                    )
                    .await
                }
                None => None,
            }
            .and_then(|output| parse::parse_claude_status(&output.stdout));
            parse::claude_account(status.as_ref(), has_api_key)
        }
        AccountSource::CodexAuthFile => {
            let auth = codex_dir(env).and_then(|dir| host.read_to_string(&dir.join("auth.json")));
            let account = parse::codex_account(auth.as_deref(), has_api_key);
            // A ChatGPT login: its email, plan and workspace come from `codex app-server`'s
            // `account/read`, which answers from the login without a token in the reply.
            match (account, path) {
                (AgentAccount::Identified(identity), Some(path))
                    if identity.credential_kind == ot_api::domain::CredentialKind::Subscription =>
                {
                    let reply = host
                        .converse(
                            path,
                            &["app-server"],
                            &probe_env,
                            CODEX_ACCOUNT_READ,
                            CODEX_ACCOUNT_REPLY,
                            PROBE_TIMEOUT,
                        )
                        .await;
                    AgentAccount::Identified(parse::with_codex_account_read(
                        identity,
                        reply.as_deref(),
                    ))
                }
                (account, _) => account,
            }
        }
        AccountSource::GoogleAccounts => {
            let accounts = home
                .and_then(|home| host.read_to_string(&home.join(".gemini/google_accounts.json")));
            parse::antigravity_account(accounts.as_deref(), has_api_key)
        }
        AccountSource::GrokAuthFile => {
            let dir = var(env, "GROK_HOME")
                .map(PathBuf::from)
                .or_else(|| home.map(|home| home.join(".grok")));
            let auth = dir.and_then(|dir| host.read_to_string(&dir.join("auth.json")));
            parse::grok_account(auth.as_deref(), has_api_key)
        }
        AccountSource::CursorStatus => {
            if has_api_key {
                return parse::cursor_account(None, true);
            }
            let status = match path {
                Some(path) => {
                    host.run(
                        path,
                        &["status", "--format", "json"],
                        &probe_env,
                        PROBE_TIMEOUT,
                    )
                    .await
                }
                None => None,
            };
            parse::cursor_account(status.as_ref().map(|out| out.stdout.as_str()), false)
        }
        AccountSource::CopilotConfig => {
            let config = crate::copilot::copilot_home(|name| var(env, name).map(OsStr::to_owned))
                .and_then(|dir| host.read_to_string(&dir.join("config.json")));
            parse::copilot_account(config.as_deref(), has_api_key)
        }
    }
}

/// `codex app-server`'s JSON-RPC handshake and `account/read`, one message a line.
const CODEX_ACCOUNT_READ: &str = concat!(
    r#"{"method":"initialize","id":0,"params":{"clientInfo":{"name":"openthrottle","title":"OpenThrottle","version":"0"}}}"#,
    "\n",
    r#"{"method":"initialized"}"#,
    "\n",
    r#"{"method":"account/read","id":1,"params":{"refreshToken":false}}"#,
    "\n",
);
/// The reply to `account/read` (`"id":1`).
const CODEX_ACCOUNT_REPLY: &str = r#""id":1,"#;

/// What a cached status depends on: the driver, its CLI, and the (non-secret) variables that pick
/// the account. The key's value is never part of it, only whether one is set.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    driver: String,
    path: Option<PathBuf>,
    dirs: Vec<Option<OsString>>,
    has_api_key: bool,
}

/// Variables whose value moves which account a run bills.
const IDENTITY_DIRS: &[&str] = &[
    ot_platform::HOME_VAR,
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "GROK_HOME",
    "COPILOT_HOME",
    "PI_CODING_AGENT_DIR",
    "GOOSE_PATH_ROOT",
    "CLINE_DATA_DIR",
    "CLINE_DIR",
    "HERMES_HOME",
];

/// Statuses reused for [`TTL`] per (driver, CLI, identity-relevant environment).
#[derive(Debug, Default)]
pub struct StatusCache {
    entries: Mutex<HashMap<CacheKey, (Instant, AgentStatus)>>,
    /// One probe at a time per key: callers that miss together wait for the one in flight and
    /// take its answer, instead of each spawning the CLI (plan f7745a8b).
    flights: Mutex<HashMap<CacheKey, Arc<tokio::sync::Mutex<()>>>>,
}

impl StatusCache {
    /// Drop every cached status.
    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }

    /// [`inspect`], or the status from the last [`TTL`] when nothing identity-relevant changed.
    pub async fn status<H: Host>(
        &self,
        host: &H,
        driver: &dyn AgentDriver,
        path: Option<PathBuf>,
    ) -> AgentStatus {
        let env = run_env(host, driver);
        let source = driver.account_source();
        let key = CacheKey {
            driver: driver.id().to_owned(),
            path: path.clone(),
            dirs: IDENTITY_DIRS
                .iter()
                .map(|name| var(&env, name).map(OsStr::to_owned))
                .collect(),
            has_api_key: source
                .api_key_vars()
                .iter()
                .any(|name| var(&env, name).is_some()),
        };
        if let Some(status) = self.fresh(&key, driver) {
            return status;
        }
        let flight = self
            .flights
            .lock()
            .ok()
            .map(|mut flights| Arc::clone(flights.entry(key.clone()).or_default()));
        let _probing = match &flight {
            Some(flight) => Some(flight.lock().await),
            None => None,
        };
        // A probe that finished while this caller waited answers it.
        if let Some(status) = self.fresh(&key, driver) {
            return status;
        }
        let status = inspect(host, driver, path).await;
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, (at, _)| at.elapsed() < TTL);
            entries.insert(key, (Instant::now(), status.clone()));
        }
        status
    }

    /// The cached status for `key`, if it is younger than [`TTL`].
    fn fresh(&self, key: &CacheKey, driver: &dyn AgentDriver) -> Option<AgentStatus> {
        let entries = self.entries.lock().ok()?;
        let (at, status) = entries.get(key)?;
        // What is in the way of a run changes without the CLI or the account changing.
        (at.elapsed() < TTL).then(|| AgentStatus {
            unavailable: unavailable(
                driver,
                status.path.is_some() && driver.binary().is_some(),
                status.version.as_deref(),
            ),
            ..status.clone()
        })
    }
}

#[cfg(test)]
mod tests;
