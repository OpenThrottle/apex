//! The shell that runs a command line somebody wrote down: a repository's setup and validation
//! commands, a plan's checks, a project action, an automation's command.
//!
//! It is a POSIX `sh` on every system, so one line in a repository means the same for everybody
//! who works on it. Windows has none of its own; there it is the one Git for Windows brings, which
//! worktrees need anyway. `cmd` and PowerShell never run such a line, and neither does the `bash.exe`
//! in `System32`: that one is WSL's, another machine with other paths.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Why there is no [`sh`]. Only on Windows.
pub const NO_SHELL: &str = "Git for Windows is not installed, and its `sh` runs the commands of a \
     repository, a plan and an automation: install it from https://gitforwindows.org";

/// The shell that runs command lines: `/bin/sh`, and on Windows Git's. `path` is the PATH to look
/// for Git on first; then come this process's own and where its installer puts it.
///
/// # Errors
///
/// [`NO_SHELL`] when Git for Windows is not installed.
pub fn sh(path: Option<&OsStr>) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return windows::git_sh(path).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, NO_SHELL));
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(PathBuf::from("/bin/sh"))
    }
}

/// The arguments an interactive terminal starts `shell` with unless the user set some: `-l -i`, which
/// makes it a login shell. PowerShell and `cmd` know no such thing. Judged by the name alone, so it
/// holds for a shell of another machine too.
#[must_use]
pub fn interactive_args(shell: &Path) -> &'static [&'static str] {
    let text = shell.to_string_lossy().to_ascii_lowercase();
    let name = text.rsplit(['/', '\\']).next().unwrap_or_default();
    match name.strip_suffix(".exe").unwrap_or(name) {
        "pwsh" | "powershell" => &["-NoLogo"],
        "cmd" => &[],
        _ => &["-l", "-i"],
    }
}

/// [`sh`] on this process's own PATH, or just `sh` when there is none, so that starting it says so.
/// For tests, whose scripts it runs.
#[must_use]
pub fn sh_here() -> PathBuf {
    sh(std::env::var_os("PATH").as_deref()).unwrap_or_else(|_| PathBuf::from("sh"))
}

/// For a test's script: what prints the system's own number of the process `of` (`$$` or `$!`). Git's
/// shell has numbers of its own, and says there which one Windows knows.
#[must_use]
pub fn print_pid(of: &str) -> String {
    format!("{{ cat /proc/{of}/winpid 2>/dev/null || echo {of}; }}")
}

/// Add `line`, the script of a shell's `-c`, to `command`.
///
/// On Windows Git's shell reads its own command line, and there expands a `*` outside quotes, so
/// `make*` would arrive as file names. std only quotes an argument with a space in it: this always
/// does.
pub fn script_arg(command: &mut Command, line: &str) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(command, quoted(line));
    #[cfg(not(windows))]
    command.arg(line);
}

/// `text` in quotes, as every C program on Windows reads them back.
#[cfg(any(windows, test))]
fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    let mut backslashes = 0;
    for c in text.chars() {
        if c == '"' {
            // Before a quote each backslash is written twice, and one more keeps the quote.
            out.extend(std::iter::repeat_n('\\', backslashes + 1));
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', backslashes));
    out.push('"');
    out
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    use crate::program;
    use crate::windows::environment::{Hive, registry_text};

    /// `sh.exe` in the Git folder `root`. The one in `bin` sets the PATH up for Git's own tools
    /// (`sed`, `grep`) before it starts the other.
    fn sh_in(root: &Path) -> Option<PathBuf> {
        [r"bin\sh.exe", r"usr\bin\sh.exe"]
            .iter()
            .map(|file| root.join(file))
            .find(|file| file.is_file())
    }

    pub(super) fn git_sh(path: Option<&OsStr>) -> Option<PathBuf> {
        // `git.exe` is in `cmd`, `bin` or `mingw64\bin` of its folder.
        let own = std::env::var_os("PATH");
        let beside_git = [path, own.as_deref()]
            .into_iter()
            .flatten()
            .filter_map(|path| program::find(Path::new("git"), path))
            .find_map(|git| git.ancestors().skip(2).take(2).find_map(sh_in));
        beside_git.or_else(|| {
            let key = r"SOFTWARE\GitForWindows";
            let installed = [Hive::User, Hive::Machine]
                .into_iter()
                .filter_map(|hive| registry_text(hive, key, "InstallPath"));
            let usual = [
                ("LOCALAPPDATA", r"Programs\Git"),
                ("ProgramFiles", "Git"),
                ("USERPROFILE", r"scoop\apps\git\current"),
            ]
            .into_iter()
            .filter_map(|(var, rest)| Some(PathBuf::from(std::env::var_os(var)?).join(rest)));
            installed
                .map(PathBuf::from)
                .chain(usual)
                .find_map(|root| sh_in(&root))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_is_always_in_quotes() {
        assert_eq!(quoted("make*"), r#""make*""#);
        assert_eq!(quoted(r#"echo "a b" \"#), r#""echo \"a b\" \\""#);
        assert_eq!(quoted(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn a_command_line_runs_as_it_is_written() -> io::Result<()> {
        let path = std::env::var_os("PATH");
        let shell = match sh(path.as_deref()) {
            Ok(shell) => shell,
            // Only a PC without Git.
            Err(err) => {
                assert!(cfg!(windows) && err.to_string() == NO_SHELL, "{err}");
                return Ok(());
            }
        };
        let mut command = Command::new(shell);
        command.arg("-c");
        script_arg(&mut command, r#"printf '%s|' "a b" 'c\d' "e\"f""#);
        let out = command.output()?;
        assert_eq!(String::from_utf8_lossy(&out.stdout), r#"a b|c\d|e"f|"#);
        Ok(())
    }
}
