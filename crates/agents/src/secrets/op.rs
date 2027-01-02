//! Running `op`, the 1Password command-line tool, to read one reference.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ot_api::OnePasswordMode;
use ot_platform::files::is_executable;
use ot_platform::process::Tree;

use super::connection::Connection;
use super::reference::Reference;
use super::{SecretError, SecretValue};
use crate::child_env::{self, HostEnv};

/// How long one `op read` may take, its prompt in the 1Password app included.
const TIMEOUT: Duration = Duration::from_secs(45);
/// How long `op --version` may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a running `op` is looked at.
const POLL: Duration = Duration::from_millis(10);
/// How long its output is waited for once it has exited: a process it left behind may hold the
/// pipe open.
const DRAIN: Duration = Duration::from_millis(500);

/// What `op` is given of otd's environment in every mode, besides the base keys: the proxy it must
/// go through. No `OP_*` variable is taken from there; a mode's own come from its [`Connection`].
const HEADLESS_ENV: HostEnv = HostEnv {
    keys: &["HTTPS_PROXY", "https_proxy", "NO_PROXY", "no_proxy"],
    prefixes: &[],
};

/// The same for the desktop app, and where its session and `op`'s accounts are.
const DESKTOP_ENV: HostEnv = HostEnv {
    keys: &[
        "HTTPS_PROXY",
        "https_proxy",
        "NO_PROXY",
        "no_proxy",
        "XDG_CONFIG_HOME",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ],
    prefixes: &[],
};

/// How `op` is found and run.
#[derive(Clone)]
pub struct OpCli {
    /// The PATH it is looked up on; `None` is the one agents get.
    path: Option<OsString>,
    /// What stands in for otd's own environment; `None` is the real one.
    env: Option<Vec<(OsString, OsString)>>,
    timeout: Duration,
}

/// Without the environment's values, which may be tokens.
impl std::fmt::Debug for OpCli {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpCli")
            .field("path", &self.path)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// How a run of `op` ended.
enum Ended {
    /// It exited by itself: whether well, and what it printed.
    Exited {
        success: bool,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TimedOut,
}

impl Default for OpCli {
    fn default() -> Self {
        Self::system()
    }
}

impl OpCli {
    /// The user's `op`, on the PATH agents get ([`crate::search_path`]).
    #[must_use]
    pub fn system() -> Self {
        Self {
            path: None,
            env: None,
            timeout: TIMEOUT,
        }
    }

    /// The `op` found on `path` and nowhere else, for tests.
    #[must_use]
    pub fn on_path(path: impl Into<OsString>) -> Self {
        Self {
            path: Some(path.into()),
            env: None,
            timeout: TIMEOUT,
        }
    }

    /// The same, as if `vars` were all of otd's environment, for tests.
    #[must_use]
    pub fn with_env(mut self, vars: &[(&str, &str)]) -> Self {
        self.env = Some(
            vars.iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        );
        self
    }

    /// otd's environment, where a token for `op` may be.
    pub(super) fn host_env(&self) -> Vec<(OsString, OsString)> {
        self.env
            .clone()
            .unwrap_or_else(crate::search_path::host_env)
    }

    /// The same, giving up after `timeout`.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub(super) fn find(&self) -> Result<PathBuf, SecretError> {
        let path = match &self.path {
            Some(path) => Some(path.clone()),
            None => {
                crate::search_path::settled_blocking();
                crate::search_path::current()
            }
        };
        path.iter()
            .flat_map(std::env::split_paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(format!("op{}", std::env::consts::EXE_SUFFIX)))
            .find(|file| is_executable(file))
            .ok_or(SecretError::OpNotInstalled)
    }

    /// Run `program` with `args`, the base environment, what `policy` names and `vars`.
    fn run(
        &self,
        program: &Path,
        args: &[&str],
        policy: HostEnv,
        vars: &[(OsString, OsString)],
        timeout: Duration,
    ) -> std::io::Result<Ended> {
        let mut host = self.host_env();
        // What the user lets through to agents is not for `op`.
        host.retain(|(name, _)| name != child_env::PASSTHROUGH_ENV);
        let mut command = Command::new(program);
        command
            .args(args)
            .env_clear()
            .envs(child_env::build(&host, policy, vars).vars)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // So giving up stops whatever it started too.
        Tree::prepare(&mut command);
        let mut child = command.spawn()?;
        let tree = match Tree::adopt(Some(child.id())) {
            Ok(tree) => tree,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        };
        let stdout = Drain::start(child.stdout.take());
        let stderr = Drain::start(child.stderr.take());
        match wait(&mut child, timeout) {
            Ok(Some(status)) => {
                // What it left running, such as its own background process, is not ours to end.
                tree.let_go();
                Ok(Ended::Exited {
                    success: status.success(),
                    stdout: stdout.finish(),
                    stderr: stderr.finish(),
                })
            }
            Ok(None) => {
                stop(&mut child, &tree);
                Ok(Ended::TimedOut)
            }
            Err(err) => {
                stop(&mut child, &tree);
                Err(err)
            }
        }
    }

    /// The version `program` says it is. It is given no token.
    pub(super) fn version(&self, program: &Path) -> Option<String> {
        let timeout = self.timeout.min(VERSION_TIMEOUT);
        let ended = self.run(program, &["--version"], HostEnv::NONE, &[], timeout);
        let Ok(Ended::Exited {
            success: true,
            stdout,
            ..
        }) = ended
        else {
            return None;
        };
        // `2.30.3`, `2.31.0-beta.01`: anything else is not repeated.
        let said = String::from_utf8(stdout).ok()?;
        let said = said.trim();
        let is_version = said.len() <= 40
            && said.starts_with(|c: char| c.is_ascii_digit())
            && said.contains('.')
            && said
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
        is_version.then(|| said.to_owned())
    }

    /// Read `reference`, signed in as `connection` says. Blocks until `op` answers, at most the
    /// timeout. What `op` printed is in no error.
    pub(super) fn read(
        &self,
        reference: &Reference,
        connection: &Connection,
    ) -> Result<SecretValue, SecretError> {
        let failed = |why: &str| SecretError::OpFailed {
            reference: reference.as_str().to_owned(),
            why: why.to_owned(),
        };
        let account = connection
            .account
            .as_ref()
            .map(|account| format!("--account={account}"));
        let mut args = vec!["read", "--no-newline", reference.as_str()];
        args.extend(account.as_deref());
        let policy = match connection.mode {
            OnePasswordMode::DesktopApp => DESKTOP_ENV,
            OnePasswordMode::ServiceAccount | OnePasswordMode::Connect => HEADLESS_ENV,
        };
        let ended = self
            .run(&self.find()?, &args, policy, &connection.vars, self.timeout)
            .map_err(|err| failed(&format!("op could not be run: {err}")))?;
        match ended {
            Ended::TimedOut => Err(SecretError::OpTimedOut {
                reference: reference.as_str().to_owned(),
                seconds: self.timeout.as_secs(),
            }),
            Ended::Exited {
                success: false,
                stderr,
                ..
            } => Err(why_failed(
                reference,
                connection.mode,
                &String::from_utf8_lossy(&stderr),
            )),
            Ended::Exited { stdout, .. } => match String::from_utf8(stdout) {
                Ok(value) if value.is_empty() => Err(failed("the field is empty")),
                Ok(value) => Ok(SecretValue::new(value)),
                Err(_) => Err(failed("the field is not text")),
            },
        }
    }
}

/// `child`'s exit, or `None` when it is still running after `limit`.
fn wait(child: &mut Child, limit: Duration) -> std::io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= limit {
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

/// Kill `child` and what it started, and reap it.
fn stop(child: &mut Child, tree: &Tree) {
    tree.kill();
    let _ = child.kill();
    let _ = child.wait();
}

/// A pipe read on a thread of its own, so a full one never stalls `op` and one that is held open
/// never stalls us.
struct Drain {
    bytes: Arc<Mutex<Vec<u8>>>,
    /// Closed when the pipe is.
    done: Receiver<()>,
}

impl Drain {
    fn start(pipe: Option<impl Read + Send + 'static>) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (open, done) = mpsc::channel::<()>();
        if let Some(mut pipe) = pipe {
            let bytes = Arc::clone(&bytes);
            std::thread::spawn(move || {
                let _open = open;
                let mut chunk = [0u8; 4096];
                while let Ok(read @ 1..) = pipe.read(&mut chunk) {
                    bytes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend_from_slice(&chunk[..read]);
                }
            });
        }
        Self { bytes, done }
    }

    fn finish(self) -> Vec<u8> {
        let _ = self.done.recv_timeout(DRAIN);
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// What a failed `op read` means, from what it said on stderr. That text itself goes nowhere.
fn why_failed(reference: &Reference, mode: OnePasswordMode, stderr: &str) -> SecretError {
    // The names in the reference are the user's: an item called "signed in" decides nothing.
    let said = stderr
        .replace(reference.as_str(), "")
        .to_lowercase()
        .replace('\u{2019}', "'");
    let says = |texts: &[&str]| texts.iter().any(|text| said.contains(text));
    let headless = mode != OnePasswordMode::DesktopApp;
    if headless
        && says(&[
            "unauthorized",
            "invalid token",
            "invalid bearer token",
            "authentication",
            "deserializeserviceaccount",
            "service account deleted",
            "status 401",
        ])
    {
        return SecretError::OpTokenRefused { whose: mode.name() };
    }
    if mode == OnePasswordMode::Connect
        && says(&["connection refused", "no such host", "dial tcp", "x509"])
    {
        return SecretError::OpFailed {
            reference: reference.as_str().to_owned(),
            why: "the Connect server could not be reached at its address".to_owned(),
        };
    }
    if says(&[
        "signed in",
        "sign in",
        "signin",
        "session expired",
        "locked",
        "no accounts configured",
        "authorization prompt dismissed",
        "authorization denied",
        "authorization timeout",
        "connecting to desktop app",
        "connect to the 1password app",
    ]) {
        return if headless {
            SecretError::OpTokenRefused { whose: mode.name() }
        } else {
            SecretError::OpSignedOut
        };
    }
    if says(&[
        "isn't a vault",
        "isn't an item",
        "isn't a field",
        "isn't a section",
        "could not find",
        "couldn't find",
        "does not have a field",
        "no item found",
        "not found",
    ]) {
        return SecretError::OpNotFound {
            reference: reference.as_str().to_owned(),
        };
    }
    let why = if says(&["more than one item"]) {
        "more than one item has that title: use the item's ID"
    } else {
        "run `op read` with it in a terminal to see why"
    };
    SecretError::OpFailed {
        reference: reference.as_str().to_owned(),
        why: why.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_op_says_is_told_apart() -> Result<(), SecretError> {
        let reference = Reference::parse("op://Private/not signed in/token")?;
        let why = |said: &str| why_failed(&reference, OnePasswordMode::DesktopApp, said);
        for said in [
            "[ERROR] 2026/12/29 10:00:00 You are not currently signed in. Please run `op signin --help` for instructions",
            "[ERROR] 2026/12/29 10:00:00 error initializing client: authorization prompt dismissed, please try again",
            "No accounts configured for use with 1Password CLI.",
        ] {
            assert!(matches!(why(said), SecretError::OpSignedOut), "{said}");
        }
        for said in [
            "[ERROR] could not read secret 'op://Private/not signed in/token': could not find item in vault",
            "[ERROR] \"Privat\" isn't a vault in this account. Specify the vault with its ID or name.",
            "[ERROR] item 'Private/x' does not have a field 'token'",
        ] {
            assert!(
                matches!(why(said), SecretError::OpNotFound { .. }),
                "{said}"
            );
        }
        let other = why("[ERROR] the value was hunter2");
        assert!(matches!(other, SecretError::OpFailed { .. }));
        assert!(!other.to_string().contains("hunter2"));

        // Without the app there is nothing to unlock.
        for mode in [OnePasswordMode::ServiceAccount, OnePasswordMode::Connect] {
            for said in ["You are not currently signed in.", "401 Unauthorized"] {
                let err = why_failed(&reference, mode, said);
                assert!(matches!(err, SecretError::OpTokenRefused { .. }), "{err}");
            }
        }
        let away = why_failed(
            &reference,
            OnePasswordMode::Connect,
            "dial tcp 10.0.0.1:8080: connect: connection refused",
        );
        assert!(away.to_string().contains("could not be reached"), "{away}");
        Ok(())
    }

    /// Only looked up, never run.
    #[cfg(unix)]
    #[test]
    fn op_is_looked_up_on_the_path_agents_get() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir()?;
        let op = dir.path().join("op");
        std::fs::write(&op, "#!/bin/sh\n")?;
        std::fs::set_permissions(&op, std::fs::Permissions::from_mode(0o755))?;
        let before = crate::search_path::current().unwrap_or_default();
        let dirs = std::iter::once(dir.path().to_path_buf()).chain(std::env::split_paths(&before));
        crate::search_path::adopt(std::env::join_paths(dirs).map_err(std::io::Error::other)?);
        let found = OpCli::system().find().ok();
        crate::search_path::adopt(before);
        assert_eq!(found, Some(op));
        Ok(())
    }
}
