//! Running the system `ssh`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;

use crate::Target;

/// How long a ControlMaster stays up after its last client left: long enough that adding a host,
/// then testing it, then opening its threads asks for a password once.
pub const CONTROL_PERSIST: &str = "10m";
/// How long a batch connection may take to open.
const CONNECT_TIMEOUT_SECS: u32 = 15;
/// What names the ssh binary in the environment (tests use a stand-in).
const SSH_BIN_ENV: &str = "OT_SSH_BIN";

/// Why an `ssh` command did not give an answer.
#[derive(Debug, thiserror::Error)]
pub enum SshError {
    /// `ssh` itself could not be started.
    #[error("could not run `{0}`: {1}. Is OpenSSH installed?")]
    Spawn(String, std::io::Error),
    /// A batch connection needs a password, a passphrase, a code or a host key answer: the user
    /// signs in once in a terminal and the connection is reused for a while.
    #[error("{host} needs you to sign in first ({detail})")]
    NeedsLogin { host: String, detail: String },
    /// The command ran and failed, or the connection could not be made.
    #[error("{host}: {detail}")]
    Failed { host: String, detail: String },
    #[error("{0} did not answer in time")]
    Timeout(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// The runner: which `ssh`, and the folder the ControlMaster sockets live in.
#[derive(Clone, Debug)]
pub struct Ssh {
    bin: PathBuf,
    control_dir: PathBuf,
    /// Options put before every command's own (`-F <file>`, say).
    extra: Vec<OsString>,
}

impl Ssh {
    /// Sockets go in `control_dir`. The binary is `ssh` on the PATH, or `$OT_SSH_BIN`.
    #[must_use]
    pub fn new(control_dir: impl Into<PathBuf>) -> Self {
        let bin = std::env::var_os(SSH_BIN_ENV)
            .filter(|v| !v.is_empty())
            .map_or_else(|| PathBuf::from("ssh"), PathBuf::from);
        Self {
            bin,
            control_dir: control_dir.into(),
            extra: Vec::new(),
        }
    }

    /// Put `args` before every command's own options: another config file with `-F`, say.
    #[must_use]
    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.extra = args.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_bin(mut self, bin: impl Into<PathBuf>) -> Self {
        self.bin = bin.into();
        self
    }

    #[must_use]
    pub fn control_dir(&self) -> &Path {
        &self.control_dir
    }

    /// Make the socket folder, readable by its owner only (also when it already exists).
    pub fn prepare(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.control_dir)?;
        #[cfg(unix)]
        {
            ot_platform::files::set_mode(&self.control_dir, 0o700)?;
        }
        Ok(())
    }

    /// The options every command shares: the master socket, and the port when one was given. The
    /// user's `~/.ssh/config` still applies on top.
    fn common(&self, target: &Target) -> Vec<OsString> {
        let socket = self.control_dir.join("%C");
        let socket = socket.to_string_lossy();
        let path = if socket.contains(' ') {
            format!("ControlPath=\"{socket}\"")
        } else {
            format!("ControlPath={socket}")
        };
        let mut args: Vec<OsString> = self.extra.clone();
        // Windows' OpenSSH has no control sockets and fails when asked for one.
        if !cfg!(windows) {
            args.extend([
                "-o".into(),
                "ControlMaster=auto".into(),
                "-o".into(),
                path.into(),
                "-o".into(),
                format!("ControlPersist={CONTROL_PERSIST}").into(),
            ]);
        }
        if let Some(port) = target.port {
            args.push("-p".into());
            args.push(port.to_string().into());
        }
        args
    }

    /// The command that signs in to `target` interactively: it asks whatever the host asks, opens
    /// the master, runs a one-line remote command and ends. The master stays up behind it.
    #[must_use]
    pub fn login(&self, target: &Target) -> Vec<String> {
        let mut args = vec![self.bin.to_string_lossy().into_owned()];
        args.extend(
            self.common(target)
                .into_iter()
                .map(|a| a.to_string_lossy().into_owned()),
        );
        args.extend([
            "-o".to_owned(),
            "ConnectTimeout=30".to_owned(),
            "-t".to_owned(),
            target.destination(),
            "echo 'Signed in. OpenThrottle will reuse this connection; you can close this terminal.'"
                .to_owned(),
        ]);
        args
    }

    /// [`Ssh::login`] as one line a shell runs.
    #[must_use]
    pub fn login_line(&self, target: &Target) -> String {
        self.login(target)
            .iter()
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The program and arguments that run `remote` on the host in batch mode, which never asks
    /// anything, for a caller that runs the process itself.
    #[must_use]
    pub fn batch(&self, target: &Target, remote: &str) -> (PathBuf, Vec<OsString>) {
        let mut args = self.common(target);
        args.extend([
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            format!("ConnectTimeout={CONNECT_TIMEOUT_SECS}").into(),
            "-T".into(),
            target.destination().into(),
            remote.into(),
        ]);
        (self.bin.clone(), args)
    }

    /// Why an `ssh` that ended with `code` failed, from what it printed to stderr.
    #[must_use]
    pub fn failure(target: &Target, stderr: &str, code: Option<i32>) -> SshError {
        classify(&target.display(), &last_lines(stderr, 3), code)
    }

    /// Run `remote` on the host in batch mode (it never asks anything), with `stdin` fed to it.
    /// Returns what it printed to stdout.
    pub async fn run(
        &self,
        target: &Target,
        remote: &str,
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<String, SshError> {
        let (program, args) = self.batch(target, remote);
        let mut command = Command::new(program);
        command.args(args);
        let output = self.finish(command, target, stdin, timeout).await?;
        Ok(String::from_utf8_lossy(&output).into_owned())
    }

    /// Whether a master for `target` is up.
    pub async fn is_open(&self, target: &Target) -> bool {
        self.control(target, "check", None).await.is_ok()
    }

    /// Ask the master to also forward `127.0.0.1:local` to `127.0.0.1:remote` on the host.
    pub async fn forward(&self, target: &Target, local: u16, remote: u16) -> Result<(), SshError> {
        self.control(target, "forward", Some(&forward_spec(local, remote)))
            .await
    }

    /// Stop that forward.
    pub async fn cancel_forward(
        &self,
        target: &Target,
        local: u16,
        remote: u16,
    ) -> Result<(), SshError> {
        self.control(target, "cancel", Some(&forward_spec(local, remote)))
            .await
    }

    /// Close the master (and its forwards).
    pub async fn close(&self, target: &Target) -> Result<(), SshError> {
        self.control(target, "exit", None).await
    }

    async fn control(
        &self,
        target: &Target,
        op: &str,
        forward: Option<&str>,
    ) -> Result<(), SshError> {
        let mut command = Command::new(&self.bin);
        command.args(self.common(target)).args(["-O", op]);
        if let Some(spec) = forward {
            command.args(["-L", spec]);
        }
        command.arg(target.destination());
        self.finish(command, target, None, Duration::from_secs(20))
            .await
            .map(|_| ())
    }

    async fn finish(
        &self,
        mut command: Command,
        target: &Target,
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Vec<u8>, SshError> {
        ot_platform::process::no_window(command.as_std_mut());
        command
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let host = target.display();
        let mut child = command
            .spawn()
            .map_err(|err| SshError::Spawn(self.bin.display().to_string(), err))?;
        let feed = match (stdin, child.stdin.take()) {
            (Some(bytes), Some(mut pipe)) => {
                let bytes = bytes.to_vec();
                Some(tokio::spawn(async move {
                    let _ = pipe.write_all(&bytes).await;
                    let _ = pipe.shutdown().await;
                }))
            }
            _ => None,
        };
        let waited = tokio::time::timeout(timeout, child.wait_with_output()).await;
        if let Some(feed) = feed {
            feed.abort();
        }
        let output = waited
            .map_err(|_| SshError::Timeout(host.clone()))?
            .map_err(SshError::Io)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(Self::failure(target, &stderr, output.status.code()))
    }
}

fn forward_spec(local: u16, remote: u16) -> String {
    format!("127.0.0.1:{local}:127.0.0.1:{remote}")
}

/// A free port on the loopback right now (it is released again: whoever uses it must be quick).
pub fn free_local_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join(" / ")
}

fn classify(host: &str, detail: &str, code: Option<i32>) -> SshError {
    let lower = detail.to_lowercase();
    let needs_login = [
        "permission denied",
        "host key verification failed",
        "too many authentication failures",
        "no control socket",
        "control socket connect",
        "authentication failed",
    ]
    .iter()
    .any(|marker| lower.contains(marker));
    if needs_login {
        return SshError::NeedsLogin {
            host: host.to_owned(),
            detail: detail.to_owned(),
        };
    }
    let detail = if detail.is_empty() {
        format!(
            "ssh exited with status {}",
            code.map_or("?".to_owned(), |c| c.to_string())
        )
    } else {
        detail.to_owned()
    };
    SshError::Failed {
        host: host.to_owned(),
        detail,
    }
}

/// `text` as one shell word.
#[must_use]
pub fn shell_quote(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_command_opens_a_persistent_master_and_never_batch_mode() {
        let ssh = Ssh::new("/tmp/ot-ssh").with_bin("ssh");
        let target = Target::parse("me@host:2222").unwrap_or_else(|e| panic!("{e}"));
        let line = ssh.login_line(&target);
        // Windows' ssh cannot share a connection.
        if cfg!(unix) {
            assert!(line.contains("ControlMaster=auto"), "{line}");
            assert!(line.contains("ControlPath=/tmp/ot-ssh/%C"), "{line}");
            assert!(line.contains("ControlPersist=10m"), "{line}");
        }
        assert!(
            line.contains("-p 2222") && line.contains("me@host"),
            "{line}"
        );
        assert!(!line.contains("BatchMode"), "{line}");
    }

    #[test]
    fn a_batch_command_never_asks_and_shares_the_master() {
        let ssh = Ssh::new("/tmp/ot-ssh").with_bin("ssh");
        let target = Target::parse("me@host").unwrap_or_else(|e| panic!("{e}"));
        let (_, args) = ssh.batch(&target, "true");
        let args: Vec<_> = args.iter().map(|a| a.to_string_lossy()).collect();
        let line = args.join(" ");
        assert!(line.contains("BatchMode=yes"), "{line}");
        assert!(
            cfg!(windows) || line.contains("ControlMaster=auto"),
            "{line}"
        );
        assert!(line.ends_with("-T me@host true"), "{line}");
    }

    #[test]
    fn a_missing_password_is_a_sign_in_not_a_failure() {
        assert!(matches!(
            classify(
                "h",
                "me@h: Permission denied (publickey,password).",
                Some(255)
            ),
            SshError::NeedsLogin { .. }
        ));
        assert!(matches!(
            classify(
                "h",
                "ssh: connect to host h port 22: Connection refused",
                Some(255)
            ),
            SshError::Failed { .. }
        ));
    }

    #[test]
    fn quoting_keeps_a_word_whole() {
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote("plain-1.2"), "plain-1.2");
    }

    #[cfg(unix)]
    #[test]
    fn the_socket_folder_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("a").join("ssh");
        let ssh = Ssh::new(&path);
        ssh.prepare().unwrap_or_else(|e| panic!("{e}"));
        let mode = |p: &Path| std::fs::metadata(p).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode(&path).unwrap_or(0), 0o700);
        // Again, over a folder that was left too open.
        ot_platform::files::set_mode(&path, 0o755).unwrap_or_else(|e| panic!("{e}"));
        ssh.prepare().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(mode(&path).unwrap_or(0), 0o700);
    }
}
