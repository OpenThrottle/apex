//! A repository's own worktree layout (OT plan a2a61f62, decisions 14 and 15): the commands in
//! `<primary checkout>/.openthrottle/worktree.json` that make and remove a worktree in place of
//! `git worktree add` and `git worktree remove`; and the `setup` and `teardown` command lists that
//! make a worktree usable and clean up after it.
//!
//! This runs shell text that came out of a repository, so it is strict:
//!
//! - A command runs only when the caller hands in the hash of an approval for exactly that text
//!   ([`decide`]). The file is re-read and re-hashed at the moment of use, and the text that runs
//!   is the text just read, never one stored earlier. This module knows nothing of where
//!   approvals live; the caller reads them from the store.
//!   A list is approved as a whole, by [`list_hash`] ([`decide_list`]).
//! - `create` and `remove` are read from the repository's primary checkout (no worktree exists when
//!   `create` runs); `setup` and `teardown` from the worktree's own checkout, so they match the
//!   scripts beside them. Either way the file is bounded to [`MAX_CONFIG_BYTES`], and a symlink
//!   that leaves the checkout is refused ([`read_config`]).
//! - A command runs as `sh -c <command>` with stdin closed, in its own process group (killed whole
//!   on a timeout or a cancel), with the `OT_*` variables added to the environment the caller
//!   supplies ([`run_command`]). `create` and `remove` run in the primary checkout, the lists in
//!   the worktree ([`CommandRunner::run_list`]).

use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ot_platform::process::Tree;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::config_object::ConfigObject;
use crate::git::{Git, GitError};
use crate::loop_config::{FileList, block, list_hash};
use crate::worktree::remove_worktree;

/// The config file, relative to the repository's primary checkout.
pub const CONFIG_PATH: &str = ".openthrottle/worktree.json";
/// The most of the config file that is read; a bigger file is refused.
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
/// How long a command may run (decision 15), and each command of a list without a
/// `timeoutMinutes`.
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

/// Which command list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ListKind {
    Setup,
    Teardown,
}

impl ListKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Teardown => "teardown",
        }
    }
}

/// What the config file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeConfig {
    pub create: Option<String>,
    pub remove: Option<String>,
    /// `Ok(None)` when there is nothing to run; `Err` says why the block, or the whole file,
    /// could not be read, so that a caller never mistakes a broken `teardown` for none.
    pub setup: Result<Option<FileList>, String>,
    /// As `setup`.
    pub teardown: Result<Option<FileList>, String>,
    /// What was wrong with the file or one of its values; the command concerned is absent.
    pub warnings: Vec<String>,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            create: None,
            remove: None,
            setup: Ok(None),
            teardown: Ok(None),
            warnings: Vec::new(),
        }
    }
}

impl WorktreeConfig {
    #[must_use]
    pub fn command(&self, kind: CommandKind) -> Option<&str> {
        match kind {
            CommandKind::Create => self.create.as_deref(),
            CommandKind::Remove => self.remove.as_deref(),
        }
    }

    /// A config for a file that could not be read at all.
    fn unreadable(why: String) -> Self {
        Self {
            setup: Err(why.clone()),
            teardown: Err(why.clone()),
            warnings: vec![why],
            ..Self::default()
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

/// Read `<checkout>/.openthrottle/worktree.json` now. A missing file is an empty config without a
/// warning; anything else wrong is a warning and an empty config with both lists `Err` (or, for
/// one bad value or block, only that one affected). A list without commands is `Ok(None)`. Unknown
/// keys are ignored.
#[must_use]
pub fn read_config(checkout: &Path) -> WorktreeConfig {
    let path = checkout.join(CONFIG_PATH);
    // Resolve every link first: the file must really live inside the checkout.
    let Ok(resolved) = ot_platform::files::canonicalize(&path) else {
        return WorktreeConfig::default();
    };
    let root = match ot_platform::files::canonicalize(checkout) {
        Ok(root) => root,
        Err(err) => {
            return WorktreeConfig::unreadable(format!(
                "{CONFIG_PATH}: the checkout cannot be read: {err}"
            ));
        }
    };
    if !resolved.starts_with(&root) {
        return WorktreeConfig::unreadable(format!(
            "{CONFIG_PATH} points outside the repository's checkout and was ignored"
        ));
    }
    let text = match read_text(&resolved) {
        Ok(text) => text,
        Err(why) => return WorktreeConfig::unreadable(format!("{CONFIG_PATH}: {why}")),
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => {
            return WorktreeConfig::unreadable(format!("{CONFIG_PATH} is not valid JSON: {err}"));
        }
    };
    let Some(object) = ConfigObject::new(&value, "") else {
        return WorktreeConfig::unreadable(format!("{CONFIG_PATH} must be a JSON object"));
    };
    let mut config = WorktreeConfig::default();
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
    for kind in [ListKind::Setup, ListKind::Teardown] {
        let name = kind.as_str();
        let list = block(CONFIG_PATH, &object, name)
            .map(|list| list.filter(|list| !list.commands.is_empty()));
        if let Err(why) = &list {
            config.warnings.push(why.clone());
        }
        match kind {
            ListKind::Setup => config.setup = list,
            ListKind::Teardown => config.teardown = list,
        }
    }
    config
}

/// The text of the config file `<checkout>/<file>`, `None` when there is none. Every link is
/// resolved first: the file must really live inside the checkout, and is read bounded to
/// [`MAX_CONFIG_BYTES`]. An error names `file`.
pub(crate) fn read_checkout_file(checkout: &Path, file: &str) -> Result<Option<String>, String> {
    let read = || {
        let Some(path) = resolve_in_checkout(checkout, file)? else {
            return Ok(None);
        };
        read_text(&path).map(Some)
    };
    read().map_err(|why: String| format!("{file} {why}"))
}

fn read_text(path: &Path) -> Result<String, String> {
    let (file, _) = open_bounded(path, MAX_CONFIG_BYTES)?;
    String::from_utf8(read_open(file, MAX_CONFIG_BYTES)?).map_err(|_| "is not UTF-8".to_owned())
}

/// Where `<checkout>/<file>` really is once every link is resolved, `None` when there is no such
/// file. One outside the checkout is an error, which reads on from the file's name.
pub(crate) fn resolve_in_checkout(checkout: &Path, file: &str) -> Result<Option<PathBuf>, String> {
    let Ok(resolved) = ot_platform::files::canonicalize(checkout.join(file)) else {
        return Ok(None);
    };
    let root = ot_platform::files::canonicalize(checkout)
        .map_err(|err| format!("cannot be read: {err}"))?;
    if !resolved.starts_with(&root) {
        return Err("points outside the repository's checkout".to_owned());
    }
    Ok(Some(resolved))
}

/// Open the regular file `path`, which must have at most `max` bytes. Errors as
/// [`resolve_in_checkout`]'s.
pub(crate) fn open_bounded(path: &Path, max: u64) -> Result<(File, Metadata), String> {
    // Before opening it: opening a pipe would wait for a writer.
    let metadata = std::fs::metadata(path).map_err(|err| format!("cannot be read: {err}"))?;
    if !metadata.is_file() {
        return Err("is not a regular file".to_owned());
    }
    if metadata.len() > max {
        return Err(format!("is larger than {max} bytes"));
    }
    let file = File::open(path).map_err(|err| format!("cannot be read: {err}"))?;
    Ok((file, metadata))
}

/// The bytes of a file from [`open_bounded`], which may have grown since.
pub(crate) fn read_open(file: File, max: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("cannot be read: {err}"))?;
    if bytes.len() as u64 > max {
        return Err(format!("is larger than {max} bytes"));
    }
    Ok(bytes)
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

/// What to do about one command list of a worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListDecision {
    /// The file has no such list: nothing to run.
    Absent,
    /// The file or the block could not be read; nothing may run.
    Malformed { why: String },
    /// The file has one that no approval covers.
    Unapproved { hash: String },
    /// An approval covers exactly these commands, which may run, each for at most `timeout`.
    Approved {
        commands: Vec<String>,
        timeout: Duration,
    },
}

/// [`decide`] for a list: [`ListDecision::Approved`] only when the [`list_hash`] of the commands
/// in `config` equals `approved_hash`. The timeout is not part of the hash.
#[must_use]
pub fn decide_list(
    config: &WorktreeConfig,
    kind: ListKind,
    approved_hash: Option<&str>,
) -> ListDecision {
    let list = match kind {
        ListKind::Setup => &config.setup,
        ListKind::Teardown => &config.teardown,
    };
    let list = match list {
        Ok(Some(list)) => list,
        Ok(None) => return ListDecision::Absent,
        Err(why) => return ListDecision::Malformed { why: why.clone() },
    };
    let hash = list_hash(&list.commands);
    match approved_hash {
        Some(approved) if approved == hash => ListDecision::Approved {
            commands: list.commands.clone(),
            timeout: list.timeout_minutes.map_or(COMMAND_TIMEOUT, |minutes| {
                Duration::from_secs(u64::from(minutes) * 60)
            }),
        },
        _ => ListDecision::Unapproved { hash },
    }
}

/// What a command is told about: the four `OT_*` variables.
#[derive(Clone, Copy, Debug)]
pub struct CommandContext<'a> {
    /// `OT_REPO_PATH`: the primary checkout.
    pub repo: &'a Path,
    /// `OT_WORKTREE_PATH`.
    pub worktree: &'a Path,
    /// `OT_BRANCH`.
    pub branch: &'a str,
    /// `OT_BASE_REF`; empty at removal and for command lists.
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

/// The command of a list that did not succeed; the ones after it were not run.
#[derive(Debug, thiserror::Error)]
#[error("`{command}` failed: {error}")]
pub struct ListError {
    pub command: String,
    pub error: CommandError,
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

/// Run `command` with `sh -c` (on Windows Git's `sh`: [`ot_platform::shell`]), working directory
/// `cwd`, stdin closed, `base_env` plus the `OT_*` variables as the environment, in a process tree
/// of its own that is killed whole when `timeout` passes or `cancel` fires. Returns its combined
/// output (the last [`OUTPUT_TAIL_BYTES`]) on a zero exit.
///
/// `command` must be text the caller has just read from the config and checked with [`decide`] or
/// [`decide_list`].
pub async fn run_command(
    command: &str,
    cwd: &Path,
    ctx: CommandContext<'_>,
    base_env: &[(OsString, OsString)],
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<String, CommandError> {
    let path = std::env::var_os("PATH");
    let shell = if cfg!(windows) {
        ot_platform::shell::sh(path.as_deref()).map_err(CommandError::Spawn)?
    } else {
        "sh".into()
    };
    let mut process = Command::new(shell);
    process.arg("-c");
    ot_platform::shell::script_arg(process.as_std_mut(), command);
    process
        .current_dir(cwd)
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
    Tree::prepare(process.as_std_mut());
    let mut child = process.spawn().map_err(CommandError::Spawn)?;
    let tree = Tree::adopt(child.id()).map_err(CommandError::Spawn)?;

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
        tree.kill();
        let _ = child.kill().await;
    }
    // Ends what the command left behind where it could hold the worktree's files.
    tree.end_leftovers();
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
    let same = top.is_some_and(|top| {
        match (
            ot_platform::files::canonicalize(top),
            ot_platform::files::canonicalize(path),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
    });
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
    let Ok(listed) = crate::worktree::list_worktrees(git, primary, cancel).await else {
        return false;
    };
    let wanted = ot_platform::files::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    listed
        .into_iter()
        .any(|entry| ot_platform::files::canonicalize(&entry.path).unwrap_or(entry.path) == wanted)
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

    /// Run a command that [`decide`] approved, in the primary checkout.
    pub async fn run(
        &self,
        command: &str,
        ctx: CommandContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<String, CommandError> {
        run_command(command, ctx.repo, ctx, &self.base_env, self.timeout, cancel).await
    }

    /// Run a list that [`decide_list`] approved: its commands in order, in the worktree, each for
    /// at most `timeout` (the list's own, not the runner's), stopping at the first that fails.
    pub async fn run_list(
        &self,
        commands: &[String],
        timeout: Duration,
        ctx: CommandContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), ListError> {
        for command in commands {
            let result = if cancel.is_cancelled() {
                Err(CommandError::Cancelled)
            } else {
                run_command(command, ctx.worktree, ctx, &self.base_env, timeout, cancel).await
            };
            if let Err(error) = result {
                return Err(ListError {
                    command: command.clone(),
                    error,
                });
            }
        }
        Ok(())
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

/// Run the `teardown` list of the worktree's own `.openthrottle/worktree.json`, which every
/// removal does first (before [`remove_with_custom`]). `approved_teardown_hash` is the hash of
/// the repository's approval for the list, if any.
///
/// `Ok(true)` when commands ran, so the caller should check again that the worktree may go: they
/// may take minutes. `Ok(false)` when there was nothing to run, which includes a worktree whose
/// folder is gone. An error says why the worktree should be kept: the list is not approved, the
/// file cannot be read, or a command failed or timed out.
pub async fn tear_down(
    runner: &CommandRunner,
    target: RemoveTarget<'_>,
    approved_teardown_hash: Option<&str>,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    let worktree = Path::new(target.path);
    if !worktree.is_dir() {
        return Ok(false);
    }
    let config = read_config(worktree);
    match decide_list(&config, ListKind::Teardown, approved_teardown_hash) {
        ListDecision::Absent => Ok(false),
        ListDecision::Malformed { why } => Err(GitError::Failed(format!(
            "the repository's worktree teardown cannot be read: {why}"
        ))),
        ListDecision::Unapproved { .. } => Err(GitError::Failed(format!(
            "{CONFIG_PATH} has a teardown list that is not approved; approve it in the repository's worktree settings"
        ))),
        ListDecision::Approved { commands, timeout } => {
            let ctx = CommandContext {
                repo: target.primary,
                worktree,
                branch: target.branch,
                base_ref: "",
            };
            match runner.run_list(&commands, timeout, ctx, cancel).await {
                Ok(()) => Ok(true),
                Err(err) if matches!(err.error, CommandError::Cancelled) => {
                    Err(GitError::Cancelled)
                }
                Err(err) => Err(GitError::Failed(format!(
                    "the repository's worktree teardown failed: {err}"
                ))),
            }
        }
    }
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

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn setup_and_teardown_are_read_beside_create_and_remove() {
        let dir = tempfile::tempdir().expect("dir");
        config_in(
            dir.path(),
            r#"{"create": "make-it",
                "setup": {"commands": ["a", " ", "b"], "timeoutMinutes": 5},
                "teardown": {"commands": ["c"]}}"#,
        );
        let config = read_config(dir.path());
        assert_eq!(config.create.as_deref(), Some("make-it"));
        assert_eq!(
            config.setup,
            Ok(Some(FileList {
                commands: strings(&["a", "b"]),
                timeout_minutes: Some(5)
            }))
        );
        assert_eq!(
            config.teardown,
            Ok(Some(FileList {
                commands: strings(&["c"]),
                timeout_minutes: None
            }))
        );
        assert!(config.warnings.is_empty());
    }

    #[test]
    fn an_absent_or_empty_block_has_nothing_to_run() {
        let dir = tempfile::tempdir().expect("dir");
        for text in [
            r#"{"create": "x"}"#,
            r#"{"setup": null, "teardown": {}}"#,
            r#"{"setup": {"commands": []}, "teardown": {"timeoutMinutes": 3}}"#,
        ] {
            config_in(dir.path(), text);
            let config = read_config(dir.path());
            for kind in [ListKind::Setup, ListKind::Teardown] {
                assert_eq!(
                    decide_list(&config, kind, None),
                    ListDecision::Absent,
                    "{text}"
                );
            }
            assert!(config.warnings.is_empty(), "{text}");
        }
    }

    #[test]
    fn a_malformed_block_says_why_and_takes_nothing_else_with_it() {
        let dir = tempfile::tempdir().expect("dir");
        config_in(
            dir.path(),
            r#"{"remove": "rm-it", "setup": {"commands": "make"}, "teardown": {"commands": ["c"]}}"#,
        );
        let config = read_config(dir.path());
        let why = format!("{CONFIG_PATH}: \"setup.commands\" must be an array of strings");
        assert_eq!(config.setup, Err(why.clone()));
        assert_eq!(config.warnings, vec![why.clone()]);
        assert_eq!(
            decide_list(&config, ListKind::Setup, None),
            ListDecision::Malformed { why }
        );
        assert_eq!(config.remove.as_deref(), Some("rm-it"));
        assert!(matches!(config.teardown, Ok(Some(_))));
    }

    #[test]
    fn an_unreadable_file_is_not_mistaken_for_one_without_lists() {
        let dir = tempfile::tempdir().expect("dir");
        config_in(dir.path(), "{not json");
        let config = read_config(dir.path());
        assert!(config.setup.is_err() && config.teardown.is_err());
        assert_eq!(config.warnings.len(), 1);
    }

    #[test]
    fn only_the_exact_approved_list_is_approved_whatever_its_timeout() {
        let commands = strings(&["a", "b"]);
        let config = |timeout_minutes| WorktreeConfig {
            setup: Ok(Some(FileList {
                commands: strings(&["a", "b"]),
                timeout_minutes,
            })),
            ..WorktreeConfig::default()
        };
        let hash = list_hash(&commands);
        for (minutes, timeout) in [(None, COMMAND_TIMEOUT), (Some(2), Duration::from_secs(120))] {
            assert_eq!(
                decide_list(&config(minutes), ListKind::Setup, Some(&hash)),
                ListDecision::Approved {
                    commands: commands.clone(),
                    timeout
                }
            );
        }
        for other in [Some(list_hash(&strings(&["a"])).as_str()), None] {
            assert_eq!(
                decide_list(&config(None), ListKind::Setup, other),
                ListDecision::Unapproved { hash: hash.clone() }
            );
        }
    }

    #[tokio::test]
    async fn a_list_runs_in_order_in_the_worktree_with_the_env() {
        let repo = tempfile::tempdir().expect("repo");
        let worktree = tempfile::tempdir().expect("worktree");
        let commands = strings(&[
            r#"touch here; cat"#,
            r#"echo "$OT_REPO_PATH|$OT_WORKTREE_PATH|$OT_BRANCH" >> log"#,
        ]);
        runner()
            .run_list(
                &commands,
                Duration::from_secs(20),
                context(repo.path(), worktree.path()),
                &CancellationToken::new(),
            )
            .await
            .expect("runs");
        let log = std::fs::read_to_string(worktree.path().join("log")).expect("log");
        assert_eq!(
            slashes(&log),
            slashes(&format!(
                "{}|{}|b\n",
                repo.path().display(),
                worktree.path().display()
            ))
        );
        assert!(worktree.path().join("here").exists());
    }

    #[tokio::test]
    async fn a_list_stops_at_the_first_failure() {
        let dir = tempfile::tempdir().expect("dir");
        let commands = strings(&["touch first", "echo nope >&2; exit 3", "touch third"]);
        let err = runner()
            .run_list(
                &commands,
                Duration::from_secs(20),
                context(dir.path(), dir.path()),
                &CancellationToken::new(),
            )
            .await
            .expect_err("fails");
        assert_eq!(err.command, commands[1]);
        assert!(matches!(err.error, CommandError::Failed { .. }), "{err}");
        assert!(err.to_string().contains("nope"), "{err}");
        assert!(dir.path().join("first").exists());
        assert!(!dir.path().join("third").exists());
    }

    #[tokio::test]
    async fn each_command_of_a_list_gets_the_lists_timeout() {
        let dir = tempfile::tempdir().expect("dir");
        let commands = strings(&["sleep 60", "touch second"]);
        let err = runner()
            .run_list(
                &commands,
                Duration::from_millis(300),
                context(dir.path(), dir.path()),
                &CancellationToken::new(),
            )
            .await
            .expect_err("times out");
        assert!(matches!(err.error, CommandError::TimedOut { .. }), "{err}");
        assert!(!dir.path().join("second").exists());
    }

    #[tokio::test]
    async fn a_cancelled_list_runs_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = runner()
            .run_list(
                &strings(&["touch ran"]),
                Duration::from_secs(20),
                context(dir.path(), dir.path()),
                &cancel,
            )
            .await
            .expect_err("cancelled");
        assert!(matches!(err.error, CommandError::Cancelled));
        assert!(!dir.path().join("ran").exists());
    }

    /// A shell on Windows may write a path of its environment with either separator.
    fn slashes(text: &str) -> String {
        if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text.to_owned()
        }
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
        let repo = ot_platform::files::canonicalize(dir.path()).expect("canon");
        let extra = vec![(OsString::from("OT_TEST_EXTRA"), OsString::from("kept"))];
        let out = run_command(
            r#"pwd; echo "$OT_REPO_PATH|$OT_WORKTREE_PATH|$OT_BRANCH|$OT_BASE_REF|$OT_TEST_EXTRA"; cat; echo err >&2"#,
            &repo,
            context(&repo, Path::new("/wt")),
            &extra,
            Duration::from_secs(20),
            &CancellationToken::new(),
        )
        .await
        .expect("runs");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            ot_platform::files::canonicalize(Path::new(lines[0])).expect("canon"),
            repo
        );
        assert_eq!(
            slashes(lines[1]),
            slashes(&format!("{}|/wt|b|main|kept", repo.display())),
            "{out}"
        );
        assert!(lines.contains(&"err"), "{out}");
    }

    #[tokio::test]
    async fn a_failure_carries_the_status_and_the_tail_of_a_bounded_output() {
        let dir = tempfile::tempdir().expect("dir");
        let err = run_command(
            r#"i=0; while [ $i -lt 20000 ]; do echo "line-$i-padding-padding"; i=$((i+1)); done; echo last-line; exit 7"#,
            dir.path(),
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
            dir.path(),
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
            dir.path(),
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
        let base = ot_platform::files::canonicalize(dir.path()).expect("canon");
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
        let base = ot_platform::files::canonicalize(dir.path()).expect("canon");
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
                !ot_platform::files::canonicalize(dir.path())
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
