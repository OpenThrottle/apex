//! Starting `otd` when the user signs in: an entry in their own `Run` key.
//!
//! Not a scheduled task, which could do it too. Any user may write their `Run` key, while whether one
//! may make a task for sign-in depends on the PC's policy; the entry shows in Settings › Apps ›
//! Startup, where the user can turn it off; and Task Scheduler would run `otd` and every agent at a
//! lower priority, and does not start a program again because it ended with an error. `otdw` does that
//! ([`super::supervisor`]), and is what the entry names.

use std::io;
use std::path::Path;

use super::environment::{Hive, registry_text};
use super::registry;
use crate::supervise::windows_command_line;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Windows keeps which entries the user turned off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// Windows starts no entry longer than this.
const LONGEST: usize = 260;

/// The entry's name, as the Startup page shows it where the program has none of its own.
pub const ENTRY: &str = "OpenThrottle";

/// [`ENTRY`], or what `OT_SERVICE_LABEL` says, so a test install never touches the real one.
#[must_use]
pub fn name() -> String {
    std::env::var("OT_SERVICE_LABEL")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| ENTRY.to_owned())
}

/// The command line that starts `otdw` with `args`.
#[must_use]
pub fn command(otdw: &Path, args: &[String]) -> String {
    let otdw = otdw.to_string_lossy();
    windows_command_line(std::iter::once(&*otdw).chain(args.iter().map(String::as_str)))
}

/// What the entry `name` starts; `None` without one.
#[must_use]
pub fn entry(name: &str) -> Option<String> {
    registry_text(Hive::User, RUN, name).map(|text| text.to_string_lossy().into_owned())
}

/// Start `command` at each sign-in of this user, as the entry `name`. Whether the user turned the
/// entry off stays as it was.
///
/// # Errors
///
/// Returns the system's error, or that the command is longer than Windows would start.
pub fn set(name: &str, command: &str) -> io::Result<()> {
    if command.encode_utf16().count() > LONGEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Windows starts no command longer than {LONGEST} characters at sign-in: {command}"
            ),
        ));
    }
    registry::set_text(RUN, name, command)
}

/// Remove the entry `name`, and what Windows noted about it.
///
/// # Errors
///
/// Returns the system's error; an entry that is not there is none.
pub fn remove(name: &str) -> io::Result<()> {
    registry::delete_value(RUN, name)?;
    registry::delete_value(APPROVED, name)
}

/// Whether the user turned the entry `name` off in Startup apps. It is then there and not started.
#[must_use]
pub fn is_turned_off(name: &str) -> bool {
    // Even is on, odd is off; without a value the user never touched it.
    registry::first_byte(APPROVED, name).is_some_and(|state| state % 2 == 1)
}
