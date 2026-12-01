//! Which agent CLIs are installed and which account a run of each would bill: `agents.list`.
//!
//! Bring your own subscription: OT never stores, reads or logs a credential value. An API key
//! reaches a child only through its driver's [`HostEnv`] or the operator passthrough, and its
//! PRESENCE alone decides the credential kind (a key beats a login). The account identity comes
//! only from non-secret sources: `claude auth status --json`, Codex's `auth_mode` and
//! `tokens.account_id`, Antigravity's `active` Google account ([`parse`]).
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
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ot_api::domain::{AgentAccount, AgentStatus, UnattributedReason};

use crate::{AgentDriver, child_env};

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
}

impl AccountSource {
    /// The variables whose PRESENCE means an API key is what a run bills.
    const fn api_key_vars(self) -> &'static [&'static str] {
        match self {
            Self::Unsupported => &[],
            Self::ClaudeAuthStatus => &["ANTHROPIC_API_KEY"],
            Self::CodexAuthFile => &["OPENAI_API_KEY"],
            Self::GoogleAccounts => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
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
}

/// The real machine.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemHost;

impl Host for SystemHost {
    fn env(&self) -> Vec<(OsString, OsString)> {
        std::env::vars_os().collect()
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
        let mut command = tokio::process::Command::new(program);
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
}

fn var<'a>(env: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsStr> {
    env.iter()
        .find(|(key, value)| key == name && !value.is_empty())
        .map(|(_, value)| value.as_os_str())
}

/// The first non-empty line, cut to [`VERSION_MAX`].
fn version_line(output: &CommandOutput) -> Option<String> {
    [&output.stdout, &output.stderr]
        .into_iter()
        .filter_map(|text| text.lines().map(str::trim).find(|line| !line.is_empty()))
        .next()
        .map(|line| line.chars().take(VERSION_MAX).collect())
}

/// Where Codex keeps `auth.json`: `$CODEX_HOME`, else `~/.codex`, as the child would see them.
fn codex_dir(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    var(env, "CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| var(env, "HOME").map(|home| Path::new(home).join(".codex")))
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

    let version = match (&path, &binary) {
        (Some(path), Some(binary)) => host
            .run(path, binary.version_args, &env, VERSION_TIMEOUT)
            .await
            .and_then(|output| version_line(&output)),
        _ => None,
    };
    let account = if installed {
        account(host, driver, path.as_deref(), &env).await
    } else {
        AgentAccount::unattributed(UnattributedReason::ProbeFailed)
    };
    AgentStatus {
        id: capabilities.id,
        name: capabilities.name,
        installed,
        path: path.map(|path| path.display().to_string()),
        version,
        login: account.login(),
        account,
        override_env: binary.map(|binary| binary.override_env.to_owned()),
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
    let home = var(env, "HOME").map(PathBuf::from);
    match source {
        AccountSource::Unsupported => AgentAccount::unattributed(UnattributedReason::Unsupported),
        AccountSource::ClaudeAuthStatus => {
            // The key's VALUE never reaches the probe: only its presence decides.
            let probe_env: Vec<_> = env
                .iter()
                .filter(|(name, _)| !source.api_key_vars().iter().any(|key| name == key))
                .cloned()
                .collect();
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
            parse::codex_account(auth.as_deref(), has_api_key)
        }
        AccountSource::GoogleAccounts => {
            let accounts = home
                .and_then(|home| host.read_to_string(&home.join(".gemini/google_accounts.json")));
            parse::antigravity_account(accounts.as_deref(), has_api_key)
        }
    }
}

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
const IDENTITY_DIRS: &[&str] = &["HOME", "CODEX_HOME", "CLAUDE_CONFIG_DIR"];

/// Statuses reused for [`TTL`] per (driver, CLI, identity-relevant environment).
#[derive(Debug, Default)]
pub struct StatusCache {
    entries: Mutex<HashMap<CacheKey, (Instant, AgentStatus)>>,
}

impl StatusCache {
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
        if let Ok(entries) = self.entries.lock()
            && let Some((at, status)) = entries.get(&key)
            && at.elapsed() < TTL
        {
            return status.clone();
        }
        let status = inspect(host, driver, path).await;
        if let Ok(mut entries) = self.entries.lock() {
            entries.retain(|_, (at, _)| at.elapsed() < TTL);
            entries.insert(key, (Instant::now(), status.clone()));
        }
        status
    }
}

#[cfg(test)]
mod tests;
