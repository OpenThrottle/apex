//! Windows: `otd` at sign-in, an entry in the user's own `Run` key that starts `otdw`, which keeps
//! `otd` running. The app writes the same entry (`applications/app/src/daemon_agent`), so there is one.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context as _, bail};
use ot_platform::windows::{login, supervisor};

use crate::daemon::stop_quietly;

/// Write the entry, and have `otdw` start `otd` now.
pub(super) async fn install(otd: &Path, args: &[String], socket: &Path) -> anyhow::Result<()> {
    let otdw = otd.with_file_name("otdw.exe");
    if !otdw.is_file() {
        bail!(
            "no otdw.exe beside {}: it starts otd without a window",
            otd.display()
        );
    }
    stop(socket).await?;
    login::set(&login::name(), &login::command(&otdw, args))
        .context("writing the sign-in entry")?;
    // No stdio: it would hold a pipe this command writes to open for as long as it runs.
    let mut command = Command::new(&otdw);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ot_platform::process::spawn_detached(&mut command)
        .with_context(|| format!("starting {}", otdw.display()))?;
    Ok(())
}

pub(super) fn installed() -> bool {
    login::entry(&login::name()).is_some()
}

/// Remove the entry, and have nothing start `otd` again. `otd` itself still runs.
pub(super) fn remove(socket: &Path) -> anyhow::Result<String> {
    let name = login::name();
    login::remove(&name).context("removing the sign-in entry")?;
    supervisor::release(socket);
    Ok(format!("the sign-in entry {name}"))
}

/// Stop `otd`, and wait for what keeps it running to be gone. The stopped daemon's pid.
pub(crate) async fn stop(socket: &Path) -> anyhow::Result<Option<u32>> {
    supervisor::release(socket);
    let stopped = stop_quietly(socket).await?;
    supervisor::stop(socket)?;
    Ok(stopped)
}

/// Whether the user turned the entry off in Startup apps.
pub(super) fn is_turned_off() -> bool {
    login::is_turned_off(&login::name())
}
