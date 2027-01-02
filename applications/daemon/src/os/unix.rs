use std::path::Path;

use anyhow::Context as _;

/// Fail when `socket` does not fit a Unix socket address. Asked before anything is opened or
/// started: the bind that would reject it comes after the job worker has taken its leases.
pub(crate) fn check_socket_path(socket: &Path) -> anyhow::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::SocketAddr as UnixAddr;
    let Err(err) = UnixAddr::from_pathname(socket) else {
        return Ok(());
    };
    let len = socket.as_os_str().as_bytes().len();
    // The longest path this system takes (it differs by OS), found by asking it.
    let limit = (1..len)
        .take_while(|n| UnixAddr::from_pathname("x".repeat(*n)).is_ok())
        .count();
    Err(err).with_context(|| {
        format!(
            "cannot listen on the socket path {}: it is {len} bytes long and the limit is {limit}; \
             pass a shorter --socket (or OTD_SOCKET), or use a data folder nearer the root",
            socket.display()
        )
    })
}

/// Keep the data folder to its owner: the database, the TLS key and the socket's neighbours are
/// private to the user (ADR-13). A folder `lock_data_dir` just made is already 0700, whatever the
/// umask (`create_private_dir` asks for the mode explicitly, and a umask only removes bits); a folder that exists with group or other access is
/// tightened to 0700 only when it is the default data folder, since a custom `--db` may sit in a
/// shared place (a home folder, `/tmp`) that is not ours to change. Anywhere else it only warns.
pub(crate) fn secure_data_dir(db: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mode = std::fs::metadata(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .permissions()
        .mode();
    if mode & 0o077 == 0 {
        return Ok(());
    }
    let is_default = crate::default_dir().is_ok_and(|default| default == dir);
    if is_default {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("setting {} to 0700", dir.display()))?;
        tracing::warn!(dir = %dir.display(), was = format!("{:o}", mode & 0o777), "tightened the data folder to 0700");
    } else {
        tracing::warn!(
            dir = %dir.display(),
            mode = format!("{:o}", mode & 0o777),
            "the data folder {} is accessible to other users, and it holds your plans and device tokens' hashes. \
             otd leaves a folder you chose with --db as it is; to make it private, run: chmod 700 {}",
            dir.display(),
            shell_quote(dir)
        );
    }
    Ok(())
}

/// `path` as one shell word, single-quoted only when it needs to be, for a command a user copies.
fn shell_quote(path: &Path) -> String {
    let text = path.display().to_string();
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c));
    if plain {
        text
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// Install the SIGTERM and SIGINT handlers now, and return a future that resolves when one
/// arrives (SIGTERM is what `launchd` and `ot daemon stop` fallbacks send). Installing is separate
/// from waiting so it can finish before the ready line: a signal sent after that line is then
/// handled, never the default action.
pub(crate) fn termination() -> anyhow::Result<impl std::future::Future<Output = &'static str>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).context("installing the SIGTERM handler")?;
    let mut int = signal(SignalKind::interrupt()).context("installing the SIGINT handler")?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => "SIGTERM",
            _ = int.recv() => "SIGINT",
        }
    })
}
