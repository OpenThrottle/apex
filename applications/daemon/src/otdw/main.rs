//! otdw: runs `otd` on Windows with no window, and starts it again when it fails.
//!
//! Every argument is `otd`'s own. The app, and the entry that starts `otd` when the user signs in, start
//! this rather than `otd`: a console program they start would open a console window. The work is in
//! `ot_platform::windows::supervisor`. On macOS and Linux the system does this job, and this program only
//! says so.

// Never a console of its own, in a debug build neither.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

/// Where the `otd` started with `args` serves local clients: what its own `--socket` and `--db` say, or
/// their variables, or the default data folder.
fn socket(
    args: &[String],
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let given = |flag: &str, name: &str| {
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == flag {
                return args.next().map(PathBuf::from);
            }
            if let Some(value) = arg
                .strip_prefix(flag)
                .and_then(|rest| rest.strip_prefix('='))
            {
                return Some(PathBuf::from(value));
            }
        }
        var(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let socket = given("--socket", "OTD_SOCKET")
        .or_else(|| given("--db", "OTD_DB").map(|db| db.with_file_name("otd.sock")))
        .or_else(|| home.map(|home| home.join(".openthrottle/apex/otd.sock")))?;
    Some(std::path::absolute(&socket).unwrap_or(socket))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let socket = socket(
        &args,
        |name| std::env::var_os(name),
        ot_platform::home_dir(),
    );
    run(&args, socket)
}

#[cfg(windows)]
fn run(args: &[String], socket: Option<PathBuf>) -> ExitCode {
    let otd = std::env::current_exe()
        .map(|exe| exe.with_file_name("otd.exe"))
        .ok();
    let (Some(otd), Some(socket)) = (otd, socket) else {
        return ExitCode::from(2);
    };
    match ot_platform::windows::supervisor::run(&otd, args, &socket) {
        Ok(_) => ExitCode::SUCCESS,
        // There is nowhere to say why: who starts this sees that nothing answers.
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(not(windows))]
fn run(_: &[String], _: Option<PathBuf>) -> ExitCode {
    eprintln!("otdw runs otd on Windows; here the system does: see `ot service install`");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use ot_platform::abs;

    use super::*;

    fn of(args: &[&str], vars: &[(&str, &str)]) -> Option<PathBuf> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let var = |name: &str| {
            vars.iter()
                .find(|(var, _)| *var == name)
                .map(|(_, value)| OsString::from(value))
        };
        socket(&args, var, Some(PathBuf::from(abs!("/home/me"))))
    }

    #[test]
    fn the_socket_is_the_one_otd_would_serve() {
        let path = |path: &str| Some(PathBuf::from(path));
        let default = path(abs!("/home/me/.openthrottle/apex/otd.sock"));
        assert_eq!(of(&["--resolve-path"], &[]), default);
        assert_eq!(of(&[], &[("OTD_SOCKET", "")]), default);
        assert_eq!(
            of(&["--db", abs!("/d/x.db")], &[]),
            path(abs!("/d/otd.sock"))
        );
        assert_eq!(
            of(&[], &[("OTD_DB", abs!("/d/x.db"))]),
            path(abs!("/d/otd.sock"))
        );
        let both = ["--db", abs!("/d/x.db"), "--socket", abs!("/s/a.sock")];
        assert_eq!(of(&both, &[]), path(abs!("/s/a.sock")));
        let joined = format!("--socket={}", abs!("/s/a.sock"));
        assert_eq!(
            of(&[&joined], &[("OTD_SOCKET", abs!("/other.sock"))]),
            path(abs!("/s/a.sock"))
        );
        assert_eq!(socket(&[], |_| None, None), None);
    }
}
