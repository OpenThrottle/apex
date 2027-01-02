use std::future::Future;
use std::io;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

pub(crate) use std::fs::read_link;
pub(crate) use std::os::unix::fs::symlink as link;

/// The file a link to the program `name` is.
pub(crate) fn link_name(name: &str) -> String {
    name.to_owned()
}

/// Whether `path` is a link ([`read_link`] says where to).
pub(crate) fn is_link(path: &std::path::Path) -> bool {
    path.is_symlink()
}

/// A process watched for its end. Not needed here: a daemon removes its socket file as the last
/// thing it does, so the file says whether it is still there.
pub(crate) struct Watched;

impl Watched {
    pub(crate) fn new(_pid: u32) -> Option<Self> {
        None
    }

    pub(crate) fn is_running(&self) -> bool {
        false
    }
}

/// Replace this process with `command`, so everything of it is its own. Returns only when it could
/// not be started.
pub(crate) fn become_program(mut command: Command) -> io::Result<i32> {
    Err(command.exec())
}

/// Resolves when this process is asked to stop (SIGTERM). The handler is installed at once.
pub(crate) fn stop_request() -> io::Result<impl Future<Output = ()>> {
    let mut stopped = signal(SignalKind::terminate())?;
    Ok(async move {
        let _ = stopped.recv().await;
    })
}

/// The signals this process gets from now on. A cancel's reaches the command by itself, since they
/// share a process group; one sent to this process alone has to be passed on.
pub(crate) fn signals() -> io::Result<mpsc::UnboundedReceiver<i32>> {
    let (send, receive) = mpsc::unbounded_channel();
    for kind in [
        SignalKind::terminate(),
        SignalKind::interrupt(),
        SignalKind::hangup(),
        SignalKind::quit(),
    ] {
        let (mut stream, send) = (signal(kind)?, send.clone());
        tokio::spawn(async move {
            while stream.recv().await.is_some() {
                if send.send(kind.as_raw_value()).is_err() {
                    break;
                }
            }
        });
    }
    Ok(receive)
}

/// Send `signal` to the process `pid`.
pub(crate) fn pass_on(signal: i32, pid: Option<u32>) {
    if let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok())
        && let Ok(signal) = Signal::try_from(signal)
    {
        let _ = kill(Pid::from_raw(pid), signal);
    }
}
