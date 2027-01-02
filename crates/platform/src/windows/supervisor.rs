//! Keeping `otd` running: what `otdw` does, and how others ask it to stop.
//!
//! `otdw` has no window and no console. It starts `otd` with a console that is never shown, which every
//! program `otd` starts shares, so none of them opens a window either. It starts `otd` again when it
//! failed, and ends when `otd` ended well.
//!
//! There is one for a socket path in a session: it holds a named event. Setting the event asks it not
//! to start `otd` again, and to end once `otd` has.

#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::ptr::null;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, PROCESS_SYNCHRONIZE,
    SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use super::{pipe, wide};
use crate::supervise::{Next, Restarts};

/// How long `otd` has to end by itself once the supervisor was asked to stop.
const GRACE: Duration = Duration::from_secs(35);
/// How long [`stop`] waits for the supervisor, which gives `otd` [`GRACE`].
const STOP_WAIT: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(100);

/// Why [`run`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Another supervisor has this `otd`, or one runs that nobody supervises.
    AlreadyRuns,
    /// `otd` ended well.
    Done,
    /// It was asked to.
    Stopped,
}

fn event_name(socket: &Path) -> Vec<u16> {
    let pipe = pipe::name(socket);
    let name = pipe.rsplit('\\').next().unwrap_or_default();
    wide(format!(r"Local\otdw-{name}"))
}

/// Wait for `handle` up to `limit`: whether it is set (an event) or has ended (a process).
fn signalled(handle: &OwnedHandle, limit: Duration) -> bool {
    let limit = u32::try_from(limit.as_millis()).unwrap_or(INFINITE - 1);
    // SAFETY: the handle is open.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), limit) == WAIT_OBJECT_0 }
}

/// The event of the supervisor of `socket`, when there is one.
fn running(socket: &Path) -> Option<OwnedHandle> {
    let name = event_name(socket);
    // SAFETY: the name ends in a zero; a handle that is not null is open and ours to close.
    unsafe {
        let handle = OpenEventW(EVENT_MODIFY_STATE | PROCESS_SYNCHRONIZE, 0, name.as_ptr());
        (!handle.is_null()).then(|| OwnedHandle::from_raw_handle(handle))
    }
}

/// Whether a supervisor keeps the `otd` of `socket` running, one that is being stopped included.
#[must_use]
pub fn is_running(socket: &Path) -> bool {
    running(socket).is_some()
}

/// Ask the supervisor of `socket` not to start `otd` again. `false` when there is none.
///
/// It ends once `otd` has, so ask `otd` to stop next. One that has not after 35 seconds is killed.
pub fn release(socket: &Path) -> bool {
    running(socket).is_some_and(|event| {
        // SAFETY: the handle is open, with the right to set it.
        unsafe { SetEvent(event.as_raw_handle()) != 0 }
    })
}

/// [`release`] the supervisor of `socket` and wait until it is gone.
///
/// # Errors
///
/// Returns an error when it still runs after 45 seconds.
pub fn stop(socket: &Path) -> io::Result<()> {
    release(socket);
    let started = Instant::now();
    while is_running(socket) {
        if started.elapsed() > STOP_WAIT {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "what keeps otd running did not stop",
            ));
        }
        std::thread::sleep(POLL);
    }
    Ok(())
}

/// Become the supervisor of `socket`: its event, or `None` when there is another.
fn claim(socket: &Path) -> io::Result<Option<OwnedHandle>> {
    let name = event_name(socket);
    let started = Instant::now();
    loop {
        // Manual reset: once set, it stays set.
        // SAFETY: the name ends in a zero, and a null descriptor asks for the user's default. A handle
        // that is not null is open and ours to close.
        let (event, was_there) = unsafe {
            let handle = CreateEventW(null(), 1, 0, name.as_ptr());
            let was_there = GetLastError() == ERROR_ALREADY_EXISTS;
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            (OwnedHandle::from_raw_handle(handle), was_there)
        };
        if !was_there {
            return Ok(Some(event));
        }
        // One that is on its way out is waited for.
        if !signalled(&event, Duration::ZERO) || started.elapsed() > STOP_WAIT {
            return Ok(None);
        }
        drop(event);
        std::thread::sleep(POLL);
    }
}

fn start(otd: &Path, args: &[String]) -> io::Result<Child> {
    Command::new(otd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
}

/// Start `otd` with `args`, which make it serve `socket`, and keep it running until it ends well or
/// somebody asks this to stop.
///
/// # Errors
///
/// Returns the system's error when this cannot become its supervisor. An `otd` that cannot be started
/// is tried again, as one that failed is.
pub fn run(otd: &Path, args: &[String], socket: &Path) -> io::Result<Ended> {
    let Some(stop) = claim(socket)? else {
        return Ok(Ended::AlreadyRuns);
    };
    let mut restarts = Restarts::default();
    loop {
        // Somebody started one by hand: a second would only fail, over and over.
        if pipe::is_served(socket).unwrap_or(false) {
            return Ok(Ended::AlreadyRuns);
        }
        let started = Instant::now();
        let clean = match start(otd, args) {
            Ok(mut child) => {
                let handles = [stop.as_raw_handle(), child.as_raw_handle()];
                // SAFETY: both handles are open, and there are two.
                unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                if signalled(&stop, Duration::ZERO) {
                    let asked = Instant::now();
                    while child.try_wait()?.is_none() {
                        if asked.elapsed() > GRACE {
                            crate::process::kill_with_children(child.id());
                            let _ = child.kill();
                            child.wait()?;
                            break;
                        }
                        std::thread::sleep(POLL);
                    }
                    return Ok(Ended::Stopped);
                }
                child.wait()?.success()
            }
            Err(_) => false,
        };
        match restarts.ended(clean, started.elapsed()) {
            Next::Done => return Ok(Ended::Done),
            Next::Restart(after) => {
                if signalled(&stop, after) {
                    return Ok(Ended::Stopped);
                }
            }
        }
    }
}
