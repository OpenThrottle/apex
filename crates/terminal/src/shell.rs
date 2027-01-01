//! The shell an interactive terminal starts, and with what.

use std::path::{Path, PathBuf};

/// The shell of a terminal on Windows, where users have no login shell: PowerShell 7, then the
/// PowerShell Windows brings, then `cmd`. Elsewhere `/bin/sh`; a user's own shell is asked for first.
#[must_use]
pub fn interactive_shell() -> PathBuf {
    if !cfg!(windows) {
        return PathBuf::from("/bin/sh");
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    ["pwsh", "powershell"]
        .iter()
        .find_map(|name| ot_platform::program::find(Path::new(name), &path))
        .or_else(|| std::env::var_os("ComSpec").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("cmd.exe"))
}

/// The arguments `shell` starts with unless the user set some. `None` is [`interactive_shell`].
#[must_use]
pub fn default_shell_args(shell: Option<&Path>) -> Vec<String> {
    let shell = shell.map_or_else(interactive_shell, Path::to_path_buf);
    ot_platform::shell::interactive_args(&shell)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_gets_arguments_it_knows() {
        let args = |shell: &str| default_shell_args(Some(Path::new(shell)));
        assert_eq!(args("/bin/bash"), ["-l", "-i"]);
        assert_eq!(args(r"C:\Git\bin\bash.exe"), ["-l", "-i"]);
        assert_eq!(args(r"C:\Program Files\PowerShell\7\pwsh.exe"), ["-NoLogo"]);
        assert!(args(r"C:\Windows\System32\cmd.exe").is_empty());
        if !cfg!(windows) {
            assert_eq!(default_shell_args(None), ["-l", "-i"]);
        }
    }
}
