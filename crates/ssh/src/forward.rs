//! The loopback forward to a host's `otd`, shared by everything in this process.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::{Ssh, SshError, Target, free_local_port};

/// What names the folder of ControlMaster sockets in the environment (tests, a non-default home).
pub const CONTROL_DIR_ENV: &str = "OT_SSH_DIR";
/// That folder under the home folder.
const CONTROL_DIR: &str = ".openthrottle/apex/ssh";

/// Forwards this process opened: `(host, remote port)` to the local port.
static OPEN: Mutex<Option<HashMap<(String, u16), u16>>> = Mutex::new(None);

/// The folder SSH sockets live in: `$OT_SSH_DIR`, else `~/.openthrottle/apex/ssh`.
#[must_use]
pub fn default_control_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CONTROL_DIR_ENV).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(CONTROL_DIR))
}

impl Ssh {
    /// The runner with the default socket folder (made private first).
    pub fn from_env() -> Result<Self, SshError> {
        let dir = default_control_dir().ok_or_else(|| {
            SshError::Io(std::io::Error::other(
                "HOME is not set, so there is no folder for SSH sockets",
            ))
        })?;
        let ssh = Self::new(dir);
        ssh.prepare()?;
        Ok(ssh)
    }
}

/// The local port that reaches `127.0.0.1:remote` on `target`: one this process already opened
/// when it still answers, else a new forward over the host's master (which must be up: sign in
/// first, or [`SshError::NeedsLogin`] says so).
pub async fn forward_for(ssh: &Ssh, target: &Target, remote: u16) -> Result<u16, SshError> {
    let key = (target.display(), remote);
    let cached = OPEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|open| open.get(&key).copied());
    if let Some(port) = cached {
        let probe = tokio::time::timeout(
            Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await;
        if matches!(probe, Ok(Ok(_))) {
            return Ok(port);
        }
    }
    let port = free_local_port()?;
    ssh.forward(target, port, remote).await?;
    OPEN.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(key, port);
    Ok(port)
}
