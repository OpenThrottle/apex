//! The Welcome page's command-line tools step (OT plan 01a2a1c2): `ot cli install`, rerun with
//! administrator rights when the folder is not ours to write, then `ot mcp install`. Both run the
//! `ot` beside this app.
//!
//! `OT_APP_CLI_DIR` (a `verify-app` sandbox) links into that folder instead and leaves the agents'
//! own configuration alone.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use ot_ui::{CliTools, CliToolsOutcome};

/// `ot cli install`'s exit code for a folder this user cannot write (`applications/cli`).
const EXIT_NEEDS_ADMIN: i32 = 77;

pub(crate) struct BundledOt;

impl CliTools for BundledOt {
    fn install(&self) -> CliToolsOutcome {
        let ot = match beside_us() {
            Ok(ot) => ot,
            Err(why) => {
                return CliToolsOutcome {
                    links: Err(why),
                    agents: None,
                };
            }
        };
        let sandbox = std::env::var_os("OT_APP_CLI_DIR");
        let links = link(&ot, sandbox.clone());
        let agents = links.is_ok().then(|| match sandbox {
            Some(_) => Ok("Agents left unchanged (OT_APP_CLI_DIR is set).".to_owned()),
            None => run(Command::new(&ot).args(["mcp", "install"])).map_err(|failed| failed.1),
        });
        CliToolsOutcome { links, agents }
    }
}

/// The `ot` beside this app: in the bundle, or in the build folder of a checkout.
fn beside_us() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .and_then(|exe| ot_platform::files::canonicalize(&exe))
        .map_err(|err| format!("finding this app: {err}"))?;
    exe.parent()
        .and_then(|dir| ot_platform::program::find_in(dir, Path::new("ot")))
        .ok_or_else(|| "`ot` is not beside this app".to_owned())
}

fn link(ot: &Path, dir: Option<OsString>) -> Result<String, String> {
    let mut command = Command::new(ot);
    command.args(["cli", "install"]);
    if let Some(dir) = dir {
        // `--force` lets an unbundled build link itself, into the sandbox only.
        command.arg("--dir").arg(dir).arg("--force");
    }
    match run(&mut command) {
        Ok(text) => Ok(text),
        Err((Some(EXIT_NEEDS_ADMIN), _)) => link_as_admin(ot),
        Err((_, why)) => Err(why),
    }
}

/// The same command with administrator rights, which macOS asks the user for. The path travels as
/// an argument and is quoted by AppleScript, never spliced into the script.
#[cfg(target_os = "macos")]
fn link_as_admin(ot: &Path) -> Result<String, String> {
    let script = "do shell script quoted form of (item 1 of argv) & \
                  \" cli install --dir /usr/local/bin\" with administrator privileges";
    run(Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv", "-e", script, "-e", "end run"])
        .arg(ot))
    .map_err(|failed| failed.1)
}

#[cfg(not(target_os = "macos"))]
fn link_as_admin(ot: &Path) -> Result<String, String> {
    Err(if cfg!(windows) {
        format!(
            "The folder for the links is not yours to write: run `\"{}\" cli install --dir <a folder on your PATH>`.",
            ot.display()
        )
    } else {
        format!(
            "/usr/local/bin needs administrator rights: run `sudo {} cli install`.",
            ot.display()
        )
    })
}

/// What the command printed, or its exit code and why it failed.
fn run(command: &mut Command) -> Result<String, (Option<i32>, String)> {
    let output = ot_platform::process::no_window(command)
        .output()
        .map_err(|err| (None, format!("running it: {err}")))?;
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(out);
    }
    let err = String::from_utf8_lossy(&output.stderr);
    let why = format!("{out}{err}").trim().to_owned();
    Err((output.status.code(), why))
}
