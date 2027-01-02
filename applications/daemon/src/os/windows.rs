use std::path::Path;

use anyhow::Context as _;
use ot_platform::windows::{acl, session};

/// No file is made at the socket path, so any will do.
pub(crate) fn check_socket_path(_socket: &Path) -> anyhow::Result<()> {
    Ok(())
}

/// Keep the data folder to its user, with the system and administrators, who can get past any
/// access list. As on Unix, a folder that exists is only changed when it is the default one: a
/// custom `--db` may sit in a shared place that is not ours to change, so there it only warns.
pub(crate) fn secure_data_dir(db: &Path) -> anyhow::Result<()> {
    let dir = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let access = acl::folder_access(dir)
        .with_context(|| format!("reading who may open {}", dir.display()))?;
    let is_default = crate::default_dir().is_ok_and(|default| default == dir);
    if is_default && !(access.others.is_empty() && access.protected) {
        acl::make_private(dir).with_context(|| format!("making {} private", dir.display()))?;
        tracing::info!(dir = %dir.display(), others = ?access.others, "made the data folder private");
    } else if !access.others.is_empty() {
        let user = acl::current_user().context("reading the current user")?;
        tracing::warn!(
            dir = %dir.display(),
            others = ?access.others,
            "the data folder {0} is accessible to other users, and it holds your plans and device tokens' hashes. \
             otd leaves a folder you chose with --db as it is; to make it private, run: \
             icacls \"{0}\" /inheritance:r /grant:r \"*{user}:(OI)(CI)F\" \"*S-1-5-18:(OI)(CI)F\" \"*S-1-5-32-544:(OI)(CI)F\"",
            dir.display(),
        );
    }
    Ok(())
}

/// Install the handlers now, and return a future that resolves when the daemon is to stop: Ctrl-C,
/// Ctrl-Break, its console closing, the user logging off, the computer shutting down, or a
/// `taskkill` without `/F`. Windows has no SIGTERM: `ot daemon stop` calls `system.shutdown`.
pub(crate) fn termination() -> anyhow::Result<impl std::future::Future<Output = &'static str>> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};
    let mut interrupt = ctrl_c().context("installing the Ctrl-C handler")?;
    let mut brk = ctrl_break().context("installing the Ctrl-Break handler")?;
    let mut close = ctrl_close().context("installing the console close handler")?;
    let mut logoff = ctrl_logoff().context("installing the log-off handler")?;
    let mut shutdown = ctrl_shutdown().context("installing the shutdown handler")?;
    // Without its window otd still runs, but a log-off ends it as a crash would.
    let mut ending = session::ending()
        .inspect_err(|error| tracing::warn!(%error, "a log-off or shutdown will not be noticed"))
        .ok();
    let session = async move {
        match &mut ending {
            Some(ending) => ending.recv().await,
            None => None,
        }
    };
    Ok(async move {
        tokio::select! {
            Some(why) = session => why,
            _ = interrupt.recv() => "Ctrl-C",
            _ = brk.recv() => "Ctrl-Break",
            _ = close.recv() => "console closed",
            _ = logoff.recv() => "log-off",
            _ = shutdown.recv() => "system shutdown",
        }
    })
}
