//! The PATH `otd` runs with (plan 9120e913).
//!
//! launchd starts the bundled daemon with the plist's bare PATH, so `claude`, `codex`, `node` and
//! the rest of what the user's shell finds are invisible to it and to every agent it starts. With
//! `--resolve-path`, `otd` asks the user's login shell for its PATH before the runtime exists:
//! `$SHELL -l -i -c` (`-l` for `~/.zprofile`, `-i` for `~/.zshrc`), stdin on `/dev/null`, a 3 s
//! timeout, in its own process group that is killed whole. Only PATH is taken.
//!
//! The result, in order: `extra_path` (the user's own additions), then the shell's PATH, else the
//! last PATH the shell answered with (kept in the data folder), else [`STATIC_PATH`]; duplicates
//! removed. [`resolve`] is the whole decision; the parsing and merging are plain functions.

use std::ffi::OsStr;
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ot_api::{PathInfo, PathSource, STATIC_PATH};
use serde::{Deserialize, Serialize};

/// How long the login shell gets to answer.
pub const SHELL_TIMEOUT: Duration = Duration::from_secs(3);
/// The saved `extra_path`, in the data folder.
pub const EXTRA_FILE: &str = "extra-path.json";
/// The last PATH the login shell answered with, in the data folder.
pub const LAST_GOOD_FILE: &str = "last-good-path";

const BEGIN: &str = "__OT_PATH_BEGIN__";
const END: &str = "__OT_PATH_END__";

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
        match path.file_name()?.to_str()? {
            "zsh" => Some(Self::Zsh),
            "bash" => Some(Self::Bash),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    /// The `-c` command: prints PATH between the sentinels. Fish's PATH is a list, so it joins it.
    #[must_use]
    pub fn command(self) -> String {
        match self {
            Self::Zsh | Self::Bash => format!("printf '{BEGIN}%s{END}' \"$PATH\""),
            Self::Fish => format!("printf '{BEGIN}%s{END}' (string join : $PATH)"),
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

/// Join `parts` (each a `:`-separated PATH) into one: absolute entries only, first occurrence
/// wins.
#[must_use]
pub fn merge<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for entry in parts.into_iter().flat_map(|part| part.split(':')) {
        if entry.starts_with('/') && !seen.contains(&entry) {
            seen.push(entry);
        }
    }
    seen.join(":")
}

/// Ask `shell` for its PATH, at most `timeout`.
///
/// # Errors
///
/// Returns why the shell gave none (see [`ShellError`]).
pub fn ask_shell(shell: &Path, timeout: Duration) -> Result<String, ShellError> {
    let name = shell.display().to_string();
    let kind = Shell::of(shell).ok_or_else(|| ShellError::Unsupported(name.clone()))?;
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c"])
        .arg(kind.command())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Its own group, so everything it starts (a tmux auto-attach in `.zshrc`) goes with it.
        .process_group(0)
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
    kill_group(pgid);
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
    Ok(path)
}

/// SIGKILL the process group `pgid`; a group that is already gone is fine.
fn kill_group(pgid: u32) {
    use nix::sys::signal::{Signal, killpg};
    if let Ok(pgid) = i32::try_from(pgid) {
        let _ = killpg(nix::unistd::Pid::from_raw(pgid), Signal::SIGKILL);
    }
}

/// What [`resolve`] decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    /// The PATH to run with.
    pub path: String,
    /// Where the part after `extra_path` came from.
    pub source: PathSource,
    /// Whether `extra_path` contributed an entry.
    pub extra_path_applied: bool,
}

impl Resolution {
    /// What `system.info` and `path.get` report, with the saved `extra_path`.
    #[must_use]
    pub fn info(&self, extra_path: Vec<String>) -> PathInfo {
        PathInfo {
            effective: self.path.clone(),
            source: self.source,
            extra_path_applied: self.extra_path_applied,
            extra_path,
        }
    }
}

/// Decide the PATH: `extra_path`, then the shell's (saved as the last good one), else the last
/// good, else [`STATIC_PATH`]. `shell` is `$SHELL`; `data_dir` holds the saved files.
#[must_use]
pub fn resolve(shell: Option<&OsStr>, data_dir: &Path, timeout: Duration) -> Resolution {
    let extra = load_extra(data_dir);
    let asked = match shell.filter(|shell| !shell.is_empty()) {
        Some(shell) => ask_shell(Path::new(shell), timeout),
        None => Err(ShellError::Unsupported(String::new())),
    };
    let (base, source) = match asked {
        Ok(path) => {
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
    let extra = merge(extra.iter().map(String::as_str));
    Resolution {
        path: merge([extra.as_str(), base.as_str()]),
        source,
        extra_path_applied: !extra.is_empty(),
    }
}

/// The first executable file called `name` in the directories of `path`; `None` when there is none.
#[must_use]
pub fn find_program(name: &str, path: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt as _;
    path.split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(name))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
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
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// The saved `extra_path` and how this run's PATH was resolved, behind `path.get` / `path.set`.
#[derive(Debug)]
pub(crate) struct PathState {
    dir: PathBuf,
    resolution: Resolution,
    extra: std::sync::Mutex<Vec<String>>,
}

impl PathState {
    /// `resolution` is `None` when `otd` did not resolve PATH: the inherited one is reported.
    pub(crate) fn load(dir: &Path, resolution: Option<Resolution>) -> Self {
        let resolution = resolution.unwrap_or_else(|| Resolution {
            path: std::env::var("PATH").unwrap_or_default(),
            source: PathSource::Inherited,
            extra_path_applied: false,
        });
        Self {
            dir: dir.to_owned(),
            resolution,
            extra: std::sync::Mutex::new(load_extra(dir)),
        }
    }

    pub(crate) fn info(&self) -> PathInfo {
        let extra = self.extra.lock().map_or_else(
            |poisoned| poisoned.into_inner().clone(),
            |extra| extra.clone(),
        );
        self.resolution.info(extra)
    }

    /// Apply `update`, then save: every entry is checked first, so a bad one changes nothing.
    pub(crate) fn update(&self, update: &ot_api::PathUpdate) -> Result<PathInfo, ot_api::ApiError> {
        let clean = |text: &String| -> Result<String, ot_api::ApiError> {
            let text = text.trim().trim_end_matches('/');
            let text = if text.is_empty() { "/" } else { text };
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
        Ok(self.resolution.info(next))
    }
}

#[cfg(test)]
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

    const QUICK: Duration = Duration::from_millis(300);

    #[test]
    fn a_shell_that_answers_gives_its_path_and_is_remembered() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shell = fake_shell(
            dir.path(),
            "zsh",
            "printf '__OT_PATH_BEGIN__/home/me/.local/bin:/usr/bin__OT_PATH_END__'",
        );
        let got = resolve(Some(shell.as_os_str()), dir.path(), Duration::from_secs(5));
        assert_eq!(got.path, "/home/me/.local/bin:/usr/bin");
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
        let path = ask_shell(&shell, Duration::from_secs(5)).expect("answers");
        assert_eq!(path, "/a");
        assert_eq!(
            std::fs::read_to_string(&log).expect("log").trim(),
            "-l -i -c"
        );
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
        let err = ask_shell(&shell, Duration::from_secs(5)).expect_err("times out");
        assert!(matches!(err, ShellError::TimedOut(..)), "{err}");
        assert!(started.elapsed() < Duration::from_secs(15));
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("pid file")
            .trim()
            .parse()
            .expect("pid");
        let gone = (0..100).any(|_| {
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
        let err = ask_shell(&shell, Duration::from_secs(5)).expect_err("fails");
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
        let path = ask_shell(&shell, Duration::from_secs(5)).expect("answers");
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
            ask_shell(&tcsh, QUICK),
            Err(ShellError::Unsupported(_))
        ));
        for shell in [Some(tcsh.as_os_str()), Some(OsStr::new("")), None] {
            let got = resolve(shell, dir.path(), QUICK);
            assert_eq!(
                (got.path.as_str(), got.source),
                (STATIC_PATH, PathSource::Static)
            );
        }
        let missing = dir.path().join("nope").join("zsh");
        let got = resolve(Some(missing.as_os_str()), dir.path(), QUICK);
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
            resolve(Some(good.as_os_str()), dir.path(), Duration::from_secs(5)).source,
            PathSource::LoginShell
        );
        let bad = fake_shell(dir.path(), "bash", "exit 1");
        let got = resolve(Some(bad.as_os_str()), dir.path(), Duration::from_secs(5));
        assert_eq!(got.source, PathSource::LastGood);
        assert_eq!(got.path, "/home/me/bin:/usr/bin");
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
        let got = resolve(Some(shell.as_os_str()), dir.path(), Duration::from_secs(5));
        assert_eq!(got.path, "/opt/mine/bin:/usr/bin:/home/me/bin:/bin");
        assert!(got.extra_path_applied);

        // With no shell at all it still leads, ahead of the static PATH.
        let got = resolve(None, dir.path(), QUICK);
        assert!(got.path.starts_with("/opt/mine/bin:/usr/bin:/home/me/bin"));
        assert_eq!(got.source, PathSource::LastGood);
    }

    #[test]
    fn merge_keeps_only_absolute_entries_once() {
        assert_eq!(merge(["/a:/b", "/b:rel:/c::"]), "/a:/b:/c");
        assert_eq!(merge(["", "bin"]), "");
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
