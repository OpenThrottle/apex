//! The named pipe programs on this computer reach `otd` through, where Unix has a socket file.
//!
//! The pipe's access list is the only authentication, as the socket's mode is on Unix: it grants
//! the current user and nobody else. Pipe names are shared by every user of the computer, so
//! another one could take the name first: [`Listener::bind`] then fails, and [`connect`] checks
//! whose pipe it reached before anything is sent. An account cannot make a pipe that another
//! account owns, short of an administrator.
//!
//! The pipe goes when the last program serving it ends, however it ends, so none is ever stale.

#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::AsHandle as _;
use std::path::Path;
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT,
};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;

use super::acl::{Descriptor, current_user, object_access};
use super::wide;

/// How long a client waits for its turn while others are connecting at the same moment.
const BUSY_LIMIT: Duration = Duration::from_secs(5);
const BUSY_POLL: Duration = Duration::from_millis(10);
/// The pause after a failure to accept, so one that lasts does not take a whole core.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// The name of the pipe that stands for the socket at `socket`. No file is made there: the path
/// only tells one daemon from another, so upper and lower case count as the same, as in file names.
#[must_use]
pub fn name(socket: &Path) -> String {
    let path = std::path::absolute(socket).unwrap_or_else(|_| socket.to_owned());
    let path = path.to_string_lossy().to_lowercase();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let mut name = String::from(r"\\.\pipe\openthrottle-");
    for byte in &Sha256::digest(path)[..16] {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// Whether `err` is the Windows error `code`.
fn is(err: &io::Error, code: u32) -> bool {
    err.raw_os_error() == Some(code.cast_signed())
}

/// Whether a program serves the pipe of `socket`. It is not connected to.
///
/// # Errors
///
/// Returns the system's error when it cannot say.
pub fn is_served(socket: &Path) -> io::Result<bool> {
    // SAFETY: the name is zero-terminated. One millisecond, as zero means the pipe's own default.
    if unsafe { WaitNamedPipeW(wide(name(socket)).as_ptr(), 1) } != 0 {
        return Ok(true);
    }
    match io::Error::last_os_error() {
        err if is(&err, ERROR_FILE_NOT_FOUND) => Ok(false),
        // It is there, with every instance taken at this moment.
        err if is(&err, ERROR_SEM_TIMEOUT) || is(&err, ERROR_PIPE_BUSY) => Ok(true),
        err => Err(err),
    }
}

/// The pipe, served by this process.
#[derive(Debug)]
pub struct Listener {
    name: String,
    access: Descriptor,
    /// The instance the next client gets. There is always one, so the name stays this process's.
    next: NamedPipeServer,
}

impl Listener {
    /// Serve the pipe of `socket`, for the current user only and never over the network.
    ///
    /// # Errors
    ///
    /// `AddrInUse` when any program, of any user, has the name already; else the system's error.
    pub fn bind(socket: &Path) -> io::Result<Self> {
        Self::with_access(socket, Descriptor::only(&current_user()?)?)
    }

    pub(super) fn with_access(socket: &Path, access: Descriptor) -> io::Result<Self> {
        let name = name(socket);
        let next = instance(&name, &access, true).map_err(|err| {
            if is(&err, ERROR_ACCESS_DENIED) || is(&err, ERROR_PIPE_BUSY) {
                io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another program already serves the pipe {name}"),
                )
            } else {
                err
            }
        })?;
        Ok(Self { name, access, next })
    }

    /// The next client's connection.
    ///
    /// # Errors
    ///
    /// Returns the system's error, after a short pause. The listener can be asked again.
    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        let connected = self.next.connect().await;
        // A new instance in either case: one whose client left before it was seen is spent too.
        let fresh = match instance(&self.name, &self.access, false) {
            Ok(fresh) => fresh,
            Err(err) => {
                tokio::time::sleep(ACCEPT_PAUSE).await;
                return Err(err);
            }
        };
        let taken = std::mem::replace(&mut self.next, fresh);
        if let Err(err) = connected {
            tokio::time::sleep(ACCEPT_PAUSE).await;
            return Err(err);
        }
        Ok(taken)
    }
}

/// One instance of the pipe, which serves one client. As the `first` it fails when there is one.
fn instance(name: &str, access: &Descriptor, first: bool) -> io::Result<NamedPipeServer> {
    let mut attributes = access.attributes();
    // SAFETY: `attributes` is a valid `SECURITY_ATTRIBUTES`, and it and the descriptor it points to
    // outlive the call, which copies them.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, (&raw mut attributes).cast())
    }
}

/// Connect to the program that serves the pipe of `socket`, which must run as the current user.
///
/// # Errors
///
/// `NotFound` when nothing serves it, `PermissionDenied` when it is another user's.
pub async fn connect(socket: &Path) -> io::Result<NamedPipeClient> {
    let name = name(socket);
    let started = Instant::now();
    let pipe = loop {
        // By default the server may learn who connects, but not act as them.
        match ClientOptions::new().open(&name) {
            Err(err) if is(&err, ERROR_PIPE_BUSY) && started.elapsed() < BUSY_LIMIT => {
                tokio::time::sleep(BUSY_POLL).await;
            }
            opened => break opened?,
        }
    };
    if object_access(pipe.as_handle())?.owner != current_user()? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the pipe {name} belongs to another user of this computer"),
        ));
    }
    Ok(pipe)
}
