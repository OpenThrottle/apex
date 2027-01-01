//! Starting `otd` at sign-in and keeping it running. Every entry and key has a name of its own, so the
//! user's are never touched.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::environment::{Hive, registry_text};
use super::supervisor::{self, Ended};
use super::{login, power, registry};

type Outcome = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn cmd() -> PathBuf {
    std::env::var_os("ComSpec").map_or_else(|| PathBuf::from("cmd.exe"), PathBuf::from)
}

fn args(line: &str) -> Vec<String> {
    ["/d", "/c", line].map(str::to_owned).to_vec()
}

fn until(what: &str, mut ready: impl FnMut() -> bool) -> Outcome {
    let started = Instant::now();
    while !ready() {
        if started.elapsed() > Duration::from_secs(30) {
            return Err(format!("waited 30 s for {what}").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn the_sign_in_entry_is_written_read_and_removed() -> Outcome {
    let name = format!("OpenThrottle test {}", std::process::id());
    let otdw = Path::new(r"C:\Program Files\Open Throttle\otdw.exe");
    let command = login::command(
        otdw,
        &["--socket".to_owned(), r"C:\a b\otd.sock".to_owned()],
    );
    assert_eq!(
        command,
        r#""C:\Program Files\Open Throttle\otdw.exe" --socket "C:\a b\otd.sock""#
    );
    assert_eq!(login::entry(&name), None);
    login::set(&name, &command)?;
    assert_eq!(login::entry(&name).as_deref(), Some(command.as_str()));
    assert!(!login::is_turned_off(&name), "never touched by the user");

    let long = login::set(&name, &"x".repeat(261)).expect_err("Windows would not start it");
    assert!(long.to_string().contains("260"), "{long}");
    assert_eq!(login::entry(&name), Some(command), "the one before stays");

    login::remove(&name)?;
    assert_eq!(login::entry(&name), None);
    login::remove(&name)?;
    Ok(())
}

#[test]
fn an_entry_turned_off_in_startup_apps_is_seen() -> Outcome {
    let name = format!("OpenThrottle off test {}", std::process::id());
    for (state, off) in [
        ("030000000000000000000000", true),
        ("020000000000000000000000", false),
    ] {
        // As the Startup page saves it.
        let saved = Command::new("reg")
            .args(["add", &format!(r"HKCU\{APPROVED}"), "/v", &name])
            .args(["/t", "REG_BINARY", "/d", state, "/f"])
            .output()?;
        assert!(saved.status.success(), "{saved:?}");
        assert_eq!(login::is_turned_off(&name), off);
    }
    login::remove(&name)?;
    assert!(!login::is_turned_off(&name));
    Ok(())
}

#[test]
fn a_key_goes_with_all_under_it_and_no_key_is_never_the_whole_registry() -> Outcome {
    let key = format!(r"Software\OpenThrottle test {}", std::process::id());
    registry::set_text(&format!(r"{key}\shell\open"), "", "\u{fc}ber")?;
    let read = || registry_text(Hive::User, &format!(r"{key}\shell\open"), "");
    assert_eq!(read(), Some("\u{fc}ber".into()));
    registry::delete_key(&key)?;
    assert_eq!(read(), None);
    registry::delete_key(&key)?;
    for none in ["", r"\"] {
        assert!(registry::delete_key(none).is_err());
    }
    Ok(())
}

#[test]
fn a_value_with_variables_is_read_filled_in_as_the_path_is() -> Outcome {
    let key = format!(
        r"Software\OpenThrottle variables test {}",
        std::process::id()
    );
    let saved = Command::new("reg")
        .args([
            "add",
            &format!(r"HKCU\{key}"),
            "/v",
            "Where",
            "/t",
            "REG_EXPAND_SZ",
        ])
        .args(["/d", r"%SystemRoot%\here", "/f"])
        .output()?;
    assert!(saved.status.success(), "{saved:?}");
    let read = registry_text(Hive::User, &key, "Where").ok_or("nothing was read")?;
    registry::delete_key(&key)?;
    let read = read.to_string_lossy().to_lowercase();
    assert!(read.ends_with(r"\here") && !read.contains('%'), "{read}");

    let path = super::environment::user_path().ok_or("the machine has a PATH")?;
    assert!(
        path.to_string_lossy().to_lowercase().contains("system32"),
        "{}",
        path.display()
    );
    Ok(())
}

#[test]
fn a_program_that_ends_well_is_not_started_again() -> Outcome {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    let ended = supervisor::run(&cmd(), &args("exit 0"), &socket)?;
    assert_eq!(ended, Ended::Done);
    assert!(!supervisor::is_running(&socket));
    Ok(())
}

#[test]
fn one_that_fails_is_started_again_until_somebody_asks_to_stop() -> Outcome {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("otd.sock");
    let starts = dir.path().join("starts.txt");
    let line = format!("echo x>>{}& exit 1", starts.display());
    let runs = {
        let socket = socket.clone();
        std::thread::spawn(move || supervisor::run(&cmd(), &args(&line), &socket))
    };
    until("a second start", || {
        std::fs::read_to_string(&starts).is_ok_and(|text| text.lines().count() >= 2)
    })?;
    assert!(supervisor::is_running(&socket));
    let second = supervisor::run(&cmd(), &args("exit 0"), &socket)?;
    assert_eq!(second, Ended::AlreadyRuns, "one for a socket");

    supervisor::stop(&socket)?;
    let ended = runs.join().map_err(|_| "the supervisor panicked")??;
    assert_eq!(ended, Ended::Stopped);
    assert!(!supervisor::release(&socket), "nobody is left to ask");
    Ok(())
}

#[test]
fn the_pc_can_be_kept_awake() -> Outcome {
    for display in [false, true] {
        drop(power::Request::new("OpenThrottle test", display)?);
    }
    Ok(())
}
