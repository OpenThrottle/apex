//! Finding a program by its name, and starting it.
//!
//! On Unix a program is a file with the execute bit, and any of them starts. On Windows it is one
//! with an ending [`ENDINGS`] lists, which people leave out, and `.cmd` files (what npm, pnpm and
//! some installers put on the PATH) are run by `cmd.exe`: that cannot take an argument with a line
//! break, takes 8,191 characters in all, and stands between us and the program it starts.
//! [`launch`] therefore reads npm's and pnpm's `.cmd` files and names the program inside. Any other
//! is left to std, which escapes what `cmd.exe` would act on and refuses what it cannot take. A shell
//! script without an ending, which Git's shell starts by its first line, is given to that shell.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::files::is_executable;

/// The endings of a program Windows can start, in the order they are looked for.
pub const ENDINGS: &[&str] = &["exe", "com", "cmd", "bat"];

/// What every `git` started by us, or by an agent of ours, is told through its environment. On
/// Windows, to take paths of more than 260 characters, which a worktree under the user's home soon
/// has; asked this way no configuration of the user's changes. Nothing elsewhere.
pub const GIT_ENV: &[(&str, &str)] = if cfg!(windows) {
    &[
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "core.longpaths"),
        ("GIT_CONFIG_VALUE_0", "true"),
    ]
} else {
    &[]
};

/// The program `name` in `dir`. On Windows `name` may leave its ending out. A file without one of
/// [`ENDINGS`] is a program only when it is a shell script, and after those that have one: npm puts
/// such a script beside its `.cmd`.
#[must_use]
pub fn find_in(dir: &Path, name: &Path) -> Option<PathBuf> {
    let named = dir.join(name);
    if !cfg!(windows) {
        return is_executable(&named).then_some(named);
    }
    if ending(&named).is_some() {
        return is_executable(&named).then_some(named);
    }
    ENDINGS
        .iter()
        .map(|ending| {
            let mut file = named.clone().into_os_string();
            file.push(".");
            file.push(ending);
            PathBuf::from(file)
        })
        .find(|file| is_executable(file))
        .or_else(|| is_shell_script(&named).then_some(named))
}

/// Whether the first line of `file` says that a shell runs it.
fn is_shell_script(file: &Path) -> bool {
    use std::io::Read as _;
    let mut start = Vec::new();
    let read = std::fs::File::open(file).and_then(|file| file.take(64).read_to_end(&mut start));
    if read.is_err() {
        return false;
    }
    let first = start
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    let first = String::from_utf8_lossy(first);
    first.strip_prefix("#!").is_some_and(|line| {
        line.split(['/', ' ', '\r'])
            .any(|word| matches!(word, "sh" | "bash"))
    })
}

/// The first program `name` in the folders of `path`, a PATH. A `name` with a folder in it is
/// looked for there alone.
#[must_use]
pub fn find(name: &Path, path: &OsStr) -> Option<PathBuf> {
    if name.components().count() > 1 {
        return find_in(Path::new(""), name);
    }
    std::env::split_paths(path)
        // Windows would take an entry like `.` for the folder a command runs in: a repository.
        .filter(|dir| !cfg!(windows) || dir.is_absolute())
        .find_map(|dir| find_in(&dir, name))
}

/// Which of [`ENDINGS`] `file` has.
fn ending(file: &Path) -> Option<&'static str> {
    let ending = file.extension()?.to_str()?;
    ENDINGS
        .iter()
        .find(|known| known.eq_ignore_ascii_case(ending))
        .copied()
}

/// Whether `cmd.exe` runs `file`, which cannot be given an argument with a line break.
#[must_use]
pub fn is_batch(file: &Path) -> bool {
    matches!(ending(file), Some("cmd" | "bat"))
}

/// The name of the program `file`, without the ending Windows gives it: `bash` for `bash.exe`.
#[must_use]
pub fn name_of(file: &Path) -> Option<&str> {
    let name = if cfg!(windows) && ending(file).is_some() {
        file.file_stem()
    } else {
        file.file_name()
    };
    name?.to_str()
}

/// What to start for a program: a file, and the arguments that go before one's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: OsString,
    pub args: Vec<OsString>,
}

/// A command that starts `program` as [`launch`] says, for a program that may be a `.cmd` on Windows.
/// Without a `path`, this process's own PATH is searched.
#[must_use]
pub fn command(program: impl AsRef<OsStr>, path: Option<&OsStr>) -> std::process::Command {
    let own = if path.is_none() && cfg!(windows) {
        std::env::var_os("PATH")
    } else {
        None
    };
    let launch = launch(program.as_ref(), path.or(own.as_deref()));
    let mut command = std::process::Command::new(launch.program);
    command.args(launch.args);
    command
}

/// The `tar` to run. Windows has one of its own; Git's, which may come first on the PATH, takes the
/// `C:` of a path for another machine.
#[must_use]
pub fn tar() -> PathBuf {
    std::env::var_os("SystemRoot")
        .filter(|_| cfg!(windows))
        .map(|root| Path::new(&root).join("System32").join("tar.exe"))
        .filter(|tar| tar.is_file())
        .unwrap_or_else(|| PathBuf::from("tar"))
}

/// How to start `program`, a file or a name to look up on `path` (the PATH the process will have).
///
/// On Unix that is `program` itself. On Windows it is the file found, and for a `.cmd` made by npm
/// or pnpm what that would start. One that is not found is returned as it is, so starting it says
/// so.
#[must_use]
pub fn launch(program: &OsStr, path: Option<&OsStr>) -> Launch {
    let as_is = |program: &OsStr| Launch {
        program: program.to_owned(),
        args: Vec::new(),
    };
    if !cfg!(windows) {
        return as_is(program);
    }
    let path = path.unwrap_or_default();
    let Some(file) = find(Path::new(program), path) else {
        return as_is(program);
    };
    if ending(&file).is_none()
        && let Ok(sh) = crate::shell::sh(Some(path))
    {
        return Launch {
            program: sh.into_os_string(),
            args: vec![file.into_os_string()],
        };
    }
    if !is_batch(&file) {
        return as_is(file.as_os_str());
    }
    std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| shim(&text, file.parent()?, path))
        .unwrap_or_else(|| as_is(file.as_os_str()))
}

/// What the `.cmd` file `text` in `dir` starts, when npm or pnpm wrote it: its last line that passes
/// its arguments on (`%*`) names a program and perhaps a script, each beside the file or on
/// `path`. `None` for anything else on that line, which only `cmd.exe` can make sense of.
fn shim(text: &str, dir: &Path, path: &OsStr) -> Option<Launch> {
    let line = text
        .lines()
        .rfind(|line| line.trim_end().ends_with("%*"))?
        .trim_end()
        .strip_suffix("%*")?;
    // npm: `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\…" %*`.
    let line = line.rsplit(" & ").next()?.trim();
    let line = line.strip_prefix('@').unwrap_or(line);
    let mut words = words(line)?.into_iter();
    let first = words.next()?;
    let beside = |word: &str| {
        let rest = word
            .strip_prefix("%dp0%")
            .or_else(|| word.strip_prefix("%~dp0"))?;
        plain(rest).then(|| dir.join(rest.trim_start_matches(['\\', '/'])))
    };
    let program = if first == "%_prog%" {
        interpreter(text)
    } else {
        Some(first)
    }?;
    let program = match beside(&program) {
        Some(file) => find_in(Path::new(""), &file)?,
        // As the file does: the one beside it, else the one on the PATH.
        None if plain(&program) => {
            find_in(dir, Path::new(&program)).or_else(|| find(Path::new(&program), path))?
        }
        None => return None,
    };
    // Itself another such file: one is enough to look through.
    if !matches!(ending(&program), Some("exe" | "com")) {
        return None;
    }
    let args = words
        .map(|word| match beside(&word) {
            Some(file) => Some(file.into_os_string()),
            None => plain(&word).then(|| OsString::from(word)),
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Launch {
        program: program.into_os_string(),
        args,
    })
}

/// The program npm's file names for when there is none beside it: `SET "_prog=node"`.
fn interpreter(text: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("SET \"_prog=")?
                .strip_suffix('"')
                .map(str::to_owned)
        })
        .find(|program| plain(program))
}

/// Whether `cmd.exe` would take `text` as it stands: no variable, and nothing it acts on.
fn plain(text: &str) -> bool {
    !text.contains(['%', '^', '&', '|', '<', '>', '"', '!', '(', ')', '='])
        || (text.starts_with("--") && !text.contains(['%', '^', '&', '|', '<', '>', '"', '!']))
}

/// The words of `line`, quotes removed; `None` when a quote is not closed.
fn words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            other => word.push(other),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    (!quoted).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_found_on_the_path() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = if cfg!(windows) { "tool.cmd" } else { "tool" };
        let (first, second) = (dir.path().join("a"), dir.path().join("b"));
        for folder in [&first, &second] {
            std::fs::create_dir(folder)?;
        }
        // npm puts a shell script of the same name beside its `.cmd`.
        std::fs::write(first.join("tool"), "")?;
        std::fs::write(second.join(file), "")?;
        crate::files::set_mode(second.join(file), 0o755)?;
        let path = std::env::join_paths([&first, &second]).map_err(std::io::Error::other)?;
        assert_eq!(find(Path::new("tool"), &path), Some(second.join(file)));
        assert_eq!(find(&second.join("tool"), &path), Some(second.join(file)));
        assert_eq!(find(&first.join("tool"), &path), None);
        assert_eq!(name_of(&second.join(file)), Some("tool"));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn a_shell_script_is_started_by_gits_shell() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("tool");
        std::fs::write(&script, "#!/bin/sh\nprintf '%s|' \"$@\"\n")?;
        let out = command(&script, None)
            .args(["a b", "two\nlines"])
            .output()?;
        assert_eq!(String::from_utf8_lossy(&out.stdout), "a b|two\nlines|");
        std::fs::write(&script, "#!/usr/bin/env node\n")?;
        assert_eq!(find(&script, OsStr::new("")), None);
        Ok(())
    }

    #[cfg(not(windows))]
    #[test]
    fn a_program_is_started_as_it_is_named() {
        let started = launch(OsStr::new("tool"), None);
        assert_eq!((started.program, started.args), ("tool".into(), vec![]));
    }

    /// Of npm 11's `cmd-shim`, for a package with a script.
    #[cfg(windows)]
    const NPM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\" --no-warnings=X \"%dp0%\\node_modules\\@a\\b c\\cli.js\" %*\r\n";
    /// The same, for a package whose `bin` is a program.
    #[cfg(windows)]
    const NPM_EXE: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\x\\bin\\x.exe\"   %*\r\n";
    /// Of pnpm.
    #[cfg(windows)]
    const PNPM: &str = "@SETLOCAL\r\n@IF NOT DEFINED NODE_PATH (\r\n  @SET \"NODE_PATH=C:\\x\"\r\n)\r\n@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\global\\cli.js\" %*\r\n) ELSE (\r\n  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n  node  \"%~dp0\\global\\cli.js\" %*\r\n)\r\n";

    #[cfg(windows)]
    #[test]
    fn a_package_managers_cmd_file_is_looked_through() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let (bin, nodes) = (dir.path().join("bin"), dir.path().join("nodejs"));
        std::fs::create_dir_all(bin.join(r"node_modules\x\bin"))?;
        std::fs::create_dir(&nodes)?;
        let node = nodes.join("node.exe");
        std::fs::write(&node, "")?;
        std::fs::write(bin.join(r"node_modules\x\bin\x.exe"), "")?;
        let path = std::env::join_paths([&bin, &nodes]).map_err(std::io::Error::other)?;
        let launched = |name: &str, text: &str| -> std::io::Result<Launch> {
            std::fs::write(bin.join(format!("{name}.cmd")), text)?;
            Ok(launch(OsStr::new(name), Some(&path)))
        };
        let of = |program: &Path, args: &[&str]| Launch {
            program: program.into(),
            args: args.iter().map(OsString::from).collect(),
        };
        let script = |rest: &str| bin.join(rest).display().to_string();

        let npm = ["--no-warnings=X", &script(r"node_modules\@a\b c\cli.js")];
        assert_eq!(launched("npm", NPM)?, of(&node, &npm));
        let exe = bin.join(r"node_modules\x\bin\x.exe");
        assert_eq!(launched("x", NPM_EXE)?, of(&exe, &[]));
        let pnpm = of(&node, &[&script(r"global\cli.js")]);
        assert_eq!(launched("pnpm", PNPM)?, pnpm);

        // What only `cmd.exe` can run stays the file: std escapes the arguments of it.
        for text in ["@echo off\r\n", "@call other.cmd %*\r\n", "@%X% %*\r\n"] {
            let file = bin.join("other.cmd");
            assert_eq!(launched("other", text)?, of(&file, &[]), "{text}");
        }
        assert_eq!(
            launch(OsStr::new("absent"), Some(&path)),
            of(Path::new("absent"), &[])
        );
        Ok(())
    }

    /// Characters `cmd.exe` acts on reach the program as they are, or it is not started.
    #[cfg(windows)]
    #[test]
    fn arguments_of_a_cmd_file_cannot_become_commands() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("echo.cmd");
        std::fs::write(&file, "@echo off\r\necho [%~1]\r\n")?;
        let run = |arg: &str| {
            std::process::Command::new(&file)
                .arg(arg)
                .current_dir(dir.path())
                .output()
        };
        for arg in ["a & echo b > c", "%PATH%", "x | y"] {
            let out = run(arg)?;
            let printed = String::from_utf8_lossy(&out.stdout);
            assert!(!printed.contains("System32"), "{arg}: {printed}");
        }
        assert!(!dir.path().join("c").exists());
        let refused = run("two\nlines").map(|_| ()).map_err(|err| err.kind());
        assert_eq!(refused, Err(std::io::ErrorKind::InvalidInput));
        Ok(())
    }
}
