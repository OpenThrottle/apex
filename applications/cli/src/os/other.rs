use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use tokio::sync::mpsc;

#[cfg(windows)]
pub(crate) use ot_platform::process::Watched;

/// The number a shell knows Ctrl-C by.
const INTERRUPT: i32 = 2;

/// Run `command` with this process's own input and output, and return the code it ended with: a
/// process cannot be replaced by another here.
pub(crate) fn become_program(mut command: Command) -> io::Result<i32> {
    Ok(command.status()?.code().unwrap_or(crate::step::OWN_FAILURE))
}

/// Resolves when this process is asked to stop, which here is Ctrl-C.
pub(crate) fn stop_request() -> io::Result<impl Future<Output = ()>> {
    Ok(async {
        // Without a handler nothing asks, and the caller waits for its answer alone.
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    })
}

/// Each Ctrl-C this process gets from now on.
pub(crate) fn signals() -> io::Result<mpsc::UnboundedReceiver<i32>> {
    let (send, receive) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while tokio::signal::ctrl_c().await.is_ok() {
            if send.send(INTERRUPT).is_err() {
                break;
            }
        }
    });
    Ok(receive)
}

/// Nothing to do: a Ctrl-C reaches every program of the console by itself.
pub(crate) fn pass_on(_signal: i32, _pid: Option<u32>) {}

/// The file a link to the program `name` is.
pub(crate) fn link_name(name: &str) -> String {
    format!("{name}.cmd")
}

/// What a link starts with, before the program's path and the closing quote.
const LINK: &str = "@\"";

/// Make `link` start `target`. A symbolic link needs a right most Windows accounts lack, so it is a
/// `.cmd` file of one line, as npm makes for the programs it installs.
pub(crate) fn link(target: &Path, link: &Path) -> io::Result<()> {
    // A `%` in a path would be read as a variable.
    let target = target.to_string_lossy().replace('%', "%%");
    let target = target.strip_prefix(r"\\?\").unwrap_or(&target);
    std::fs::write(link, format!("{LINK}{target}\" %*\r\n"))
}

/// Where a link made by [`link`] leads.
pub(crate) fn read_link(path: &Path) -> io::Result<PathBuf> {
    let text = std::fs::read_to_string(path)?;
    text.strip_prefix(LINK)
        .and_then(|rest| rest.strip_suffix("\" %*\r\n"))
        .map(|target| PathBuf::from(target.replace("%%", "%")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not a link of ours"))
}

/// Whether `path` is a link ([`read_link`] says where to).
pub(crate) fn is_link(path: &Path) -> bool {
    path.is_symlink() || read_link(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_runs_its_program_and_says_which_it_is() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let at = dir.path().join(link_name("tool"));
        let target = dir.path().join("100% real.exe");
        link(&target, &at)?;
        assert_eq!(read_link(&at)?, target);
        assert!(is_link(&at) && !is_link(&target));
        Ok(())
    }
}
