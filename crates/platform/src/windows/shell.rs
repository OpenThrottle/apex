//! Showing the user a file or a folder, with the programs they chose for it.

#![allow(unsafe_code)]

use std::io;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::wide;

/// Endings Windows runs rather than shows. A file an agent wrote is opened to be looked at.
const RUNS: &[&str] = &[
    "appref-ms",
    "application",
    "bat",
    "cmd",
    "com",
    "cpl",
    "exe",
    "hta",
    "inf",
    "jar",
    "js",
    "jse",
    "lnk",
    "msc",
    "msi",
    "msp",
    "pif",
    "ps1",
    "py",
    "pyw",
    "reg",
    "scr",
    "settingcontent-ms",
    "url",
    "vbe",
    "vbs",
    "ws",
    "wsf",
    "wsh",
];

/// `path` as Explorer takes it: whole, with backslashes only and without the long-path prefix.
fn plain(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let text = path.to_string_lossy().replace('/', "\\");
    let text = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| text.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or(text);
    Ok(PathBuf::from(text))
}

fn runs(path: &Path) -> bool {
    // Windows drops dots and spaces at the end of a name.
    let name = path.to_string_lossy();
    let ending = name.trim_end_matches(['.', ' ']).rsplit('.').next();
    ending.is_some_and(|ending| RUNS.iter().any(|known| known.eq_ignore_ascii_case(ending)))
}

/// Show `path` selected in its folder.
///
/// # Errors
///
/// Returns the system's error.
pub fn reveal(path: &Path) -> io::Result<()> {
    let path = plain(path)?;
    // Explorer reads its own command line: the quotes go around the path, not the argument. A name
    // cannot hold a quote.
    Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()
        .map(drop)
}

/// Open `path` in the program the user has for it. One that would run is shown in its folder instead.
///
/// # Errors
///
/// Returns the system's error.
pub fn open(path: &Path) -> io::Result<()> {
    let path = plain(path)?;
    if !path.is_dir() && runs(&path) {
        return reveal(&path);
    }
    let file = wide(&path);
    // SAFETY: the path ends in a zero, and every other pointer may be null.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            file.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    // More than 32 is a success.
    if result as isize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Open the text file `path` in the user's text editor: what they have for a `.txt`, else Notepad.
///
/// # Errors
///
/// Returns the system's error.
pub fn edit(path: &Path) -> io::Result<()> {
    let editor = super::app::program(".txt").unwrap_or_else(|| PathBuf::from("notepad.exe"));
    Command::new(editor).arg(plain(path)?).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_gets_a_plain_path() {
        let of = |path: &str| plain(Path::new(path)).map(|path| path.display().to_string());
        assert_eq!(
            of(r"\\?\C:\a b\c.txt").ok().as_deref(),
            Some(r"C:\a b\c.txt")
        );
        assert_eq!(of("C:/a/b.txt").ok().as_deref(), Some(r"C:\a\b.txt"));
    }

    #[test]
    fn what_windows_would_run_is_not_opened() {
        for path in [r"C:\a\x.EXE", r"C:\a\x.ps1", r"C:\a\x.bat. ", r"C:\a\x.lnk"] {
            assert!(runs(Path::new(path)), "{path}");
        }
        assert!(!runs(Path::new(r"C:\a\x.exe.txt")));
        assert!(!runs(Path::new(r"C:\a\notes.md")));
    }
}
