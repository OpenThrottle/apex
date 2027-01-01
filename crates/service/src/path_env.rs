//! The PATH `otd` runs with (plan 9120e913).
//!
//! launchd starts the bundled daemon with the plist's bare PATH, so `claude`, `codex`, `node` and
//! the rest of what the user's shell finds are invisible to it and to every agent it starts. With
//! `--resolve-path`, `otd` asks the user's login shell for its PATH before the runtime exists:
//! `$SHELL -l -i -c` (`-l` for `~/.zprofile`, `-i` for `~/.zshrc`), stdin on `/dev/null`, a 10 s
//! budget, in its own process group that is killed whole. Only PATH is taken. With `$SHELL` unset
//! the passwd entry's shell is asked; a shell that fails under `-i` is asked again without it.
//!
//! The same `-c` command also asks, with builtins only, whether `ot` or `ot-mcp` is an alias or
//! function in that shell ([`parse_shadows`]), between a second pair of sentinels after the PATH. The
//! finding never fails the PATH answer, and the rc file that defines it is looked for after the
//! shell has answered ([`find_definition`]). bash only knows aliases in an interactive shell, so the
//! `-l -c` retry may miss one.
//!
//! A lookup that still falls back is retried in the background with a longer budget
//! ([`BACKGROUND_TIMEOUT`]); its answer is adopted live ([`PathState::reresolve`]), into
//! [`ot_agents::search_path`] rather than the process environment, which cannot change safely
//! once the runtime's threads exist.
//!
//! The result, in order: `extra_path` (the user's own additions), then the shell's PATH, else the
//! last PATH the shell answered with (kept in the data folder), else [`STATIC_PATH`], then the
//! [`ot_api::WELL_KNOWN_DIRS`] agent CLIs install into; duplicates removed. [`resolve`] is the whole decision; the parsing and merging are plain functions.

use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ot_api::{PathInfo, PathSource, STATIC_PATH, ShadowKind, ShellFailure, ShellShadow};
use ot_platform::files::OwnerOnly as _;
use ot_platform::process::OwnGroup as _;
use serde::{Deserialize, Serialize};

/// How long the login shell gets to answer at start. A shell with nvm, pyenv and a prompt theme
/// takes 4 s warm; a cold first login is slower.
pub const SHELL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long it gets in a background retry, when nothing is waiting on it.
pub const BACKGROUND_TIMEOUT: Duration = Duration::from_secs(30);
/// When the background retries run, after start, while the PATH is still a fallback.
pub const RETRY_AFTER: [Duration; 4] = [
    Duration::from_secs(0),
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
];
/// The saved `extra_path`, in the data folder.
pub const EXTRA_FILE: &str = "extra-path.json";
/// The last PATH the login shell answered with, in the data folder.
pub const LAST_GOOD_FILE: &str = "last-good-path";

const BEGIN: &str = "__OT_PATH_BEGIN__";
const END: &str = "__OT_PATH_END__";
/// The second answer, after the PATH: what the shell makes of `ot` and `ot-mcp`.
const SHADOW_BEGIN: &str = "__OT_SHADOW_BEGIN__";
const SHADOW_END: &str = "__OT_SHADOW_END__";
/// The names checked for an alias or function: the programs `ot cli install` links.
pub const SHADOW_NAMES: [&str; 2] = ["ot", "ot-mcp"];

/// The shells we know how to ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Zsh,
    Bash,
    Fish,
}

impl Shell {
    /// The shell `path` names (by file name), if it is one we support.
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        match ot_platform::program::name_of(path)? {
            "zsh" => Some(Self::Zsh),
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    /// The `-c` command: prints PATH between the sentinels, then, between a second pair, one
    /// `name: kind` or `name=kind` line per [`SHADOW_NAMES`] entry (see [`parse_shadows`]). Fish's
    /// PATH is a list, so it joins it.
    ///
    /// The second part uses builtins only (`whence -w`, `type -t`), so it starts no process, and
    /// it runs after the PATH is printed, so a shell that dies there still answered. The last
    /// command is a `printf`, so the shell exits 0 whatever the lookups returned.
    #[must_use]
    pub fn command(self) -> String {
        match self {
            Self::Zsh => format!(
                "printf '{BEGIN}%s{END}' \"$PATH\"; printf '{SHADOW_BEGIN}\\n'; \
                 builtin whence -w ot ot-mcp; printf '{SHADOW_END}'"
            ),
            Self::Bash => format!(
                "printf '{BEGIN}%s{END}' \"$PATH\"; printf '{SHADOW_BEGIN}\\n'; \
                 for n in ot ot-mcp; do printf '%s=' \"$n\"; builtin type -t \"$n\" || echo; done; \
                 printf '{SHADOW_END}'"
            ),
            Self::Fish => format!(
                "printf '{BEGIN}%s{END}' (string join : $PATH); printf '{SHADOW_BEGIN}\\n'; \
                 for n in ot ot-mcp; printf '%s=' $n; \
                 if functions -q $n; echo function; else; type -t $n; or echo; end; end; \
                 printf '{SHADOW_END}'"
            ),
        }
    }
}

/// Why the shell gave no PATH.
#[derive(Debug, thiserror::Error)]
pub enum ShellError {
    #[error("{0:?} is not a supported shell (zsh, bash and fish are)")]
    Unsupported(String),
    #[error("could not start {shell}: {source}")]
    Spawn {
        shell: String,
        source: std::io::Error,
    },
    #[error("{0} did not answer within {1:?}")]
    TimedOut(String, Duration),
    #[error("{0} exited with {1}")]
    Failed(String, std::process::ExitStatus),
    #[error("{0} printed no PATH")]
    NoPath(String),
    #[error("no login shell: SHELL is unset and the passwd entry names none")]
    NoShell,
}

impl ShellError {
    /// What kind of failure it is, for `system.info`.
    #[must_use]
    pub const fn failure(&self) -> ShellFailure {
        match self {
            Self::Unsupported(_) => ShellFailure::Unsupported,
            Self::Spawn { .. } => ShellFailure::Spawn,
            Self::TimedOut(..) => ShellFailure::TimedOut,
            Self::Failed(..) => ShellFailure::Failed,
            Self::NoPath(_) => ShellFailure::NoPath,
            Self::NoShell => ShellFailure::NoShell,
        }
    }
}

/// The text between the last pair of sentinels, so rc-file chatter before, between or after (even
/// one that prints a sentinel itself) cannot be taken for the answer.
#[must_use]
pub fn parse_output(stdout: &str) -> Option<&str> {
    let end = stdout.rfind(END)?;
    let begin = stdout[..end].rfind(BEGIN)?;
    let value = &stdout[begin + BEGIN.len()..end];
    (!value.is_empty()).then_some(value)
}

/// The shell definitions that hide `ot` or `ot-mcp`, from the text between the last pair of shadow
/// sentinels: zsh prints `ot: alias`, `ot: function`, `ot: command` or `ot: none`; bash and fish
/// print `ot=alias`, `ot=function`, `ot=file` or `ot=`. Anything else, a missing pair of
/// sentinels included, is taken as "no finding": the shadow check never fails the PATH answer.
///
/// bash expands aliases only in an interactive shell, so the `-l -c` retry (no `-i`) may miss one.
#[must_use]
pub fn parse_shadows(stdout: &str) -> Vec<ShellShadow> {
    let Some(end) = stdout.rfind(SHADOW_END) else {
        return Vec::new();
    };
    let Some(begin) = stdout[..end].rfind(SHADOW_BEGIN) else {
        return Vec::new();
    };
    let mut found: Vec<ShellShadow> = Vec::new();
    for line in stdout[begin + SHADOW_BEGIN.len()..end].lines() {
        let Some((name, kind)) = line.split_once([':', '=']) else {
            continue;
        };
        let (name, kind) = (name.trim(), kind.trim());
        let kind = match kind {
            "alias" => ShadowKind::Alias,
            "function" => ShadowKind::Function,
            _ => continue,
        };
        if SHADOW_NAMES.contains(&name) && !found.iter().any(|shadow| shadow.name == name) {
            found.push(ShellShadow {
                name: name.to_owned(),
                kind,
                file: None,
            });
        }
    }
    found
}

/// Whether `line` of an rc file defines `name` as `kind`: `alias ot=…` (fish: `alias ot …`) or
/// `function ot`, `ot() {`. Comments and anything indented under another construct are not
/// understood; this only points at a file to look in.
fn defines(line: &str, name: &str, kind: ShadowKind) -> bool {
    let line = line.trim_start();
    let named = |rest: &str, ends: &[char]| {
        rest.strip_prefix(name)
            .is_some_and(|after| after.is_empty() || after.starts_with(ends))
    };
    match kind {
        ShadowKind::Alias => {
            let Some(mut rest) = line.strip_prefix("alias ") else {
                return false;
            };
            // `alias -g ot=…`: skip the options.
            while let Some(after) = rest.trim_start().strip_prefix('-') {
                rest = after.split_once(char::is_whitespace).map_or("", |(_, r)| r);
            }
            named(rest.trim_start(), &['=', ' ', '\t'])
        }
        ShadowKind::Function => {
            if let Some(rest) = line.strip_prefix("function ") {
                return named(rest.trim_start(), &[' ', '\t', '(', '{', ';']);
            }
            line.strip_prefix(name)
                .is_some_and(|after| after.trim_start().starts_with("()"))
        }
    }
}

/// The rc files a `shell` reads, relative to `$HOME`, most likely first.
#[must_use]
pub fn rc_files(shell: Shell) -> &'static [&'static str] {
    match shell {
        Shell::Zsh => &[".zshrc", ".zprofile", ".zshenv", ".zlogin"],
        Shell::Bash => &[
            ".bashrc",
            ".bash_profile",
            ".bash_aliases",
            ".profile",
            ".bash_login",
        ],
        Shell::Fish => &[".config/fish/config.fish"],
    }
}

/// The first of the usual rc files under `home` that defines `shadow`, or for fish a
/// `functions/<name>.fish` file. A cheap read of a few small files; it does not follow `source`.
#[must_use]
pub fn find_definition(shell: Shell, home: &Path, shadow: &ShellShadow) -> Option<PathBuf> {
    if shell == Shell::Fish && shadow.kind == ShadowKind::Function {
        let file = home
            .join(".config/fish/functions")
            .join(format!("{}.fish", shadow.name));
        if file.is_file() {
            return Some(file);
        }
    }
    rc_files(shell)
        .iter()
        .map(|file| home.join(file))
        .find(|file| {
            std::fs::read_to_string(file).is_ok_and(|text| {
                text.lines()
                    .any(|line| defines(line, &shadow.name, shadow.kind))
            })
        })
}

/// What separates the entries of a PATH.
const SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// Join `parts` (each a PATH) into one: absolute entries only, first occurrence
/// wins.
#[must_use]
pub fn merge<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for entry in parts.into_iter().flat_map(|part| part.split(SEPARATOR)) {
        if Path::new(entry).is_absolute() && !seen.contains(&entry) {
            seen.push(entry);
        }
    }
    seen.join(SEPARATOR.encode_utf8(&mut [0; 4]))
}

/// `path` followed by the [`ot_api::WELL_KNOWN_DIRS`] it lacks, `~/` expanded from `home`.
#[must_use]
pub fn with_well_known(path: &str, home: Option<&Path>) -> String {
    let dirs: Vec<String> = ot_api::well_known_dirs(home)
        .iter()
        .filter_map(|dir| dir.to_str().map(str::to_owned))
        .collect();
    merge(std::iter::once(path).chain(dirs.iter().map(String::as_str)))
}

/// The user's home folder.
#[must_use]
pub fn home() -> Option<PathBuf> {
    ot_platform::home_dir()
}

/// The shell to ask: `env_shell` (`$SHELL`) when it is set, else the user's login shell from the
/// passwd entry (launchd does not always pass `SHELL`).
#[must_use]
pub fn login_shell(env_shell: Option<&OsStr>) -> Option<PathBuf> {
    env_shell
        .filter(|shell| !shell.is_empty())
        .map(PathBuf::from)
        .or_else(passwd_shell)
}

/// The current user's shell in the passwd entry.
#[must_use]
pub fn passwd_shell() -> Option<PathBuf> {
    let shell = crate::account::current()?.shell;
    (!shell.as_os_str().is_empty()).then_some(shell)
}

/// What the login shell printed.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub path: String,
    /// The aliases and functions hiding `ot` and `ot-mcp`; empty when none, or not said.
    pub shadowed: Vec<ShellShadow>,
}

/// What one login-shell lookup found, and how long it took.
#[derive(Debug)]
pub struct Lookup {
    /// The answer, or why there was no PATH (the last attempt's error).
    pub result: Result<Answer, ShellError>,
    /// Both attempts together.
    pub took: Duration,
}

/// Ask `shell` for its PATH within `timeout`: with `-l -i -c`, then, when that fails other than by
/// timing out, with `-l -c` in the time left (rc files can break or exit non-zero under `-i`
/// with no terminal). Every attempt is logged with its duration.
#[must_use]
pub fn lookup(shell: &Path, timeout: Duration) -> Lookup {
    let started = Instant::now();
    let mut result = attempt(shell, true, timeout);
    let retry = matches!(result, Err(ShellError::Failed(..) | ShellError::NoPath(_)));
    let left = timeout.saturating_sub(started.elapsed());
    if retry && !left.is_zero() {
        result = attempt(shell, false, left);
    }
    Lookup {
        result,
        took: started.elapsed(),
    }
}

/// One [`ask_shell`], logged.
fn attempt(shell: &Path, interactive: bool, timeout: Duration) -> Result<Answer, ShellError> {
    let started = Instant::now();
    let result = ask_shell(shell, interactive, timeout);
    let took_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let flags = if interactive { "-l -i -c" } else { "-l -c" };
    match &result {
        Ok(_) => {
            tracing::info!(shell = %shell.display(), flags, took_ms, "the login shell answered")
        }
        Err(err) => {
            tracing::warn!(shell = %shell.display(), flags, took_ms, %err, "the login shell gave no PATH")
        }
    }
    result
}

/// Ask `shell` for its PATH, at most `timeout`: as a login shell, interactive when `interactive`.
///
/// # Errors
///
/// Returns why the shell gave none (see [`ShellError`]).
pub fn ask_shell(shell: &Path, interactive: bool, timeout: Duration) -> Result<Answer, ShellError> {
    let name = shell.display().to_string();
    let kind = Shell::of(shell).ok_or_else(|| ShellError::Unsupported(name.clone()))?;
    let flags: &[&str] = if interactive {
        &["-l", "-i", "-c"]
    } else {
        &["-l", "-c"]
    };
    let mut child = Command::new(shell)
        .args(flags)
        .arg(kind.command())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Its own group, so everything it starts (a tmux auto-attach in `.zshrc`) goes with it.
        .own_group()
        .spawn()
        .map_err(|source| ShellError::Spawn {
            shell: name.clone(),
            source,
        })?;
    let pgid = child.id();
    let mut stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(out) = stdout.as_mut() {
            let _ = out.read_to_end(&mut text);
        }
        let _ = tx.send(text);
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => break None,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break None,
        }
    };
    // Whatever the outcome, nothing the shell started stays behind (this also closes the pipe a
    // daemonized grandchild would hold open).
    ot_platform::process::group::kill(pgid);
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ShellError::TimedOut(name, timeout));
    };
    if !status.success() {
        return Err(ShellError::Failed(name, status));
    }
    let text = rx
        .recv_timeout(Duration::from_secs(1))
        .map_err(|_| ShellError::NoPath(name.clone()))?;
    let text = String::from_utf8_lossy(&text);
    let path = merge(parse_output(&text));
    if path.is_empty() {
        return Err(ShellError::NoPath(name));
    }
    Ok(Answer {
        path,
        shadowed: parse_shadows(&text),
    })
}

/// What [`resolve`] decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    /// The PATH to run with.
    pub path: String,
    /// The part `extra_path` goes in front of: the shell's, last good, static or inherited PATH.
    pub base: String,
    /// Where the part after `extra_path` came from.
    pub source: PathSource,
    /// Whether `extra_path` contributed an entry.
    pub extra_path_applied: bool,
    /// The shell that was asked; `None` when there was none to ask.
    pub shell: Option<PathBuf>,
    /// How long the shell lookup took; `None` when no shell was asked.
    pub took: Option<Duration>,
    /// Why the shell gave no PATH, when it did not.
    pub error: Option<String>,
    /// The kind of that failure.
    pub failure: Option<ShellFailure>,
    /// Aliases and functions in the shell that hide `ot` and `ot-mcp`. Only the login shell's
    /// answer carries any; a fallback PATH means unknown, so empty.
    pub shadowed: Vec<ShellShadow>,
    /// Whether the shell has yet to be asked ([`quick`]): this is the PATH to start with.
    pub pending: bool,
}

impl Resolution {
    /// Whether asking the same shell again may work: it was slow, failed or printed nothing, not
    /// missing or unsupported.
    #[must_use]
    pub fn retryable(&self) -> bool {
        matches!(
            self.failure,
            Some(ShellFailure::TimedOut | ShellFailure::Failed | ShellFailure::NoPath)
        )
    }

    /// What `system.info` and `path.get` report, with the saved `extra_path`.
    #[must_use]
    pub fn info(&self, extra_path: Vec<String>) -> PathInfo {
        PathInfo {
            effective: self.path.clone(),
            source: self.source,
            extra_path_applied: self.extra_path_applied,
            extra_path,
            shell: self.shell.as_ref().map(|shell| shell.display().to_string()),
            shell_ms: self
                .took
                .map(|took| u64::try_from(took.as_millis()).unwrap_or(u64::MAX)),
            shell_failure: self.failure,
            shell_error: self.error.clone(),
            retry_pending: false,
            shadowed: self.shadowed.clone(),
        }
    }
}

/// Decide the PATH: `extra_path`, then the shell's (saved as the last good one), else the last
/// good, else [`STATIC_PATH`], then the well-known install folders under `home`. `shell` is the
/// one to ask ([`login_shell`]); `data_dir` holds the saved files.
#[must_use]
pub fn resolve(
    shell: Option<&Path>,
    data_dir: &Path,
    home: Option<&Path>,
    timeout: Duration,
) -> Resolution {
    let extra = load_extra(data_dir);
    let (asked, took) = match shell {
        Some(shell) => {
            let found = lookup(shell, timeout);
            (found.result, Some(found.took))
        }
        None => (Err(ShellError::NoShell), None),
    };
    let error = asked.as_ref().err().map(ToString::to_string);
    let failure = asked.as_ref().err().map(ShellError::failure);
    let mut shadowed = Vec::new();
    let (base, source) = match asked {
        Ok(Answer {
            path,
            shadowed: found,
        }) => {
            shadowed = found;
            if let Err(err) = write_private(&data_dir.join(LAST_GOOD_FILE), path.as_bytes()) {
                tracing::warn!(%err, "cannot save the login shell's PATH");
            }
            (path, PathSource::LoginShell)
        }
        Err(err) => {
            tracing::warn!(%err, "cannot get PATH from the login shell");
            match load_last_good(data_dir) {
                Some(path) => (path, PathSource::LastGood),
                None => (STATIC_PATH.to_owned(), PathSource::Static),
            }
        }
    };
    let (path, extra_path_applied) = compose(&extra, &base, home);
    Resolution {
        path,
        base,
        source,
        extra_path_applied,
        shell: shell.map(Path::to_owned),
        took,
        error,
        failure,
        shadowed: locate(shell, home, shadowed),
        pending: false,
    }
}

/// The PATH to start with, without waiting for the shell: `otd` listens first and asks in the
/// background ([`PathState::reresolve`]), so a slow shell never delays the socket.
///
/// That is the PATH the shell answered with last time, marked [`Resolution::pending`]. When there
/// is none (the first start ever), or no shell that can be asked, this is [`resolve`] itself: a
/// first start waits for the shell once, because the process PATH (what `git` and the forge CLIs
/// are found on) is fixed when the runtime starts and the static one may lack them.
#[must_use]
pub fn quick(
    shell: Option<&Path>,
    data_dir: &Path,
    home: Option<&Path>,
    timeout: Duration,
) -> Resolution {
    let askable = shell.filter(|shell| Shell::of(shell).is_some());
    let (Some(shell), Some(base)) = (askable, load_last_good(data_dir)) else {
        return resolve(shell, data_dir, home, timeout);
    };
    let (path, extra_path_applied) = compose(&load_extra(data_dir), &base, home);
    Resolution {
        path,
        base,
        source: PathSource::LastGood,
        extra_path_applied,
        shell: Some(shell.to_owned()),
        took: None,
        error: None,
        failure: None,
        shadowed: Vec::new(),
        pending: true,
    }
}

/// [`resolve`] where the system itself keeps the user's PATH, which is Windows: that one, read
/// afresh so that a program installed since `otd` started is found, then the inherited one's.
#[must_use]
pub fn from_system(data_dir: &Path, home: Option<&Path>) -> Resolution {
    #[cfg(windows)]
    let kept = ot_platform::windows::environment::user_path();
    #[cfg(not(windows))]
    let kept: Option<std::ffi::OsString> = None;
    let kept = kept.map(|path| path.to_string_lossy().into_owned());
    let inherited = std::env::var("PATH").unwrap_or_default();
    let base = merge([kept.as_deref().unwrap_or_default(), &inherited]);
    let (path, extra_path_applied) = compose(&load_extra(data_dir), &base, home);
    Resolution {
        path,
        base,
        source: PathSource::System,
        extra_path_applied,
        shell: None,
        took: None,
        error: None,
        failure: None,
        shadowed: Vec::new(),
        pending: false,
    }
}

/// Fill in the rc file of each of `shadowed`, after the lookup, off the shell's clock.
fn locate(
    shell: Option<&Path>,
    home: Option<&Path>,
    mut shadowed: Vec<ShellShadow>,
) -> Vec<ShellShadow> {
    if let (Some(kind), Some(home)) = (shell.and_then(Shell::of), home) {
        for shadow in &mut shadowed {
            shadow.file =
                find_definition(kind, home, shadow).map(|file| file.display().to_string());
        }
    }
    shadowed
}

/// `extra` in front of `base`, then the well-known install folders: the PATH to run with, and
/// whether `extra` contributed an entry.
fn compose(extra: &[String], base: &str, home: Option<&Path>) -> (String, bool) {
    let extra = merge(extra.iter().map(String::as_str));
    (
        with_well_known(&merge([extra.as_str(), base]), home),
        !extra.is_empty(),
    )
}

/// The first executable file called `name` in the directories of `path`; `None` when there is none.
#[must_use]
pub fn find_program(name: &str, path: &str) -> Option<String> {
    ot_platform::program::find(Path::new(name), OsStr::new(path))
        .map(|found| found.display().to_string())
}

/// The last PATH the login shell answered with, if one was saved.
#[must_use]
pub fn load_last_good(data_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(data_dir.join(LAST_GOOD_FILE)).ok()?;
    let path = merge(text.trim().split('\n'));
    (!path.is_empty()).then_some(path)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ExtraFile {
    paths: Vec<String>,
}

/// The saved `extra_path`; empty when there is none or the file cannot be read.
#[must_use]
pub fn load_extra(data_dir: &Path) -> Vec<String> {
    let file = data_dir.join(EXTRA_FILE);
    match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice::<ExtraFile>(&bytes)
            .map(|saved| saved.paths)
            .unwrap_or_else(|err| {
                tracing::warn!(file = %file.display(), %err, "ignoring an unreadable extra path file");
                Vec::new()
            }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => {
            tracing::warn!(file = %file.display(), %err, "cannot read the extra path file");
            Vec::new()
        }
    }
}

/// Save `extra_path` atomically, readable by the owner only.
///
/// # Errors
///
/// Returns the I/O error.
pub fn save_extra(data_dir: &Path, paths: &[String]) -> std::io::Result<()> {
    let mut json = serde_json::to_vec_pretty(&ExtraFile {
        paths: paths.to_vec(),
    })
    .map_err(std::io::Error::other)?;
    json.push(b'\n');
    write_private(&data_dir.join(EXTRA_FILE), &json)
}

/// Write `bytes` to `path` through a temporary file and a rename, mode 0600.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut tmp: PathBuf = path.to_owned();
    tmp.set_extension("tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .owner_only()
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// The saved `extra_path` and how the PATH was resolved, behind `path.get` / `path.set`; and the
/// re-resolving that adopts a better PATH while `otd` runs.
#[derive(Debug)]
pub(crate) struct PathState {
    dir: PathBuf,
    home: Option<PathBuf>,
    /// Whether `otd` resolves PATH itself (`--resolve-path`); an inherited PATH is left alone.
    resolves: bool,
    resolution: std::sync::Mutex<Resolution>,
    extra: std::sync::Mutex<Vec<String>>,
    /// Whether the background retry is still asking the shell.
    retrying: std::sync::atomic::AtomicBool,
}

impl PathState {
    /// `resolution` is `None` when `otd` did not resolve PATH: the inherited one is reported.
    pub(crate) fn load(dir: &Path, resolution: Option<Resolution>) -> Self {
        let resolves = resolution.is_some();
        let inherited = std::env::var("PATH").unwrap_or_default();
        let resolution = resolution.unwrap_or_else(|| Resolution {
            base: inherited.clone(),
            path: inherited,
            source: PathSource::Inherited,
            extra_path_applied: false,
            shell: None,
            took: None,
            error: None,
            failure: None,
            shadowed: Vec::new(),
            pending: false,
        });
        Self {
            dir: dir.to_owned(),
            home: home(),
            resolves,
            resolution: std::sync::Mutex::new(resolution),
            extra: std::sync::Mutex::new(load_extra(dir)),
            retrying: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Hold the agents' search path back ([`ot_agents::search_path::hold`]) while the shell has
    /// yet to be asked; the first [`reresolve`](Self::reresolve) lets go of it. Only the code
    /// that spawns that ask takes the hold, so building a `PathState` has no process-wide effect.
    pub(crate) fn hold_until_asked(&self) {
        if self.pending() {
            ot_agents::search_path::hold();
        }
    }

    /// Mark the background retry as running or finished.
    pub(crate) fn set_retrying(&self, retrying: bool) {
        self.retrying
            .store(retrying, std::sync::atomic::Ordering::Relaxed);
    }

    /// How the PATH in use was resolved.
    pub(crate) fn resolution(&self) -> Resolution {
        self.resolution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn info(&self) -> PathInfo {
        let extra = self
            .extra
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        PathInfo {
            retry_pending: self.retrying.load(std::sync::atomic::Ordering::Relaxed),
            ..self.resolution().info(extra)
        }
    }

    /// Whether a background retry may still improve the PATH: `otd` resolves it, the shell's
    /// answer is not in use, and asking that shell can work (again, or for the first time).
    pub(crate) fn wants_retry(&self) -> bool {
        let resolution = self.resolution();
        self.resolves
            && resolution.source != PathSource::LoginShell
            && (resolution.pending || resolution.retryable())
    }

    /// Whether the shell has yet to be asked at all ([`quick`]).
    pub(crate) fn pending(&self) -> bool {
        self.resolves && self.resolution().pending
    }

    /// Ask the login shell again (blocking, at most `timeout`) and adopt the result for driver
    /// lookup and agent children ([`ot_agents::search_path`]). A failed ask never replaces a PATH
    /// the shell already gave. `None` when nothing was adopted (or `otd` keeps an inherited PATH).
    ///
    /// The first ask after a [`quick`] start also lets go of the PATH held back for it, whatever
    /// the shell said.
    pub(crate) fn reresolve(&self, timeout: Duration) -> Option<Resolution> {
        if !self.resolves {
            return None;
        }
        let current = self.resolution();
        let adopted = self.ask(&current, timeout);
        if current.pending {
            ot_agents::search_path::release();
        }
        adopted
    }

    fn ask(&self, current: &Resolution, timeout: Duration) -> Option<Resolution> {
        let home = self.home.as_deref();
        let next = if current.source == PathSource::System {
            from_system(&self.dir, home)
        } else {
            resolve(current.shell.as_deref(), &self.dir, home, timeout)
        };
        if next.source != PathSource::LoginShell && current.source == PathSource::LoginShell {
            return None;
        }
        ot_agents::search_path::adopt(&next.path);
        tracing::info!(
            path = %next.path,
            source = next.source.as_str(),
            "adopted a new PATH"
        );
        *self
            .resolution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next.clone();
        Some(next)
    }

    /// Apply `update`, then save: every entry is checked first, so a bad one changes nothing.
    pub(crate) fn update(&self, update: &ot_api::PathUpdate) -> Result<PathInfo, ot_api::ApiError> {
        let clean = |text: &String| -> Result<String, ot_api::ApiError> {
            let whole = text.trim();
            let text = whole.trim_end_matches(std::path::is_separator);
            // A root is only its separator: `/`, `C:\`.
            let text = if text.is_empty() || text.ends_with(':') {
                whole
            } else {
                text
            };
            ot_api::check_extra_path(text).map_err(ot_api::ApiError::Invalid)?;
            Ok(text.to_owned())
        };
        let add = update
            .add
            .iter()
            .map(clean)
            .collect::<Result<Vec<_>, _>>()?;
        let remove = update
            .remove
            .iter()
            .map(clean)
            .collect::<Result<Vec<_>, _>>()?;
        let mut extra = self
            .extra
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = extra.clone();
        next.retain(|entry| !remove.contains(entry));
        for entry in add {
            if !next.contains(&entry) {
                next.push(entry);
            }
        }
        save_extra(&self.dir, &next).map_err(|err| {
            ot_api::ApiError::Internal(format!(
                "cannot save {}: {err}",
                self.dir.join(EXTRA_FILE).display()
            ))
        })?;
        *extra = next.clone();
        drop(extra);
        // Live: the new PATH is adopted now, not at the next start.
        let mut resolution = self
            .resolution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (path, applied) = compose(&next, &resolution.base, self.home.as_deref());
        resolution.path = path;
        resolution.extra_path_applied = applied;
        ot_agents::search_path::adopt(&resolution.path);
        tracing::info!(path = %resolution.path, "adopted the changed extra_path");
        drop(resolution);
        Ok(self.info())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn find_program_takes_the_first_executable_on_the_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        for dir in [&a, &b] {
            std::fs::create_dir_all(dir).expect("dir");
        }
        // A non-executable `gh` in `a` is skipped; `b` has the executable one.
        std::fs::write(a.join("gh"), "").expect("write");
        let real = fake_shell(&b, "gh", "true");
        let path = format!("{}::{}", a.display(), b.display());
        assert_eq!(find_program("gh", &path), Some(real.display().to_string()));
        assert_eq!(find_program("git", &path), None);
        assert_eq!(find_program("gh", ""), None);
    }

    /// A script named `name` in `dir` (so [`Shell::of`] accepts it) running `body`.
    fn fake_shell(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write the fake shell");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod the fake shell");
        path
    }

    /// For a real timeout only: a fake shell that `sleep`s well past it, or a call that spawns nothing.
    const QUICK: Duration = Duration::from_millis(300);
    /// For a fake shell meant to answer or fail, so load never turns that into a timeout.
    const ANSWER: Duration = Duration::from_secs(5);

    #[test]
    fn a_shell_that_answers_gives_its_path_and_is_remembered() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "printf '__OT_PATH_BEGIN__/home/me/.local/bin:/usr/bin__OT_PATH_END__'",
        );
        let got = resolve(
            Some(shell.as_path()),
            dir.path(),
            None,
            Duration::from_secs(5),
        );
        assert_eq!(
            got.path,
            with_well_known("/home/me/.local/bin:/usr/bin", None)
        );
        assert_eq!(got.source, PathSource::LoginShell);
        assert!(!got.extra_path_applied);
        assert_eq!(
            load_last_good(dir.path()).as_deref(),
            Some("/home/me/.local/bin:/usr/bin")
        );
    }

    #[test]
    fn the_shell_gets_login_interactive_command_flags_and_no_stdin() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Records its arguments, and what stdin gave; answers only if both are as expected.
        let log = dir.path().join("args");
        let shell = fake_shell(
            dir.path(),
            "bash",
            &format!(
                "echo \"$1 $2 $3\" > {log}\nif read -r line; then exit 3; fi\n\
                 case \"$4\" in *'$PATH'*) printf '__OT_PATH_BEGIN__/a__OT_PATH_END__';; esac",
                log = log.display()
            ),
        );
        let path = ask_shell(&shell, true, Duration::from_secs(5))
            .expect("answers")
            .path;
        assert_eq!(path, "/a");
        assert_eq!(
            std::fs::read_to_string(&log).expect("log").trim(),
            "-l -i -c"
        );
    }

    #[test]
    fn a_shell_slower_than_the_old_three_seconds_still_answers_at_start() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "sleep 4\nprintf '__OT_PATH_BEGIN__/slow/bin__OT_PATH_END__'",
        );
        let got = resolve(Some(&shell), dir.path(), None, Duration::from_secs(60));
        assert_eq!(got.source, PathSource::LoginShell);
        assert!(got.path.starts_with("/slow/bin"));
        assert!(got.took.is_some_and(|took| took >= Duration::from_secs(4)));
        assert_eq!(got.error, None);
    }

    #[test]
    fn a_shell_that_fails_interactively_is_asked_again_without_dash_i() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "if [ \"$2\" = -i ]; then exit 1; fi\nprintf '__OT_PATH_BEGIN__/plain/bin__OT_PATH_END__'",
        );
        let found = lookup(&shell, Duration::from_secs(5));
        assert_eq!(found.result.expect("answers").path, "/plain/bin");
    }

    #[test]
    fn a_timeout_is_not_retried_without_dash_i() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("calls");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            &format!("echo \"$2\" >> {}\nsleep 5", log.display()),
        );
        let found = lookup(&shell, Duration::from_secs(1));
        assert!(matches!(found.result, Err(ShellError::TimedOut(..))));
        // On a loaded machine the shell may be killed before it logs at all; what matters is that
        // no second (`-l -c`) attempt ran.
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(calls.lines().all(|flag| flag == "-i"), "{calls:?}");
        assert!(calls.lines().count() <= 1, "{calls:?}");
    }

    #[test]
    fn an_unset_shell_falls_back_to_the_passwd_shell() {
        let passwd = passwd_shell();
        assert!(passwd.is_some(), "the test user has a login shell");
        assert_eq!(login_shell(None), passwd);
        assert_eq!(login_shell(Some(OsStr::new(""))), passwd);
        assert_eq!(
            login_shell(Some(OsStr::new("/bin/zsh"))),
            Some(PathBuf::from("/bin/zsh"))
        );
    }

    #[test]
    fn a_shell_too_slow_at_start_is_adopted_by_a_later_retry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "sleep 1\nprintf '__OT_PATH_BEGIN__/late/bin__OT_PATH_END__'",
        );
        let start = resolve(Some(&shell), dir.path(), None, QUICK);
        assert_eq!(start.source, PathSource::Static);
        assert!(start.retryable());
        assert!(
            start
                .error
                .as_deref()
                .is_some_and(|err| err.contains("did not answer"))
        );

        let state = PathState::load(dir.path(), Some(start));
        assert!(state.wants_retry());
        let adopted = state.reresolve(Duration::from_secs(5)).expect("adopted");
        assert_eq!(adopted.source, PathSource::LoginShell);
        assert!(!state.wants_retry());
        assert_eq!(state.info().source, PathSource::LoginShell);
        assert!(
            ot_agents::search_path::current()
                .is_some_and(|path| path.to_string_lossy().starts_with("/late/bin")),
            "driver lookup sees the new PATH"
        );
        assert_eq!(load_last_good(dir.path()).as_deref(), Some("/late/bin"));

        // A later failure keeps the shell's answer.
        std::fs::write(&shell, "#!/bin/sh\nexit 1\n").expect("break the shell");
        assert_eq!(state.reresolve(ANSWER), None);
        assert_eq!(state.info().source, PathSource::LoginShell);
    }

    #[test]
    fn a_start_after_the_first_does_not_wait_for_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "sleep 3\nprintf '__OT_PATH_BEGIN__/fresh/bin__OT_PATH_END__'",
        );
        std::fs::write(dir.path().join(LAST_GOOD_FILE), "/remembered/bin").expect("last good");
        save_extra(dir.path(), &["/my/tools".to_owned()]).expect("extra");

        let asked = Instant::now();
        let start = quick(Some(&shell), dir.path(), None, Duration::from_secs(5));
        assert!(asked.elapsed() < Duration::from_secs(2), "no shell yet");
        assert!(start.pending);
        assert_eq!(start.source, PathSource::LastGood);
        assert_eq!(start.base, "/remembered/bin");
        assert!(start.path.starts_with("/my/tools:/remembered/bin"));
        assert!(start.extra_path_applied);
        assert_eq!((start.took, start.failure), (None, None));

        // The PATH is held back until the shell has been asked, then adopted.
        let state = PathState::load(dir.path(), Some(start));
        assert!(state.pending() && state.wants_retry());
        state.hold_until_asked();
        let held = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        let waited = held.block_on(async {
            tokio::time::timeout(Duration::from_millis(50), ot_agents::search_path::settled()).await
        });
        assert!(waited.is_err(), "held back while the shell is unasked");
        let adopted = state.reresolve(Duration::from_secs(60)).expect("adopted");
        assert_eq!(adopted.source, PathSource::LoginShell);
        assert!(!adopted.pending && !state.pending() && !state.wants_retry());
        held.block_on(ot_agents::search_path::settled());
        assert!(adopted.path.starts_with("/my/tools:/fresh/bin"));
    }

    #[test]
    fn loading_a_pending_resolution_does_not_hold_the_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(dir.path(), "zsh", "sleep 5");
        std::fs::write(dir.path().join(LAST_GOOD_FILE), "/remembered/bin").expect("last good");
        let start = quick(Some(&shell), dir.path(), None, QUICK);
        assert!(start.pending);
        // No retry is spawned: nothing would let a hold go before `HOLD_LIMIT`.
        let state = PathState::load(dir.path(), Some(start));
        assert!(state.pending());
        let waited = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
            .block_on(async {
                tokio::time::timeout(Duration::from_millis(50), ot_agents::search_path::settled())
                    .await
            });
        assert!(waited.is_ok(), "settled at once without a retry");
    }

    #[test]
    fn a_shell_that_fails_after_a_quick_start_keeps_the_last_good_path_and_lets_go() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(dir.path(), "zsh", "exit 1");
        std::fs::write(dir.path().join(LAST_GOOD_FILE), "/remembered/bin").expect("last good");
        let state = PathState::load(
            dir.path(),
            Some(quick(Some(&shell), dir.path(), None, QUICK)),
        );
        let adopted = state.reresolve(ANSWER).expect("the failure is recorded");
        assert_eq!(adopted.source, PathSource::LastGood);
        assert_eq!(adopted.failure, Some(ShellFailure::Failed));
        assert!(!state.pending());
        assert!(state.wants_retry(), "a failed shell is asked again later");
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime")
            .block_on(ot_agents::search_path::settled());
    }

    #[test]
    fn the_first_start_and_an_unaskable_shell_are_resolved_at_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "printf '__OT_PATH_BEGIN__/first/bin__OT_PATH_END__'",
        );
        // No PATH remembered: the shell is asked before anything runs.
        let first = quick(Some(&shell), dir.path(), None, Duration::from_secs(5));
        assert_eq!(first.source, PathSource::LoginShell);
        assert!(!first.pending);
        // Remembered now, but nothing that can be asked: the failure is known at once.
        let unsupported = quick(Some(dir.path()), dir.path(), None, QUICK);
        assert_eq!(unsupported.source, PathSource::LastGood);
        assert_eq!(unsupported.failure, Some(ShellFailure::Unsupported));
        assert!(!unsupported.pending);
        assert!(!quick(None, dir.path(), None, QUICK).pending);
    }

    #[test]
    fn an_inherited_path_is_never_retried() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = PathState::load(dir.path(), None);
        assert!(!state.wants_retry());
        assert_eq!(state.reresolve(QUICK), None);
    }

    #[test]
    fn fish_is_asked_with_a_list_join() {
        assert!(Shell::Fish.command().contains("string join : $PATH"));
        assert!(Shell::Zsh.command().contains("\"$PATH\""));
        assert_eq!(
            Shell::of(Path::new("/usr/local/bin/fish")),
            Some(Shell::Fish)
        );
    }

    #[test]
    fn a_timeout_kills_the_whole_process_group() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pidfile = dir.path().join("child.pid");
        // A grandchild that would outlive the shell, as a tmux auto-attach would.
        let shell = fake_shell(
            dir.path(),
            "zsh",
            &format!("sleep 60 &\necho $! > {}\nwait", pidfile.display()),
        );
        let started = Instant::now();
        let err = ask_shell(&shell, true, Duration::from_secs(5)).expect_err("times out");
        assert!(matches!(err, ShellError::TimedOut(..)), "{err}");
        // The grandchild sleeps 60 s, so a kill that missed it would keep the pipe open that long.
        assert!(started.elapsed() < Duration::from_secs(40));
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid");
        let gone = (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err()
        });
        assert!(gone, "the grandchild {pid} survived the timeout");
    }

    #[test]
    fn a_non_zero_exit_is_a_failure_even_with_a_path_printed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "printf '__OT_PATH_BEGIN__/a__OT_PATH_END__'\nexit 2",
        );
        let err = ask_shell(&shell, true, Duration::from_secs(5)).expect_err("fails");
        assert!(matches!(err, ShellError::Failed(..)), "{err}");
    }

    #[test]
    fn noisy_rc_output_around_and_inside_the_sentinels_is_ignored() {
        let noisy = "Welcome!\n__OT_PATH_BEGIN__bogus\nmotd __OT_PATH_BEGIN__/real/bin:/usr/bin__OT_PATH_END__\ntrailing __OT_PATH_BEGIN__";
        assert_eq!(parse_output(noisy), Some("/real/bin:/usr/bin"));
        assert_eq!(parse_output("no sentinels"), None);
        assert_eq!(parse_output("__OT_PATH_BEGIN____OT_PATH_END__"), None);

        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "echo 'banner'; echo 'oh-my-zsh: update available'\n\
             printf '__OT_PATH_BEGIN__/real/bin:/usr/bin__OT_PATH_END__'\necho; echo bye",
        );
        let path = ask_shell(&shell, true, Duration::from_secs(5))
            .expect("answers")
            .path;
        assert_eq!(path, "/real/bin:/usr/bin");
    }

    #[test]
    fn an_unsupported_or_missing_shell_goes_to_the_fallbacks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tcsh = fake_shell(
            dir.path(),
            "tcsh",
            "printf '__OT_PATH_BEGIN__/a__OT_PATH_END__'",
        );
        assert!(matches!(
            ask_shell(&tcsh, true, QUICK),
            Err(ShellError::Unsupported(_))
        ));
        for shell in [Some(tcsh.as_path()), None] {
            let got = resolve(shell, dir.path(), None, QUICK);
            assert_eq!(
                (got.path, got.source),
                (with_well_known(STATIC_PATH, None), PathSource::Static)
            );
        }
        let missing = dir.path().join("nope").join("zsh");
        let got = resolve(Some(missing.as_path()), dir.path(), None, QUICK);
        assert_eq!(got.source, PathSource::Static);
    }

    #[test]
    fn the_last_good_path_is_used_after_a_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = fake_shell(
            dir.path(),
            "zsh",
            "printf '__OT_PATH_BEGIN__/home/me/bin:/usr/bin__OT_PATH_END__'",
        );
        assert_eq!(
            resolve(
                Some(good.as_path()),
                dir.path(),
                None,
                Duration::from_secs(5)
            )
            .source,
            PathSource::LoginShell
        );
        let bad = fake_shell(dir.path(), "bash", "exit 1");
        let got = resolve(
            Some(bad.as_path()),
            dir.path(),
            None,
            Duration::from_secs(5),
        );
        assert_eq!(got.source, PathSource::LastGood);
        assert_eq!(got.path, with_well_known("/home/me/bin:/usr/bin", None));
        // A failure never overwrites it.
        assert_eq!(
            load_last_good(dir.path()).as_deref(),
            Some("/home/me/bin:/usr/bin")
        );
    }

    #[test]
    fn extra_path_comes_first_and_duplicates_go() {
        let dir = tempfile::tempdir().expect("tempdir");
        save_extra(
            dir.path(),
            &["/opt/mine/bin".to_owned(), "/usr/bin".to_owned()],
        )
        .expect("save");
        assert_eq!(load_extra(dir.path()), ["/opt/mine/bin", "/usr/bin"]);
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "printf '__OT_PATH_BEGIN__/home/me/bin:/usr/bin:/opt/mine/bin:/bin__OT_PATH_END__'",
        );
        let got = resolve(
            Some(shell.as_path()),
            dir.path(),
            None,
            Duration::from_secs(5),
        );
        assert_eq!(
            got.path,
            with_well_known("/opt/mine/bin:/usr/bin:/home/me/bin:/bin", None)
        );
        assert!(got.extra_path_applied);

        // With no shell at all it still leads, ahead of the static PATH.
        let got = resolve(None, dir.path(), None, QUICK);
        assert!(got.path.starts_with("/opt/mine/bin:/usr/bin:/home/me/bin"));
        assert_eq!(got.source, PathSource::LastGood);
    }

    #[test]
    fn the_well_known_dirs_follow_every_branch_once() {
        let home = Path::new("/Users/me");
        let dir = tempfile::tempdir().expect("tempdir");
        // Static: nothing was ever saved, no shell.
        let got = resolve(None, dir.path(), Some(home), QUICK);
        assert!(got.path.starts_with(STATIC_PATH), "{}", got.path);
        assert!(got.path.contains(":/Users/me/.local/bin"));
        assert!(got.path.contains(":/Users/me/.opencode/bin"));
        // `/opt/homebrew/bin` is in both the static PATH and the list: once only.
        assert_eq!(got.path.matches("/opt/homebrew/bin").count(), 1);
        // The shell's entries keep their order, ahead of the list.
        assert_eq!(
            with_well_known("/Users/me/.local/bin:/usr/bin", Some(home))
                .split(':')
                .take(2)
                .collect::<Vec<_>>(),
            ["/Users/me/.local/bin", "/usr/bin"]
        );
    }

    #[test]
    fn merge_keeps_only_absolute_entries_once() {
        assert_eq!(merge(["/a:/b", "/b:rel:/c::"]), "/a:/b:/c");
        assert_eq!(merge(["", "bin"]), "");
    }

    fn shadow(name: &str, kind: ShadowKind) -> ShellShadow {
        ShellShadow {
            name: name.to_owned(),
            kind,
            file: None,
        }
    }

    #[test]
    fn zsh_whence_output_gives_aliases_and_functions_only() {
        let out = "__OT_PATH_BEGIN__/a__OT_PATH_END____OT_SHADOW_BEGIN__\not: alias\not-mcp: function\n__OT_SHADOW_END__";
        assert_eq!(
            parse_shadows(out),
            [
                shadow("ot", ShadowKind::Alias),
                shadow("ot-mcp", ShadowKind::Function)
            ]
        );
        for plain in ["command", "none", "builtin", "hashed", "suffix alias"] {
            let out =
                format!("__OT_SHADOW_BEGIN__\not: {plain}\not-mcp: {plain}\n__OT_SHADOW_END__");
            assert_eq!(parse_shadows(&out), [], "{plain}");
        }
    }

    #[test]
    fn bash_and_fish_type_output_gives_aliases_and_functions_only() {
        let out = "__OT_SHADOW_BEGIN__\not=alias\not-mcp=\n__OT_SHADOW_END__";
        assert_eq!(parse_shadows(out), [shadow("ot", ShadowKind::Alias)]);
        let out = "__OT_SHADOW_BEGIN__\not=file\not-mcp=function\n__OT_SHADOW_END__";
        assert_eq!(parse_shadows(out), [shadow("ot-mcp", ShadowKind::Function)]);
    }

    #[test]
    fn shadow_chatter_and_garbage_are_ignored() {
        // Only the last pair counts; other names, repeats and junk lines are dropped.
        let out = "motd __OT_SHADOW_BEGIN__\not=alias\n__OT_SHADOW_END__ banner\n\
                   __OT_SHADOW_BEGIN__\nwarning: something\nls: function\not=function\not=alias\n\
                   garbage without a separator\n__OT_SHADOW_END__ trailing __OT_SHADOW_BEGIN__";
        assert_eq!(parse_shadows(out), [shadow("ot", ShadowKind::Function)]);
    }

    #[test]
    fn missing_or_broken_shadow_sentinels_mean_no_finding() {
        assert_eq!(parse_shadows(""), []);
        assert_eq!(parse_shadows("__OT_PATH_BEGIN__/a__OT_PATH_END__"), []);
        assert_eq!(parse_shadows("__OT_SHADOW_BEGIN__\not=alias\n"), []);
        assert_eq!(parse_shadows("ot=alias\n__OT_SHADOW_END__"), []);
        assert_eq!(
            parse_shadows("__OT_SHADOW_END__ot=alias__OT_SHADOW_BEGIN__"),
            []
        );
    }

    #[test]
    fn every_shell_script_prints_the_path_first_and_only_runs_builtins_after() {
        for shell in [Shell::Zsh, Shell::Bash, Shell::Fish] {
            let command = shell.command();
            let path = command.find(BEGIN).expect("path sentinel");
            let shadow = command.find(SHADOW_BEGIN).expect("shadow sentinel");
            assert!(path < shadow, "{shell:?}: the PATH is printed first");
            assert!(
                command.ends_with(&format!("printf '{SHADOW_END}'")),
                "{shell:?}"
            );
            assert!(command.contains("ot-mcp"));
        }
        assert!(Shell::Zsh.command().contains("whence -w ot ot-mcp"));
        assert!(Shell::Bash.command().contains("type -t"));
        let fish = Shell::Fish.command();
        assert!(fish.contains("functions -q") && fish.contains("type -t"));
    }

    #[test]
    fn shadow_findings_round_trip_through_resolve_with_the_rc_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::write(home.join(".zshrc"), "export A=1\nalias ot='cd'\n").expect("rc");
        std::fs::write(home.join(".zprofile"), "# alias ot-mcp=x\n").expect("rc");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "echo 'banner'\nprintf '__OT_PATH_BEGIN__/a/bin__OT_PATH_END__'\n\
             printf '__OT_SHADOW_BEGIN__\\not: alias\\not-mcp: function\\n__OT_SHADOW_END__'",
        );
        let got = resolve(
            Some(&shell),
            dir.path(),
            Some(&home),
            Duration::from_secs(5),
        );
        assert_eq!(got.source, PathSource::LoginShell);
        assert_eq!(
            got.shadowed,
            [
                ShellShadow {
                    file: Some(home.join(".zshrc").display().to_string()),
                    ..shadow("ot", ShadowKind::Alias)
                },
                // Defined somewhere we do not read: reported without a file.
                shadow("ot-mcp", ShadowKind::Function),
            ]
        );
        let info = PathState::load(dir.path(), Some(got)).info();
        assert_eq!(info.shadowed.len(), 2);
        assert_eq!(info.shadowed[0].name, "ot");
    }

    #[test]
    fn a_shell_that_says_nothing_about_shadows_still_answers_the_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (body, _) in [
            ("printf '__OT_PATH_BEGIN__/a__OT_PATH_END__'", "none"),
            (
                "printf '__OT_PATH_BEGIN__/a__OT_PATH_END____OT_SHADOW_BEGIN__\\n???\\n'",
                "cut off",
            ),
        ] {
            let shell = fake_shell(dir.path(), "zsh", body);
            let got = resolve(Some(&shell), dir.path(), None, Duration::from_secs(5));
            assert_eq!(got.source, PathSource::LoginShell);
            assert!(got.shadowed.is_empty());
            assert_eq!(got.error, None);
        }
    }

    #[test]
    fn a_fallback_path_carries_no_shadow_findings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let good = fake_shell(
            dir.path(),
            "zsh",
            "printf '__OT_PATH_BEGIN__/a__OT_PATH_END____OT_SHADOW_BEGIN__\\not: alias\\n__OT_SHADOW_END__'",
        );
        assert_eq!(
            resolve(Some(&good), dir.path(), None, Duration::from_secs(5))
                .shadowed
                .len(),
            1
        );
        let bad = fake_shell(dir.path(), "bash", "exit 1");
        let got = resolve(Some(&bad), dir.path(), None, Duration::from_secs(5));
        assert_eq!(got.source, PathSource::LastGood);
        assert!(got.shadowed.is_empty());
    }

    #[test]
    fn rc_file_definitions_are_recognised() {
        let a = ShadowKind::Alias;
        let f = ShadowKind::Function;
        assert!(defines("alias ot='cd'", "ot", a));
        assert!(defines("  alias ot=\"cd\"", "ot", a));
        assert!(defines("alias -g ot=x", "ot", a));
        assert!(defines("alias ot 'cd'", "ot", a));
        assert!(!defines("alias ot-mcp=x", "ot", a));
        assert!(defines("alias ot-mcp=x", "ot-mcp", a));
        assert!(!defines("alias other=x", "ot", a));
        assert!(!defines("# alias ot=x", "ot", a));
        assert!(defines("function ot", "ot", f));
        assert!(defines("function ot {", "ot", f));
        assert!(defines("function ot() {", "ot", f));
        assert!(defines("ot() { cd \"$@\"; }", "ot", f));
        assert!(defines("ot () {", "ot", f));
        assert!(!defines("function ot-mcp", "ot", f));
        assert!(!defines("ot-mcp() {", "ot", f));
        assert!(!defines("otter() {", "ot", f));
        assert!(!defines("ot", "ot", f));
    }

    #[test]
    fn fish_functions_are_found_in_their_own_file() {
        let home = tempfile::tempdir().expect("tempdir");
        let functions = home.path().join(".config/fish/functions");
        std::fs::create_dir_all(&functions).expect("dir");
        std::fs::write(functions.join("ot.fish"), "function ot\nend\n").expect("fn");
        let found = find_definition(
            Shell::Fish,
            home.path(),
            &shadow("ot", ShadowKind::Function),
        );
        assert_eq!(found, Some(functions.join("ot.fish")));
        assert_eq!(
            find_definition(
                Shell::Fish,
                home.path(),
                &shadow("ot-mcp", ShadowKind::Function)
            ),
            None
        );
    }

    #[test]
    fn the_static_path_matches_the_launch_agent_plist() {
        let plist = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../xtask/src/package.rs"),
        )
        .expect("read xtask/src/package.rs");
        assert!(plist.contains(STATIC_PATH), "update both places together");
        assert!(plist.contains("--resolve-path"));
    }
}
