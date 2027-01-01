//! Settings › Paired devices › Which computer: the launcher's half. It writes the choice of source beside
//! the credentials (`remote.json`) and restarts the app, so an installed desktop app moves to another
//! computer's otd and back with no reinstall and no environment variable (plan 01a2a1cb, R15).

use std::path::Path;
use std::process::Command;

use ot_ui::{Credentials, SOURCE_DAEMON, SOURCE_REMOTE, SourceHost};

pub(crate) fn host() -> SourceHost {
    SourceHost {
        remote: crate::env_var("OT_SOURCE").as_deref() == Some(SOURCE_REMOTE),
        can_use_this_mac: ot_ui::can_use_this_mac(crate::BUILT_SOURCE),
        pinned_by_environment: std::env::var("OT_SOURCE").is_ok_and(|v| !v.trim().is_empty()),
        device_name: crate::device_name,
        use_other,
        use_this_mac,
    }
}

fn use_other(credentials: &Credentials, stop_local: bool) -> Result<(), String> {
    let path = crate::credentials_path_in_use();
    ot_ui::save_credentials_with(&path, credentials, crate::token_store())
        .and_then(|()| ot_ui::set_saved_source(&path, SOURCE_REMOTE))
        .map_err(|err| err.to_string())?;
    if stop_local {
        stop_local_otd();
    }
    restart()
}

fn use_this_mac() -> Result<(), String> {
    let path = crate::credentials_path_in_use();
    ot_ui::set_saved_source(&path, SOURCE_DAEMON).map_err(|err| err.to_string())?;
    restart()
}

/// `ot daemon stop`, from next to this executable or the `PATH`; best effort, since the user only
/// asked for it to stop and a login item may start it again at the next login.
fn stop_local_otd() {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| ot_platform::program::find_in(exe.parent()?, Path::new("ot")));
    let ot = beside.as_deref().unwrap_or(Path::new("ot"));
    if let Err(err) = ot_platform::process::no_window(&mut Command::new(ot))
        .args(["daemon", "stop"])
        .status()
        .map(|_| ())
    {
        eprintln!("ot-app: could not stop this computer's otd: {err}");
    }
}

/// Start a new instance of this app (the bundle, on macOS) and quit this one.
fn restart() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|err| format!("finding this app: {err}"))?;
    let bundle = exe
        .ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "app"));
    let started = match bundle {
        Some(bundle) if cfg!(target_os = "macos") => {
            Command::new("/usr/bin/open").arg("-n").arg(bundle).spawn()
        }
        _ => Command::new(&exe).args(std::env::args_os().skip(1)).spawn(),
    };
    started.map_err(|err| format!("restarting the app: {err}"))?;
    std::process::exit(0);
}
