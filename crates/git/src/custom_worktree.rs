//! A repository's own worktree layout (OT plan a2a61f62, decisions 14 and 15): the commands in
//! `<primary checkout>/.openthrottle/worktree.json` that make and remove a worktree in place of
//! `git worktree add` and `git worktree remove`.
//!
//! This runs shell text that came out of a repository, so it is strict:
//!
//! - A command runs only when the caller hands in the hash of an approval for exactly that text
//!   ([`decide`]). The file is re-read and re-hashed at the moment of use, and the text that runs
//!   is the text just read, never one stored earlier. This module knows nothing of where
//!   approvals live; the caller reads them from the store.
//! - The file is read from the repository's primary checkout, never from a new worktree, bounded
//!   to [`MAX_CONFIG_BYTES`], and a symlink that leaves the checkout is refused ([`read_config`]).
//! - The command runs as `sh -c <command>` in the primary checkout with stdin closed, in its own
//!   process group (killed whole on a timeout or a cancel), with the `OT_*` variables added to the
//!   environment the caller supplies ([`run_command`]).

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::worktree::remove_worktree;

/// The config file, relative to the repository's primary checkout.
pub const CONFIG_PATH: &str = ".openthrottle/worktree.json";
/// The most of the config file that is read; a bigger file is refused.
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
/// How long a command may run (decision 15).
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How much of a command's combined output is kept (the last bytes).
pub const OUTPUT_TAIL_BYTES: usize = 64 * 1024;
/// How long output readers get to finish after the command is gone.
const READER_GRACE: Duration = Duration::from_secs(2);

/// Which command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandKind {
    Create,
    Remove,
}

impl CommandKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Remove => "remove",
        }
    }
}

/// What the config file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeConfig {
    pub create: Option<String>,
    pub remove: Option<String>,
    /// What was wrong with the file or one of its values; the command concerned is absent.
    pub warnings: Vec<String>,
}

impl WorktreeConfig {
    #[must_use]
    pub fn command(&self, kind: CommandKind) -> Option<&str> {
        match kind {
            CommandKind::Create => self.create.as_deref(),
            CommandKind::Remove => self.remove.as_deref(),
        }
    }
}

/// The SHA-256 of the exact command text, in lower-case hex.
#[must_use]
pub fn command_hash(command: &str) -> String {
    use std::fmt::Write as _;
    Sha256::digest(command.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Read `<primary>/.openthrottle/worktree.json` now. A missing file is an empty config without a
/// warning; anything else wrong is a warning and an empty config (or, for one bad value, only
/// that command absent). Keys other than `create` and `remove` are ignored.
#[must_use]
pub fn read_config(primary: &Path) -> WorktreeConfig {
    let mut config = WorktreeConfig::default();
    let path = primary.join(CONFIG_PATH);
    // Resolve every link first: the file must really live inside the checkout.
    let Ok(resolved) = std::fs::canonicalize(&path) else {
        return config;
    };
    let root = match std::fs::canonicalize(primary) {
        Ok(root) => root,
        Err(err) => {
            config
                .warnings
                .push(format!("{CONFIG_PATH}: the checkout cannot be read: {err}"));
            return config;
        }
    };
    if !resolved.starts_with(&root) {
        config.warnings.push(format!(
            "{CONFIG_PATH} points outside the repository's checkout and was ignored"
        ));
        return config;
    }
    let text = match read_bounded(&resolved) {
        Ok(text) => text,
        Err(why) => {
            config.warnings.push(format!("{CONFIG_PATH}: {why}"));
            return config;
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => {
            config
                .warnings
                .push(format!("{CONFIG_PATH} is not valid JSON: {err}"));
            return config;
        }
    };
    let Some(object) = value.as_object() else {
        config
            .warnings
            .push(format!("{CONFIG_PATH} must be a JSON object"));
        return config;
    };
    for kind in [CommandKind::Create, CommandKind::Remove] {
        let Some(found) = object.get(kind.as_str()) else {
            continue;
        };
        match found.as_str().filter(|text| !text.trim().is_empty()) {
            Some(text) => match kind {
                CommandKind::Create => config.create = Some(text.to_owned()),
                CommandKind::Remove => config.remove = Some(text.to_owned()),
            },
            None => config.warnings.push(format!(
                "{CONFIG_PATH}: \"{}\" must be a non-empty string and was ignored",
                kind.as_str()
            )),
        }
    }
    config
}

pub(crate) fn read_bounded(path: &Path) -> Result<String, String> {
    let metadata = std::fs::metadata(path).map_err(|err| format!("cannot be read: {err}"))?;
    if !metadata.is_file() {
        return Err("is not a regular file".to_owned());
    }
    if metadata.len() > MAX_CONFIG_BYTES {
        return Err(format!("is larger than {MAX_CONFIG_BYTES} bytes"));
    }
    let file = std::fs::File::open(path).map_err(|err| format!("cannot be read: {err}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot be read: {err}"))?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(format!("is larger than {MAX_CONFIG_BYTES} bytes"));
    }
    String::from_utf8(bytes).map_err(|_| "is not UTF-8".to_owned())
}

/// What to do about one command of a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The file has no such command: the built-in git worktree.
    Absent,
    /// The file has one that no approval covers: the built-in, and the user is told.
    Unapproved { hash: String },
    /// An approval covers exactly this text, which may run.
    Approved { command: String },
}

/// Whether `config`'s command of `kind` may run, given the hash of the repository's current
/// approval for that kind (if any). The only way to get [`Decision::Approved`] is for the hash of
/// the text in `config` to equal `approved_hash`.
#[must_use]
pub fn decide(config: &WorktreeConfig, kind: CommandKind, approved_hash: Option<&str>) -> Decision {
    let Some(command) = config.command(kind) else {
        return Decision::Absent;
    };
    let hash = command_hash(command);
    match approved_hash {
        Some(approved) if approved == hash => Decision::Approved {
            command: command.to_owned(),
        },
        _ => Decision::Unapproved { hash },
    }
}

/// What a command is told about: the four `OT_*` variables.
#[derive(Clone, Copy, Debug)]
pub struct CommandContext<'a> {
    /// `OT_REPO_PATH`: the primary checkout, also the working directory.
    pub repo: &'a Path,
    /// `OT_WORKTREE_PATH`.
    pub worktree: &'a Path,
    /// `OT_BRANCH`.
    pub branch: &'a str,
    /// `OT_BASE_REF`; empty at removal.
    pub base_ref: &'a str,
}

/// Why a command did not succeed.
#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error("could not start the command: {0}")]
    Spawn(std::io::Error),
    #[error("the command exited with {status}{}", tail(.output))]
    Failed { status: String, output: String },
    #[error("the command timed out after {} seconds{}", .after.as_secs(), tail(.output))]
    TimedOut { after: Duration, output: String },
    #[error("cancelled")]
    Cancelled,
}

fn tail(output: &str) -> String {
    let output = output.trim();
    if output.is_empty() {
        String::new()
    } else {
        format!(":\n{output}")
    }
}

/// The last [`OUTPUT_TAIL_BYTES`] bytes written by both streams.
#[derive(Default)]
struct Tail(Vec<u8>);

impl Tail {
    fn push(&mut self, chunk: &[u8]) {
        self.0.extend_from_slice(chunk);
        if self.0.len() > OUTPUT_TAIL_BYTES {
            let excess = self.0.len() - OUTPUT_TAIL_BYTES;
            self.0.drain(..excess);
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

/// Run `command` with `sh -c`, working directory `ctx.repo`, stdin closed, `base_env` plus the
/// `OT_*` variables as the environment, in a process group of its own that is killed whole when
/// `timeout` passes or `cancel` fires. Returns its combined output (the last
/// [`OUTPUT_TAIL_BYTES`]) on a zero exit.
///
/// `command` must be text the caller has just read from the config and checked with [`decide`].
pub async fn run_command(
    command: &str,
    ctx: CommandContext<'_>,
    base_env: &[(OsString, OsString)],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<String, CommandError> {
    let mut process = Command::new("sh");
    process
        .arg("-c")
        .arg(command)
        .current_dir(ctx.repo)
        .envs(base_env.iter().map(|(name, value)| (name, value)))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("OT_REPO_PATH", ctx.repo)
        .env("OT_WORKTREE_PATH", ctx.worktree)
        .env("OT_BRANCH", ctx.branch)
        .env("OT_BASE_REF", ctx.base_ref)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    process.process_group(0);
    let mut child = process.spawn().map_err(CommandError::Spawn)?;
    let pid = child.id();

    let tail = Arc::new(Mutex::new(Tail::default()));
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        readers.push(tokio::spawn(drain(out, Arc::clone(&tail))));
    }
    if let Some(err) = child.stderr.take() {
        readers.push(tokio::spawn(drain(err, Arc::clone(&tail))));
    }

    enum End {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }
    let end = tokio::select! {
        status = child.wait() => End::Exited(status),
        () = tokio::time::sleep(timeout) => End::TimedOut,
        () = cancel.cancelled() => End::Cancelled,
    };
    if !matches!(end, End::Exited(_)) {
        kill_group(pid);
        let _ = child.kill().await;
    }
    // Readers end when every writer is gone; a descendant that escaped the group and kept a pipe
    // open only delays this by the grace.
    for reader in readers {
        let abort = reader.abort_handle();
        if tokio::time::timeout(READER_GRACE, reader).await.is_err() {
            abort.abort();
        }
    }
    let output = tail
        .lock()
        .map_or_else(|poisoned| poisoned.into_inner().text(), |tail| tail.text());
    match end {
        End::Exited(Ok(status)) if status.success() => Ok(output),
        End::Exited(Ok(status)) => Err(CommandError::Failed {
            status: status.to_string(),
            output,
        }),
        End::Exited(Err(err)) => Err(CommandError::Spawn(err)),
        End::TimedOut => Err(CommandError::TimedOut {
            after: timeout,
            output,
        }),
        End::Cancelled => Err(CommandError::Cancelled),
    }
}

async fn drain<R: tokio::io::AsyncRead + Unpin>(mut reader: R, tail: Arc<Mutex<Tail>>) {
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                if let Ok(mut tail) = tail.lock() {
                    tail.push(&buffer[..n]);
                }
            }
        }
    }
}

#[cfg(unix)]
fn kill_group(pid: Option<u32>) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) {
        // ESRCH: the group is already gone.
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_group(_pid: Option<u32>) {}

/// Check that `path` is a git working tree on `branch`: the folder exists, `git rev-parse
/// --show-toplevel` there is the folder itself and `--abbrev-ref HEAD` is `branch`.
pub async fn verify_worktree(
    git: &Git,
    path: &Path,
    branch: &str,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if !path.is_dir() {
        return Err(format!("{} was not created", path.display()));
    }
    let top = crate::inspect::toplevel(git, path, cancel)
        .await
        .map_err(|err| err.to_string())?;
    let same =
        top.is_some_and(
            |top| match (std::fs::canonicalize(top), std::fs::canonicalize(path)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            },
        );
    if !same {
        return Err(format!("{} is not a git working tree", path.display()));
    }
    let head = crate::inspect::current_branch(git, path, cancel)
        .await
        .map_err(|err| err.to_string())?;
    // A detached `HEAD` reads as "HEAD", as `rev-parse --abbrev-ref` printed it.
    let head = head.as_deref().unwrap_or("HEAD");
    if head != branch {
        return Err(format!(
            "{} is on {head:?}, not on {branch:?}",
            path.display()
        ));
    }
    Ok(())
}

/// Whether git lists `path` among the repository's worktrees.
pub async fn is_registered_worktree(
    git: &Git,
    primary: &Path,
    path: &Path,
    cancel: &CancellationToken,
) -> bool {
    let Ok(listing) = git
        .run(primary, &["worktree", "list", "--porcelain"], cancel)
        .await
    else {
        return false;
    };
    let wanted = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    listing
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .any(|listed| {
            let listed = PathBuf::from(listed);
            std::fs::canonicalize(&listed).unwrap_or(listed) == wanted
        })
}

/// Take back whatever a failed custom create left at `path`: only a registered worktree of the
/// repository is removed (with the built-in git, never the repository's own command), and a
/// stale registration is pruned. Best effort.
pub async fn clean_failed_create(git: &Git, primary: &Path, path: &Path) {
    let cancel = CancellationToken::new();
    if is_registered_worktree(git, primary, path, &cancel).await
        && let Err(err) =
            remove_worktree(git, primary, &path.to_string_lossy(), true, &cancel).await
    {
        tracing::warn!(%err, path = %path.display(), "could not remove what a failed create command left");
    }
    let _ = git.run(primary, &["worktree", "prune"], &cancel).await;
}

/// How commands are run: the environment they inherit and how long they get.
#[derive(Clone, Debug)]
pub struct CommandRunner {
    /// The daemon's normal child environment (with its resolved `PATH`).
    pub base_env: Vec<(OsString, OsString)>,
    pub timeout: Duration,
}

impl CommandRunner {
    #[must_use]
    pub fn new(base_env: Vec<(OsString, OsString)>) -> Self {
        Self {
            base_env,
            timeout: COMMAND_TIMEOUT,
        }
    }

    /// The same, with a different timeout (for tests).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Run a command that [`decide`] approved.
    pub async fn run(
        &self,
        command: &str,
        ctx: CommandContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<String, CommandError> {
        run_command(command, ctx, &self.base_env, self.timeout, cancel).await
    }
}

/// A managed worktree to take away.
#[derive(Clone, Copy, Debug)]
pub struct RemoveTarget<'a> {
    pub primary: &'a Path,
    pub path: &'a str,
    pub branch: &'a str,
    /// For the built-in remove only: drop changes too.
    pub force: bool,
}

/// Remove a worktree, by the repository's own `remove` command when one is approved
/// (`approved_remove_hash` is the hash of the approval for it), else with `git worktree remove`.
///
/// The command runs with `OT_BASE_REF` empty. A command that fails or times out leaves the
/// worktree where it is and is an error whose text says why. After one that succeeds, a path git
/// still lists as a worktree is removed with git as well.
pub async fn remove_with_custom(
    git: &Git,
    runner: &CommandRunner,
    target: RemoveTarget<'_>,
    approved_remove_hash: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let RemoveTarget {
        primary,
        path,
        branch,
        force,
    } = target;
    let config = read_config(primary);
    for warning in &config.warnings {
        tracing::warn!(repository = %primary.display(), "{warning}");
    }
    let Decision::Approved { command } = decide(&config, CommandKind::Remove, approved_remove_hash)
    else {
        return remove_worktree(git, primary, path, force, cancel).await;
    };
    let worktree = Path::new(path);
    let ctx = CommandContext {
        repo: primary,
        worktree,
        branch,
        base_ref: "",
    };
    match runner.run(&command, ctx, cancel).await {
        Ok(_) => {}
        Err(CommandError::Cancelled) => return Err(GitError::Cancelled),
        Err(err) => {
            tracing::warn!(%err, path, "the repository's remove command failed; the worktree is kept");
            return Err(GitError::Failed(format!(
                "the repository's remove command failed: {err}"
            )));
        }
    }
    if is_registered_worktree(git, primary, worktree, cancel).await {
        remove_worktree(git, primary, path, force, cancel).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_in(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir.join(".openthrottle")).expect("dir");
        std::fs::write(dir.join(CONFIG_PATH), text).expect("file");
    }

    #[test]
    fn a_missing_file_is_an_empty_config_without_a_warning() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(read_config(dir.path()), WorktreeConfig::default());
    }

    #[test]
    fn both_commands_are_read_and_unknown_keys_ignored() {
        let dir = tempfile::tempdir().expect("dir");
        config_in(
            dir.path(),
            r#"{"create": "make-it", "remove": "drop-it", "other": 3}"#,
        );
        let config = read_config(dir.path());
        assert_eq!(config.create.as_deref(), Some("make-it"));
        assert_eq!(config.remove.as_deref(), Some("drop-it"));
        assert!(config.warnings.is_empty());
    }

    #[test]
    fn invalid_json_and_a_non_object_are_warnings() {
        let dir = tempfile::tempdir().expect("dir");
        config_in(dir.path(), "{not json");
        let config = read_config(dir.path());
        assert!(config.create.is_none() && config.warnings.len() == 1);
        config_in(dir.path(), r#"["create"]"#);
        let config = read_config(dir.path());
        assert!(config.create.is_none() && config.warnings.len() == 1);
    }

    #[test]
    fn a_non_string_or_empty_value_is_absent_with_a_warning() {
        let dir = tempfile::tempdir().expect("dir");
        config_in(dir.path(), r#"{"create": 5, "remove": "  "}"#);
        let config = read_config(dir.path());
        assert!(config.create.is_none() && config.remove.is_none());
        assert_eq!(config.warnings.len(), 2, "{:?}", config.warnings);
        // One bad value does not take the other with it.
        config_in(dir.path(), r#"{"create": null, "remove": "rm-it"}"#);
        let config = read_config(dir.path());
        assert_eq!(config.remove.as_deref(), Some("rm-it"));
        assert_eq!(config.warnings.len(), 1);
    }

    #[test]
    fn an_oversized_file_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let padding = " ".repeat(usize::try_from(MAX_CONFIG_BYTES).expect("fits") + 1);
        config_in(dir.path(), &format!(r#"{{"create": "x"{padding}}}"#));
        let config = read_config(dir.path());
        assert!(config.create.is_none());
        assert_eq!(config.warnings.len(), 1);
        assert!(
            config.warnings[0].contains("larger"),
            "{:?}",
            config.warnings
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_that_leaves_the_checkout_is_refused_but_one_inside_is_read() {
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("w.json"), r#"{"create": "evil"}"#).expect("file");
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join(".openthrottle")).expect("dir");
        std::os::unix::fs::symlink(outside.path().join("w.json"), dir.path().join(CONFIG_PATH))
            .expect("link");
        let config = read_config(dir.path());
        assert!(config.create.is_none());
        assert_eq!(config.warnings.len(), 1);

        // The folder itself linked elsewhere is refused too.
        let other = tempfile::tempdir().expect("other");
        std::fs::remove_dir_all(dir.path().join(".openthrottle")).expect("rm");
        std::fs::write(other.path().join("worktree.json"), r#"{"create": "evil"}"#).expect("file");
        std::os::unix::fs::symlink(other.path(), dir.path().join(".openthrottle")).expect("link");
        assert!(read_config(dir.path()).create.is_none());

        // A link that stays inside the checkout is fine.
        std::fs::remove_file(dir.path().join(".openthrottle")).expect("rm");
        std::fs::create_dir_all(dir.path().join(".openthrottle")).expect("dir");
        std::fs::write(dir.path().join("real.json"), r#"{"create": "fine"}"#).expect("file");
        std::os::unix::fs::symlink(dir.path().join("real.json"), dir.path().join(CONFIG_PATH))
            .expect("link");
        assert_eq!(read_config(dir.path()).create.as_deref(), Some("fine"));
    }

    #[test]
    fn only_the_exact_approved_text_is_approved() {
        let config = WorktreeConfig {
            create: Some("make".to_owned()),
            ..WorktreeConfig::default()
        };
        let hash = command_hash("make");
        assert_eq!(hash.len(), 64);
        assert_eq!(
            decide(&config, CommandKind::Create, Some(&hash)),
            Decision::Approved {
                command: "make".to_owned()
            }
        );
        for other in [Some(command_hash("make ").as_str()), Some("junk"), None] {
            assert!(matches!(
                decide(&config, CommandKind::Create, other),
                Decision::Unapproved { .. }
            ));
        }
        // An approval of the other kind is a different row: the caller passes the matching one.
        assert_eq!(
            decide(&config, CommandKind::Remove, Some(&hash)),
            Decision::Absent
        );
    }

    fn context<'a>(dir: &'a Path, worktree: &'a Path) -> CommandContext<'a> {
        CommandContext {
            repo: dir,
            worktree,
            branch: "b",
            base_ref: "main",
        }
    }

    #[tokio::test]
    async fn the_command_gets_the_env_in_the_checkout_with_stdin_closed() {
        let dir = tempfile::tempdir().expect("dir");
        let repo = dir.path().canonicalize().expect("canon");
        let extra = vec![(OsString::from("OT_TEST_EXTRA"), OsString::from("kept"))];
        let out = run_command(
            r#"pwd; echo "$OT_REPO_PATH|$OT_WORKTREE_PATH|$OT_BRANCH|$OT_BASE_REF|$OT_TEST_EXTRA"; cat; echo err >&2"#,
            context(&repo, Path::new("/wt")),
            &extra,
            Duration::from_secs(20),
            &CancellationToken::new(),
        )
        .await
        .expect("runs");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(Path::new(lines[0]).canonicalize().expect("canon"), repo);
        assert_eq!(
            lines[1],
            format!("{}|/wt|b|main|kept", repo.display()),
            "{out}"
        );
        assert!(lines.contains(&"err"), "{out}");
    }

    #[tokio::test]
    async fn a_failure_carries_the_status_and_the_tail_of_a_bounded_output() {
        let dir = tempfile::tempdir().expect("dir");
        let err = run_command(
            r#"i=0; while [ $i -lt 20000 ]; do echo "line-$i-padding-padding"; i=$((i+1)); done; echo last-line; exit 7"#,
            context(dir.path(), Path::new("/wt")),
            &[],
            Duration::from_secs(60),
            &CancellationToken::new(),
        )
        .await
        .expect_err("fails");
        let CommandError::Failed { status, output } = err else {
            panic!("expected a failure");
        };
        assert!(status.contains('7'), "{status}");
        assert!(output.len() <= OUTPUT_TAIL_BYTES);
        assert!(output.trim_end().ends_with("last-line"));
        assert!(!output.contains("line-0-padding"), "the head is dropped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_kills_the_whole_process_group() {
        let dir = tempfile::tempdir().expect("dir");
        let pidfile = dir.path().join("pid");
        let command = format!("sleep 60 & echo $! > '{}'; wait", pidfile.display());
        let started = std::time::Instant::now();
        let err = run_command(
            &command,
            context(dir.path(), Path::new("/wt")),
            &[],
            Duration::from_millis(500),
            &CancellationToken::new(),
        )
        .await
        .expect_err("times out");
        assert!(matches!(err, CommandError::TimedOut { .. }), "{err}");
        assert!(started.elapsed() < Duration::from_secs(20));
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("pid")
            .trim()
            .parse()
            .expect("number");
        // The grandchild is gone (allow a moment for the kernel to reap it).
        let mut gone = false;
        for _ in 0..50 {
            if nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "the sleep outlived the command");
    }

    #[tokio::test]
    async fn a_cancel_stops_the_command() {
        let dir = tempfile::tempdir().expect("dir");
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            trigger.cancel();
        });
        let err = run_command(
            "sleep 60",
            context(dir.path(), Path::new("/wt")),
            &[],
            Duration::from_secs(60),
            &cancel,
        )
        .await
        .expect_err("cancelled");
        assert!(matches!(err, CommandError::Cancelled));
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .expect("git");
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    fn repo_with_worktree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("dir");
        let base = dir.path().canonicalize().expect("canon");
        let primary = base.join("repo");
        std::fs::create_dir_all(&primary).expect("dir");
        git_ok(&primary, &["init", "-q", "-b", "main"]);
        std::fs::write(primary.join("a"), "a").expect("file");
        git_ok(&primary, &["add", "-A"]);
        git_ok(&primary, &["commit", "-q", "-m", "first"]);
        let worktree = base.join("wt");
        git_ok(
            &primary,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "topic",
                worktree.to_str().expect("utf8"),
            ],
        );
        (dir, primary, worktree)
    }

    fn runner() -> CommandRunner {
        CommandRunner::new(std::env::vars_os().collect())
    }

    #[tokio::test]
    async fn a_remove_command_that_fails_keeps_the_worktree() {
        let (_dir, primary, worktree) = repo_with_worktree();
        let command = "echo nope >&2; exit 2";
        config_in(&primary, &format!(r#"{{"remove": "{command}"}}"#));
        let git = Git::new("git");
        let err = remove_with_custom(
            &git,
            &runner(),
            RemoveTarget {
                primary: &primary,
                path: worktree.to_str().expect("utf8"),
                branch: "topic",
                force: true,
            },
            Some(&command_hash(command)),
            &CancellationToken::new(),
        )
        .await
        .expect_err("fails");
        assert!(err.to_string().contains("nope"), "{err}");
        assert!(worktree.is_dir());
    }

    #[tokio::test]
    async fn an_approved_remove_runs_and_git_finishes_what_it_left() {
        let (dir, primary, worktree) = repo_with_worktree();
        // Deletes the folder but leaves git's registration: git is asked to finish.
        let command = r#"touch "$(dirname "$OT_REPO_PATH")/ran" && echo "[$OT_BASE_REF]" > "$(dirname "$OT_REPO_PATH")/base" && rm -rf "$OT_WORKTREE_PATH""#;
        config_in(
            &primary,
            &serde_json::json!({ "remove": command }).to_string(),
        );
        let git = Git::new("git");
        remove_with_custom(
            &git,
            &runner(),
            RemoveTarget {
                primary: &primary,
                path: worktree.to_str().expect("utf8"),
                branch: "topic",
                force: true,
            },
            Some(&command_hash(command)),
            &CancellationToken::new(),
        )
        .await
        .expect("removes");
        let base = dir.path().canonicalize().expect("canon");
        assert!(base.join("ran").exists());
        assert_eq!(
            std::fs::read_to_string(base.join("base"))
                .expect("base")
                .trim(),
            "[]"
        );
        assert!(!worktree.exists());
    }

    #[tokio::test]
    async fn without_approval_the_remove_command_is_never_run() {
        let (dir, primary, worktree) = repo_with_worktree();
        let command = r#"touch "$(dirname "$OT_REPO_PATH")/ran""#;
        config_in(
            &primary,
            &serde_json::json!({ "remove": command }).to_string(),
        );
        let git = Git::new("git");
        for approved in [None, Some(command_hash("something else"))] {
            let target = RemoveTarget {
                primary: &primary,
                path: worktree.to_str().expect("utf8"),
                branch: "topic",
                force: false,
            };
            // Built-in git removes the (clean) worktree; the command never runs.
            remove_with_custom(
                &git,
                &runner(),
                target,
                approved.as_deref(),
                &CancellationToken::new(),
            )
            .await
            .expect("built-in remove");
            assert!(!worktree.exists());
            assert!(
                !dir.path()
                    .canonicalize()
                    .expect("canon")
                    .join("ran")
                    .exists()
            );
            git_ok(
                &primary,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-B",
                    "topic",
                    worktree.to_str().expect("utf8"),
                ],
            );
        }
    }

    #[tokio::test]
    async fn verify_rejects_a_folder_inside_another_working_tree_and_a_wrong_branch() {
        let (_dir, primary, worktree) = repo_with_worktree();
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        assert!(
            verify_worktree(&git, &worktree, "topic", &cancel)
                .await
                .is_ok()
        );
        let wrong = verify_worktree(&git, &worktree, "other", &cancel).await;
        assert!(wrong.is_err());
        let sub = primary.join("sub");
        std::fs::create_dir_all(&sub).expect("dir");
        assert!(verify_worktree(&git, &sub, "main", &cancel).await.is_err());
        assert!(
            verify_worktree(&git, &primary.join("missing"), "main", &cancel)
                .await
                .is_err()
        );
    }
}
